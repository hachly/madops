// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { randomBytes, randomUUID } from 'node:crypto';
import type { Page } from '@playwright/test';
import { afterAll, beforeAll, expect, it } from 'vitest';
import { boot, type Harness } from '../src/index.ts';
import { ok, rest } from './attack-account.ts';
import { deliver, usd } from './attack-payments.ts';

let h: Harness;
let seller: string;
let plan: string;
const name = 'Alder workshop team';
const email = 'billing@alder-workshop.example';
let purchasedBusiness: string;

beforeAll(async () => {
  h = await boot({ engine: true });
  const agency = rest(h);
  const brandId = h.world.brand('Harbor Digital').id;
  seller = ok<{ account: { id: string } }>(await agency.call('payments.accounts.connect', { provider: 'fake' }), 'connect the synthetic seller').account.id;
  ok(await deliver(h, seller, { type: 'account.updated', data: { ready: true, requirements: [], lossesCarriedBy: 'provider' } }), 'verify the seller');
  ok(await agency.call('brands.payment-account.set', { brandId, paymentAccountId: seller }), 'choose the seller for this Brand');
  plan = ok<{ id: string }>(await agency.call('client-plans.create', {
    brandId, name: 'Workshop monthly', price: usd(20), interval: 'month', perSeat: true, seats: 3, setupFee: usd(4),
  }), 'create the three-seat plan').id;
  ok(await agency.call('client-plans.coupons.create', { clientPlanId: plan, code: 'SPRING5', months: 2, amountOff: usd(5) }), 'discount two invoices by five dollars each');
  const checkout = ok<{ checkoutId: string; amountDue: ReturnType<typeof usd> }>(await h.anonymous('Harbor Digital').driver('rest').call('client-plans.checkout', {
    clientPlanId: plan, businessName: name, email, couponCode: 'SPRING5',
  }), 'open the public offer as a buyer');
  expect(checkout.amountDue).toEqual(usd(59));
  ok(await deliver(h, seller, { type: 'payment.succeeded', data: { checkoutId: checkout.checkoutId, paymentId: randomUUID(), ...usd(59) } }), 'collect the first discounted period and setup fee');
  await h.engine?.settle();
  const businesses = ok<{ clients: { id: string; name: string }[] }>(await agency.call('clients.list', { q: name }), 'find the purchased workspace').clients;
  expect(businesses.map(b => b.name)).toEqual([name]);
  purchasedBusiness = businesses[0]!.id;
}, 180_000);
afterAll(async () => { await h?.close(); });

async function pays(subscriptionId: string, dollars: number) {
  ok(await deliver(h, seller, { type: 'payment.succeeded', data: { subscriptionId, paymentId: randomUUID(), ...usd(dollars) } }), 'collect the subscription invoice');
  await h.engine?.settle();
}

async function checkBill(page: Page, total: string, period: 'month' | 'year', seats: number, seatRate: string) {
  const card = page.getByTestId('client-plan-billing');
  await card.waitFor();
  const text = await card.innerText();
  expect.soft(text, 'the complete recurring amount the buyer owes each month').toContain(total + ' per ' + period);
  expect.soft(text).toContain(seats + ' seats at renewal');
  expect.soft(text, 'the agreed price of one seat before an invoice-level coupon').toContain(seatRate + ' per seat');
  expect.soft(text).not.toContain('Price per seat');
}

