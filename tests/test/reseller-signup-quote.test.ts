// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { randomUUID } from 'node:crypto';
import { afterAll, beforeAll, expect, it } from 'vitest';
import { boot, type Harness } from '../src/index.ts';
import { newPassword } from '../src/sign-in.ts';
import { ok, OWNER, rest } from './attack-account.ts';
import { deliver } from './attack-payments.ts';

let h: Harness;
beforeAll(async () => { h = await boot({ engine: true }); }, 150_000);
afterAll(async () => { await h?.close(); });

it('provisions the price, seats and paid period the buyer opened, while a newer public checkout receives the edited offer', async () => {
  const agency = rest(h, OWNER);
  const brand = h.world.brand('Harbor Digital');
  const original = { currency: 'USD', amountMicros: 99_000_000 };
  const edited = { currency: 'USD', amountMicros: 198_000_000 };
  const { account } = ok<{ account: { id: string } }>(await agency.call('payments.accounts.connect', { provider: 'fake' }), 'connect synthetic seller');
  ok(await deliver(h, account.id, { type: 'account.updated', data: { ready: true, requirements: [], lossesCarriedBy: 'provider' } }), 'ready the seller');
  ok(await agency.call('brands.payment-account.set', { brandId: brand.id, paymentAccountId: account.id }), 'select the seller');
  const { id } = ok<{ id: string }>(await agency.call('client-plans.create', {
    brandId: brand.id, name: 'Harbor Studio', price: original, interval: 'month', perSeat: true, seats: 1, trialDays: 0,
  }), 'publish the original offer');
  const visitor = h.anonymous('Harbor Digital').driver('rest');
  const open = async (businessName: string, email: string) =>
    ok<{ checkoutId: string; checkoutUrl: string; amountDue: typeof original }>(
      await visitor.call('client-plans.checkout', { clientPlanId: id, businessName, email }), 'open the provider checkout');
  const hosted = (checkoutId: string) =>
    [...h.fakes.payments.subscriptions.values()].find(s => s.reference.kind === 'checkout' && s.reference.id === checkoutId);
  const buyer = 'owner@studio-pricing.example';
  const company = 'Studio Pricing';
  const first = await open(company, buyer);
  expect(first.amountDue).toEqual(original);
  expect(hosted(first.checkoutId)).toMatchObject({ price: original, interval: 'month', quantity: 1, trialDays: 0 });
  ok(await agency.call('client-plans.update', { id, price: edited, seats: 3, trialDays: 7 }), 'edit the public offer');
  const second = await open('Studio Next', 'new@studio-pricing.example');
  expect(second.checkoutUrl).not.toBe(first.checkoutUrl);
  expect(second.amountDue).toEqual({ ...edited, amountMicros: 0 });
  expect(hosted(second.checkoutId)).toMatchObject({ price: edited, interval: 'month', quantity: 3, trialDays: 7 });
  expect(hosted(first.checkoutId)).toMatchObject({ price: original, interval: 'month', quantity: 1, trialDays: 0 });
  ok(await deliver(h, account.id, { type: 'payment.succeeded', data: { paymentId: randomUUID(), checkoutId: first.checkoutId, ...original } }), 'pay the original signed amount');
  await h.engine?.settle();
  const { clients } = ok<{ clients: { id: string; name: string }[] }>(await agency.call('clients.list', { q: company }), 'find the paid business');
  expect(clients.map(c => c.name)).toEqual([company]);
  const subAccountId = clients[0]!.id;
  const { subscription } = ok<{ subscription: unknown }>(await agency.call('client-plans.seats.get', { subAccountId }), 'read what was provisioned');
  expect.soft(subscription).toMatchObject({ status: 'active', price: original, seats: 1 });

  const invitation = () => h.fakes.email.sent.find(message => message.to.includes(buyer));
  await expect.poll(invitation, { timeout: 20_000 }).toBeTruthy();
  const link = invitation()?.text?.match(/https?:\/\/[^\s<>"]+\/auth\/invitations\/open\?[^\s<>"]+/)?.[0];
  if (!link) throw new Error('The synthetic buyer invitation has no acceptance link');
  const url = new URL(link);
  const page = await (await h.browser()).page({ host: url.hostname });
  try {
    const password = newPassword();
    await page.goto(url.href);
    await page.locator('#invite-password').fill(password);
    await page.locator('#invite-again').fill(password);
    await page.locator('form button[type=submit]').click();
    await page.waitForURL((u) => u.pathname.startsWith('/s/'));
    await page.goto(url.origin + '/s/' + subAccountId + '/settings/billing');
    const card = page.getByTestId('client-plan-billing');
    await card.waitFor();
    const shown = await card.innerText();
    expect.soft(shown).toContain('Harbor Studio');
    expect.soft(shown).toMatch(/\$99(?:\.00)? per month/);
    expect.soft(shown).toMatch(/1 seat(?:s)? at renewal/i);
    expect(shown).toContain('Active');
  } finally { await page.close(); }
});
