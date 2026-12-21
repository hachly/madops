// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { randomBytes, randomUUID } from 'node:crypto';
import { afterAll, beforeAll, expect, it } from 'vitest';
import { boot, type Harness } from '../src/index.ts';
import { ok, OWNER, rest } from './attack-account.ts';
import { deliver } from './attack-payments.ts';

let h: Harness;
beforeAll(async () => { h = await boot({ engine: true }); }, 150_000);
afterAll(async () => { await h?.close(); });

async function openInvitation(email: string) {
  const messages = () => h.fakes.email.sent.filter(m => m.to.includes(email));
  await expect.poll(() => messages().length, { timeout: 15_000 }).toBe(1);
  const message = messages()[0]!;
  const link = (message.text || message.html || '').match(/https?:\/\/[^\s"'<>]+/)?.[0];
  if (!link) throw new Error('Missing invitation link in local delivery');
  const url = new URL(link.replaceAll('&amp;', '&'));
  const browser = await h.browser();
  const tab = await browser.page({ host: url.hostname });
  const password = randomBytes(18).toString('base64url') + '3!';
  try {
    await tab.goto(url.href);
    await tab.locator('#invite-password').fill(password);
    await tab.locator('#invite-again').fill(password);
    await tab.locator('form button[type=submit]').click();
    await tab.waitForURL((u) => u.pathname.startsWith('/s/'));
  } finally { await tab.close(); }
  return async (path: string) => {
    const page = await browser.page({ host: url.hostname });
    await page.goto(url.origin + '/sign-in?next=' + encodeURIComponent(path));
    await page.locator('input[type=email]').fill(email);
    await page.locator('input[type=password]').fill(password);
    await page.getByTestId('sign-in-submit').click();
    await page.waitForURL(u => u.pathname !== '/sign-in');
    return page;
  };
}

it('restores the verified buyer’s paid workspace from its saved home while unrelated Admins and manual pauses have no restart', async () => {
  const agency = rest(h, OWNER);
  const company = 'Linden recovery proof';
  const email = 'buyer@linden-recovery.example';
  const adminEmail = 'manager@linden-recovery.example';
  const brand = h.world.brand('Harbor Digital');
  const { account } = ok<{ account: { id: string } }>(await agency.call('payments.accounts.connect', { provider: 'fake' }), 'connect synthetic provider');
  ok(await deliver(h, account.id, { type: 'account.updated', data: { ready: true, requirements: [], lossesCarriedBy: 'provider' } }), 'verify synthetic provider');
  ok(await agency.call('brands.payment-account.set', { brandId: brand.id, paymentAccountId: account.id }), 'select the agency seller');
  const plan = ok<{ id: string }>(await agency.call('client-plans.create', {
    brandId: brand.id, name: 'Studio CRM', price: { currency: 'USD', amountMicros: 99_000_000 }, interval: 'month', trialDays: 0,
  }), 'create the monthly plan');
  const visitor = h.anonymous('Harbor Digital').driver('rest');
  const checkout = ok<{ checkoutId: string }>(await visitor.call('client-plans.checkout', { clientPlanId: plan.id, businessName: company, email }), 'open the paid signup');
  const money = { currency: 'USD', amountMicros: 99_000_000 };
  ok(await deliver(h, account.id, { type: 'payment.succeeded', data: { checkoutId: checkout.checkoutId, paymentId: randomUUID(), ...money } }), 'pay for the signup');
  await h.engine?.settle();
  const businesses = ok<{ clients: { id: string; name: string }[] }>(await agency.call('clients.list', { q: company }), 'find the paid workspace');
  expect(businesses.clients.map(c => c.name)).toEqual([company]);
  const id = businesses.clients[0]!.id;
  const home = '/s/' + id + '/home';
  const billing = '/s/' + id + '/settings/billing';
  const owner = (await h.signedIn(h.world.user(OWNER).email, { subAccountId: id })).driver('rest');
  const standing = async () => ok<{ pausedAt: string | null }>(await agency.call('clients.get', { id }), 'read the business standing').pausedAt;
  const signInBuyer = await openInvitation(email);
  ok(await owner.call('users.invite', { email: adminEmail, role: { builtIn: 'admin' } }), 'invite an independent workspace Admin');
  const signInAdmin = await openInvitation(adminEmail);
  const admin = await signInAdmin(billing);
  const summary = admin.getByTestId('client-plan-billing');
  await summary.waitFor();
  expect(await summary.innerText()).toContain('Studio CRM');
  expect(await admin.getByTestId('client-plan-cancel-open').count()).toBe(0);
  expect(await admin.getByTestId('client-plan-restart-open').count()).toBe(0);
  await admin.close();

  const buyer = await signInBuyer(billing);
  const card = buyer.getByTestId('client-plan-billing');
  await card.waitFor();
  const purchaser = (await h.signedIn(email, { subAccountId: id })).driver('rest');
  const receipt = async () => ok<{ subscription: { id: string; status: string } }>(await purchaser.call('client-plans.subscription.get', {}), 'read the buyer subscription').subscription;
  const original = await receipt();
  const contact = ok<{ id: string }>(await purchaser.call('contacts.create', { firstName: 'Before recovery' }), 'store a workspace record');
  const cancel = async () => {
    await buyer.getByTestId('client-plan-cancel-open').click();
    await buyer.getByTestId('client-plan-cancel-confirm').click();
    await buyer.getByRole('dialog').waitFor({ state: 'hidden' });
    await expect.poll(async () => (await receipt()).status).toBe('cancelling');
  };
  await cancel();
  await buyer.getByTestId('client-plan-restart-open').click();
  await buyer.getByTestId('client-plan-restart-confirm').click();
  await expect.poll(receipt).toMatchObject({ id: original.id, status: 'active' });
  expect(await buyer.getByTestId('client-plan-checkout').count()).toBe(0);
  await cancel();
  ok(await deliver(h, account.id, { type: 'subscription.updated', data: { subscriptionId: original.id, status: 'canceled' } }), 'finish the previous paid period');
  await expect.poll(standing).toBeTruthy();
  await buyer.close();

  const limited = await signInAdmin(billing);
  const limitedAccess = (await h.signedIn(adminEmail, { subAccountId: id })).driver('rest');
  expect(await limitedAccess.call('client-plans.subscription.get', {})).toMatchObject({ ok: false, error: { code: 'forbidden' } });
  await limited.getByText(/only a manager|not available|not allowed|permission|paused|access/i).first().waitFor();
  expect(await limited.getByTestId('client-plan-restart-open').count()).toBe(0);
  expect(await limited.getByTestId('client-plan-checkout').count()).toBe(0);
  await limited.close();

  const returning = await signInBuyer(home);
  await returning.waitForURL(u => u.pathname === billing, { timeout: 15_000 });
  const restart = returning.getByTestId('client-plan-restart-open');
  await restart.click();
  const response = returning.waitForResponse(r => new URL(r.url()).pathname === '/api/client-plans/restart' && r.request().method() === 'POST');
  await returning.getByTestId('client-plan-restart-confirm').click();
  const reply = await (await response).json() as { data?: { subscription: { id: string }; paymentRequestUrl: string }; error?: { code: string; message: string } };
  if (!reply.data) throw new Error('The verified checkout could not open: ' + reply.error?.message);
  const { data } = reply;
  const link = returning.getByTestId('client-plan-checkout');
  await link.waitFor();
  expect(await link.getAttribute('href')).toBe(data.paymentRequestUrl);
  expect(data.subscription.id).not.toBe(original.id);
  await returning.reload();
  await restart.click();
  await link.waitFor();
  expect(await link.getAttribute('href')).toBe(data.paymentRequestUrl);
  expect(await standing()).toBeTruthy();
  await returning.context().route(data.paymentRequestUrl, route => route.fulfill({ contentType: 'text/html', body: '<button>Pay synthetic invoice</button>' }));
  const checkoutTab = returning.context().waitForEvent('page');
  await link.click({ modifiers: ['Control'] });
  const provider = await checkoutTab;
  await provider.getByRole('button', { name: 'Pay synthetic invoice' }).click();
  ok(await deliver(h, account.id, { type: 'payment.succeeded', data: { subscriptionId: data.subscription.id, paymentId: randomUUID(), ...money } }), 'pay the replacement checkout');
  await expect.poll(standing).toBeNull();
  await provider.close();
  await returning.bringToFront();
  await returning.getByTestId('client-plan-cancel-open').waitFor({ timeout: 15_000 });
  expect(await returning.getByTestId('client-plan-billing').innerText()).toContain('Active');
  expect(await link.count()).toBe(0);
  const resumed = await signInBuyer(home);
  await resumed.getByTestId('module-home').waitFor();
  expect(new URL(resumed.url()).pathname).toBe(home);
  expect(ok<{ id: string }>(await purchaser.call('contacts.get', { id: contact.id }), 'read original business data').id).toBe(contact.id);
  await returning.close();
  await resumed.close();

  ok(await agency.call('clients.pause', { id }), 'simulate the agency manually pausing this restored workspace');
  const manual = await signInBuyer(billing);
  expect(await purchaser.call('client-plans.subscription.get', {})).toMatchObject({ ok: false, error: { code: 'forbidden' } });
  await manual.getByText(/not available|not allowed|permission|paused|access/i).first().waitFor();
  expect(await manual.getByTestId('client-plan-restart-open').count()).toBe(0);
  expect(await manual.getByTestId('client-plan-checkout').count()).toBe(0);
  await manual.close();
}, 180_000);