it('shows the verified purchaser the next discounted invoice for all three seats, then the original renewal once the coupon expires', async () => {
  const delivered = () => h.fakes.email.sent.find(message => message.to.includes(email));
  await expect.poll(delivered, { timeout: 15_000 }).toBeTruthy();
  const mail = delivered();
  const href = (mail?.text || mail?.html || '').match(/https?:\/\/[^\s<>"']+/)?.[0];
  if (!href) throw new Error('The paid buyer has no local invitation');
  const invitation = new URL(href.replaceAll('&amp;', '&'));
  const page = await (await h.browser()).page({ host: invitation.hostname, phone: { width: 390, height: 844 } });
  try {
    const password = randomBytes(18).toString('base64url') + '3!';
    await page.goto(invitation.href);
    await page.locator('#invite-password').fill(password);
    await page.locator('#invite-again').fill(password);
    await page.locator('form button[type=submit]').click();
    await page.waitForURL(url => url.pathname.startsWith('/s/' + purchasedBusiness + '/'));
    await page.goto(invitation.origin + '/s/' + purchasedBusiness + '/settings/billing');
    await checkBill(page, '$55.00', 'month', 3, '$20.00');
    const buyer = (await h.signedIn(email, { subAccountId: purchasedBusiness })).driver('rest');
    const { subscription } = ok<{ subscription: { id: string; quantity: number } }>(await buyer.call('client-plans.subscription.get', {}), 'read the buyer’s paid subscription');
    expect(subscription.quantity).toBe(3);
    await pays(subscription.id, 55);
    await page.reload();
    await checkBill(page, '$60.00', 'month', 3, '$20.00');
  } finally { await page.context().close(); }
}, 120_000);

it('shows the undiscounted yearly seat total and an override and its removal only on the affected business', async () => {
  const agency = rest(h);
  const annual = ok<{ id: string }>(await agency.call('client-plans.create', {
    brandId: h.world.brand('Harbor Digital').id, name: 'Annual team', price: usd(24), interval: 'year', perSeat: true, seats: 12,
  }), 'create an ordinary yearly team offer').id;
  const subAccountId = h.world.subAccount('Acme').id;
  const assigned = ok<{ subscription: { id: string } }>(await agency.call('client-plans.assign', { clientPlanId: annual, subAccountId }), 'assign the annual plan');
  await pays(assigned.subscription.id, 288);
  const browser = await h.browser();
  const page = await browser.page({ as: 'Acme Owner', subAccount: 'Acme' });
  const other = (await h.signedIn(h.world.user('Owner of Harbor').email, { subAccountId: purchasedBusiness })).driver('rest');
  const otherBill = async () => ok<{ subscription: { id: string; quantity: number } }>(await other.call('client-plans.subscription.get', {}), 'read the other business’s original terms').subscription;
  const original = await otherBill();
  expect(original.quantity).toBe(3);
  try {
    await page.goto(browser.path('Acme', 'settings/billing'));
    for (const [rate, total] of [[undefined, '$288.00'], [30, '$360.00'], [null, '$288.00']] as const) {
      if (rate !== undefined) {
        ok(await agency.call('client-plans.price-override.set', { subAccountId, price: rate === null ? null : usd(rate) }), 'set or remove Acme’s private seat price');
        await page.reload();
      }
      await checkBill(page, total, 'year', 12, rate === 30 ? '$30.00' : '$24.00');
      expect(await otherBill()).toEqual(original);
    }
  } finally { await page.context().close(); }
}, 120_000);

it('shows only the monthly charge on a flat offer that includes several seats', async () => {
  const agency = rest(h);
  const brandId = h.world.brand('Harbor Digital').id;
  const flat = ok<{ id: string }>(await agency.call('client-plans.create', {
    brandId, name: 'Cedar flat plan', price: usd(49), interval: 'month', perSeat: false, seats: 5,
  }), 'create a flat offer with five included seats');
  const client = h.world.subAccount('Cedar').id;
  ok(await agency.call('client-plans.assign', { clientPlanId: flat.id, subAccountId: client }), 'assign the flat offer');
  const browser = await h.browser();
  const page = await browser.page({ as: 'Owner of Harbor', subAccount: 'Cedar' });
  try {
    await page.goto(browser.path('Cedar', 'settings/billing'));
    const bill = page.getByTestId('client-plan-billing');
    await bill.waitFor();
    const text = await bill.innerText();
    expect(text).toContain('$49.00 per month');
    expect(text).not.toContain('per seat');
    expect(text).not.toContain('$245.00');
  } finally { await page.context().close(); }
}, 120_000);
