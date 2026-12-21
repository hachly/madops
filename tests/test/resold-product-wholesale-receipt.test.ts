// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { randomUUID } from 'node:crypto';
import { expect, it } from 'vitest';
import { acceptanceTemplate } from '../src/acceptance/index.ts';
import { boot, type Harness } from '../src/index.ts';
import { ok, rest } from './attack-account.ts';
import { deliver, usd } from './attack-payments.ts';
import { CARD_1881 } from './attack-billing.ts';

const product = 'reputation-ai';

async function offer(h: Harness) {
  const owner = rest(h);
  const brandId = h.world.brand('Harbor Digital').id;
  const seller = ok<{ account: { id: string } }>(await owner.call('payments.accounts.connect', { provider: 'fake', label: 'Local resale processor' }), 'connect the merchant').account.id;
  ok(await deliver(h, seller, { type: 'account.updated', data: { ready: true, requirements: [], lossesCarriedBy: 'provider' } }), 'ready the local merchant');
  ok(await owner.call('brands.payment-account.set', { brandId, paymentAccountId: seller }), 'use the signed merchant for this Brand');
  const price = (value: number) => owner.call('reselling.price.set', { brandId, productKey: product, price: usd(value), interval: 'month' });
  ok(await price(79), 'offer the app to clients for 79 dollars a month');
  const catalog = ok<{ products: { key: string; ourPrice: { amountMicros: number } | null }[] }>(await owner.call('reselling.products.list', {}), 'read the agency wholesale cost');
  const wholesale = catalog.products.find(row => row.key === product)?.ourPrice?.amountMicros;
  if (!wholesale) throw new Error('A resold branded app should have a positive published wholesale price');
  const client = rest(h, 'Acme Admin', 'Acme');
  const checkout = ok<{ checkoutId: string; price: ReturnType<typeof usd> }>(await client.call('reselling.subscribe', { productKey: product }), 'open the client checkout');
  const mark = h.fakes.payments.sent.length;
  const priorInvoices = new Set((await invoices(h)).map(invoice => invoice.id));
  const record = (paymentId: string, retailPrice = checkout.price) => deliver(h, seller, { type: 'payment.succeeded', data: { paymentId, checkoutId: checkout.checkoutId, ...retailPrice } });
  const amounts = () => h.fakes.payments.sent.slice(mark).filter(charge => charge.customer === h.world.account('Harbor').id).map(charge => charge.amountMicros);
  const newInvoices = async () => (await invoices(h)).filter(invoice => !priorInvoices.has(invoice.id)).map(invoice => ({ status: invoice.status, amount: invoice.total.amountMicros }));
  async function subscriptionPrice() {
    const current = ok<{ products: { key: string; subscription: { price: ReturnType<typeof usd>; nextPrice: ReturnType<typeof usd> | null } | null }[] }>(await client.call('reselling.products.list', {}), 'read the price this business currently pays');
    const sub = current.products.find(row => row.key === product)?.subscription;
    return { now: sub?.price.amountMicros, next: sub?.nextPrice?.amountMicros ?? null };
  }
  return { seller, price, wholesale, record, amounts, newInvoices, subscriptionPrice };
}

async function invoices(h: Harness) {
  return ok<{ invoices: { id: string; status: string; total: ReturnType<typeof usd> }[] }>(await rest(h).call('billing.invoices.list', { limit: 100 }), 'read the real agency billing history').invoices;
}

it('charges and invoices the agency once per settled retail sale, and saves a new price for a genuine renewal', async () => {
  const h = await boot({ template: await acceptanceTemplate(), engine: true });
  try {
    const sale = await offer(h);
    const payment = 'pi_' + randomUUID();
    ok(await sale.record(payment), 'the customer paid the first period');
    expect(sale.amounts()).toEqual([sale.wholesale]);
    ok(await sale.price(89), 'set a new retail price for the next real period');
    ok(await sale.record(payment), 'a second signed notice for the first payment');
    const repeated = { sent: sale.amounts(), invoices: await sale.newInvoices(), price: await sale.subscriptionPrice() };
    ok(await sale.record('pi_' + randomUUID(), usd(89)), 'a different payment settles the next period');
    const invoice = { status: 'paid', amount: sale.wholesale };
    expect(repeated).toEqual({ sent: [sale.wholesale], invoices: [invoice], price: { now: usd(79).amountMicros, next: usd(89).amountMicros } });
    expect(sale.amounts()).toEqual([sale.wholesale, sale.wholesale]);
    expect(await sale.newInvoices()).toEqual([invoice, invoice]);
    expect(await sale.subscriptionPrice()).toEqual({ now: usd(89).amountMicros, next: null });
  } finally {
    await h.close();
  }
}, 180_000);

it('recovers an accepted wholesale charge with an unanswered first delivery when a different signed notice arrives', async () => {
  const h = await boot({ template: await acceptanceTemplate(), engine: true });
  try {
    const sale = await offer(h);
    const payment = 'pi_' + randomUUID();
    h.fakes.payments.behaveNext('timeout-until-settled');
    const pending = await sale.record(payment);
    expect(pending.ok).toBe(false);
    expect(sale.amounts()).toEqual([sale.wholesale]);
    expect(await sale.newInvoices()).toEqual([]);
    const owner = rest(h);
    const original = ok<{ card: { last4: string } }>(await owner.call('billing.get', {}), 'read the actual agency card before it changes').card;
    ok(await owner.call('billing.payment-methods.set', { token: CARD_1881 }), 'change the agency card for future purchases');
    await h.clock.advance(2 * 86_400_000);
    const charge = h.fakes.payments.charge.bind(h.fakes.payments);
    let newChargeRequests = 0;
    h.fakes.payments.charge = (request) => {
      if (request.customer === h.world.account('Harbor').id) newChargeRequests++;
      return charge(request);
    };
    const stillPending = await sale.record(payment);
    expect(stillPending.ok).toBe(false);
    expect(await sale.newInvoices()).toEqual([]);
    expect(h.fakes.payments.settleUnknown()).toHaveLength(1);
    ok(await sale.record(payment), 'a different signed event reports the same paid retail sale');
    ok(await sale.record(payment), 'the provider repeats the confirmation once more');
    expect(newChargeRequests).toBe(0);
    expect(sale.amounts()).toEqual([sale.wholesale]);
    expect(await sale.newInvoices()).toEqual([{ status: 'paid', amount: sale.wholesale }]);
    const invoice = (await invoices(h)).find(item => item.total.amountMicros === sale.wholesale && item.status === 'paid');
    if (!invoice) throw new Error('The recovered wholesale invoice should be visible to the agency');
    const receipt = ok<{ paidWith: { last4: string } }>(await owner.call('billing.invoices.get', { id: invoice.id }), 'read the card on the recovered receipt');
    const now = ok<{ card: { last4: string } }>(await owner.call('billing.get', {}), 'read the replacement card on file');
    expect({ receipt: receipt.paidWith.last4, original: original.last4, now: now.card.last4 }).toEqual({ receipt: '4242', original: '4242', now: '1881' });
  } finally {
    await h.close();
  }
}, 180_000);

it('reconciles the original agency charge when another paid invoice uses the next invoice number during the outage', async () => {
  const h = await boot({ template: await acceptanceTemplate(), engine: true });
  try {
    const sale = await offer(h);
    const charge = h.fakes.payments.charge.bind(h.fakes.payments);
    const parametersByKey = new Map<string, string>();
    h.fakes.payments.charge = (request) => {
      if (request.idempotencyKey) {
        const parameters = JSON.stringify([request.amountMicros, request.currency, request.customer, request.description]);
        const prior = parametersByKey.get(request.idempotencyKey);
        if (prior !== undefined && prior !== parameters) return Promise.reject(new Error('The processor requires the original payment parameters under this key.'));
        parametersByKey.set(request.idempotencyKey, parameters);
      }
      return charge(request);
    };
    const payment = 'pi_' + randomUUID();
    h.fakes.payments.behaveNext('timeout-until-settled');
    expect((await sale.record(payment)).ok).toBe(false);
    const other = ok<{ checkoutId: string; price: ReturnType<typeof usd> }>(await rest(h, 'Birch Admin', 'Birch').call('reselling.subscribe', { productKey: product }), 'a second business buys the product');
    ok(await deliver(h, sale.seller, { type: 'payment.succeeded', data: { paymentId: 'pi_' + randomUUID(), checkoutId: other.checkoutId, ...other.price } }), 'a different business pays and the agency receives that wholesale invoice');
    expect(await sale.newInvoices()).toEqual([{ status: 'paid', amount: sale.wholesale }]);
    expect(h.fakes.payments.settleUnknown()).toHaveLength(1);
    ok(await sale.record(payment), 'reconcile the original customer settlement after the intervening invoice');
    expect(sale.amounts()).toEqual([sale.wholesale, sale.wholesale]);
    expect(await sale.newInvoices()).toEqual([
      { status: 'paid', amount: sale.wholesale },
      { status: 'paid', amount: sale.wholesale },
    ]);
  } finally {
    await h.close();
  }
}, 180_000);
