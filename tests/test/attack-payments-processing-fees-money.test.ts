// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { randomUUID } from 'node:crypto';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import type { Harness, Outcome } from '../src/index.ts';
import { CARD, accounts, checkout, code, deliver, ok, oneTime, product, rest, said, tokenOf, usd, visitor, type Money } from './attack-payments.ts';
import { bootLifecycle, emailsTo, everyMonth, passPeriodEnd, plan, saveCard } from './attack-payments-lifecycle.ts';
import { GOOD, clientTree, linkOf, makeDocument, prose, send as sendDocument, template, typed } from './attack-documents-fields.ts';
import { download } from './attack-contacts.ts';
import {
  type Invoice,
  type Paid,
  chargedSince,
  feeColumns,
  feeOff,
  invoiceOf,
  invoiceRead,
  micros,
  owner as ownerOf,
  pageOf,
  payAsShown,
  payer,
  payOnPage,
  paymentRead,
  refundedSince,
  setFee,
  usdMicros,
} from './attack-payments-processing-fees.ts';

let h: Harness;
beforeAll(async () => {
  h = await bootLifecycle();
}, 10 * 60_000);
afterAll(async () => {
  await h?.close();
});

const LONG = 5 * 60_000;
const owner = () => ownerOf(h);
const EVERY_METHOD = ['card', 'apple-pay', 'google-pay', 'bank-debit'];
const settle = async () => {
  for (let i = 0; i < 3; i++) await h.engine?.settle();
};

interface Page {
  checkout: { status: string; total: Money };
  processingFee: { basisPoints: number; flat: Money | null; methods: string[]; onDueNow: Money } | null;
}
const checkoutPage = async (id: string): Promise<Page> => ok<Page>(await visitor(h).call('payments.checkout-pages.get', { checkoutId: id }), 'opening the checkout pay page');
interface Completed {
  checkout: { status: string; total: Money };
  order: { id: string; total: Money; status: string; paymentIds: string[] } | null;
  payment: { id: string; amount: Money; fee: Money } | null;
}
const soft = <T>(outcome: Outcome): T | null => (outcome.ok ? (outcome.data as T) : null);
const completeWith = (id: string, extra: Record<string, unknown> = {}): Promise<Outcome> => visitor(h).call('payments.checkouts.complete', { id, card: CARD, ...extra }, { operationId: randomUUID() });
async function paymentsOfOrder(orderId: string): Promise<{ method: string; amount: number; fee: number; status: string }[]> {
  const { rows } = await h.pools.admin.query<{ method: string; amount_micros: string; fee_micros: string; status: string }>('SELECT method, amount_micros, fee_micros, status FROM payments.payments WHERE order_id = $1 ORDER BY method DESC, created_at, id', [orderId]);
  return rows.map((r) => ({ method: r.method, amount: Number(r.amount_micros), fee: Number(r.fee_micros), status: r.status }));
}
async function feesOfContact(contactId: string): Promise<{ amount: number; fee: number }[]> {
  const { rows } = await h.pools.admin.query<{ amount_micros: string; fee_micros: string }>("SELECT amount_micros, fee_micros FROM payments.payments WHERE contact_id = $1 AND status = 'succeeded' ORDER BY created_at, id", [contactId]);
  return rows.map((r) => ({ amount: Number(r.amount_micros), fee: Number(r.fee_micros) }));
}

describe('a checkout paid by card', () => {
  const seen = {
    shown: null as Page['processingFee'],
    refused: { code: '', names: false, charged: [] as number[], status: '' },
    paid: null as { charged: number[]; order: number | null; checkout: number | null; payment: number | null; fee: number | null; status: string } | null,
    gift: null as { shown: number | null; wrong: string; charged: number[]; payments: unknown } | null,
    giftAll: null as { charged: number[]; payments: unknown; status: string } | null,
    cash: null as { charged: number[]; payments: unknown } | null,
    later: null as { shown: number | null; charged: number[]; payments: unknown; status: string } | null,
    recurring: null as { shown: number | null; charged: number[]; renewal: number[]; fees: unknown } | null,
  };
  beforeAll(async () => {
    await setFee(h, { basisPoints: 250 });
    const kit = await product(h, { oneTime: usd(49) });
    const items = [{ priceId: oneTime(kit).id, quantity: 1 }];
    const co = await checkout(h, items);
    seen.shown = (await checkoutPage(co.id)).processingFee;
    let mark = h.fakes.payments.sent.length;
    const refused = await completeWith(co.id);
    seen.refused = { code: code(refused), names: !refused.ok && (refused.error.fields ?? []).some((f) => f.path === 'confirmFee'), charged: chargedSince(h, mark), status: (await checkoutPage(co.id)).checkout.status };
    const done = soft<Completed>(await completeWith(co.id, { confirmFee: seen.shown?.onDueNow }));
    seen.paid = { charged: chargedSince(h, mark), order: micros(done?.order?.total), checkout: micros(done?.checkout.total), payment: micros(done?.payment?.amount), fee: micros(done?.payment?.fee), status: done?.checkout.status ?? '' };

    const nine = ok<{ code: string }>(await owner().call('payments.gift-cards.issue', { amount: usd(9) }), 'issuing a 9.00 gift card');
    const withGift = await checkout(h, items);
    const giftShown = micros((await checkoutPage(withGift.id)).processingFee?.onDueNow);
    mark = h.fakes.payments.sent.length;
    const wrong = code(await completeWith(withGift.id, { giftCardCode: nine.code, confirmFee: usdMicros(990_000) }));
    const g = soft<Completed>(await completeWith(withGift.id, { giftCardCode: nine.code, confirmFee: usdMicros(1_230_000) }));
    seen.gift = { shown: giftShown, wrong, charged: chargedSince(h, mark), payments: await paymentsOfOrder(g?.order?.id ?? randomUUID()) };

    const sixty = ok<{ code: string }>(await owner().call('payments.gift-cards.issue', { amount: usd(60) }), 'issuing a 60.00 gift card');
    const allGift = await checkout(h, items);
    mark = h.fakes.payments.sent.length;
    const a = ok<Completed>(await visitor(h).call('payments.checkouts.complete', { id: allGift.id, giftCardCode: sixty.code }, { operationId: randomUUID() }), 'paying it all by gift card');
    seen.giftAll = { charged: chargedSince(h, mark), payments: await paymentsOfOrder(a.order?.id ?? ''), status: a.checkout.status };

    ok(await owner().call('payments.manual-methods.update', { methods: [{ method: 'cash', on: true, instructions: 'Pay at the front desk.' }] }), 'switching cash on');
    const byHand = await checkout(h, items);
    mark = h.fakes.payments.sent.length;
    const placed = ok<Completed>(await visitor(h).call('payments.checkouts.complete', { id: byHand.id, method: 'cash' }, { operationId: randomUUID() }), 'placing the order to pay in cash');
    seen.cash = { charged: chargedSince(h, mark), payments: await paymentsOfOrder(placed.order?.id ?? '') };
    const laterShown = micros((await checkoutPage(byHand.id)).processingFee?.onDueNow);
    const l = soft<Completed>(await completeWith(byHand.id, { confirmFee: usdMicros(1_230_000) }));
    seen.later = { shown: laterShown, charged: chargedSince(h, mark), payments: await paymentsOfOrder(placed.order?.id ?? randomUUID()), status: l?.checkout.status ?? '' };
    ok(await owner().call('payments.manual-methods.update', { methods: [{ method: 'cash', on: false }] }), 'switching cash off');

    const monthly = await plan(h, [everyMonth(usd(20))]);
    const sub = await checkout(h, [{ priceId: monthly.prices[0]?.id, quantity: 1 }]);
    const subShown = micros((await checkoutPage(sub.id)).processingFee?.onDueNow);
    mark = h.fakes.payments.sent.length;
    soft<Completed>(await completeWith(sub.id, { confirmFee: usdMicros(500_000) }));
    const charged = chargedSince(h, mark);
    await settle();
    const { rows } = await h.pools.admin.query<{ id: string; contact_id: string }>('SELECT id, contact_id FROM payments.subscriptions WHERE checkout_id = $1', [sub.id]);
    const subscription = rows[0];
    const renewMark = h.fakes.payments.sent.length;
    if (subscription) await passPeriodEnd(h, subscription.id);
    await settle();
    seen.recurring = { shown: subShown, charged, renewal: chargedSince(h, renewMark), fees: subscription ? await feesOfContact(subscription.contact_id) : 'no subscription' };
    await feeOff(h);
  }, 2 * LONG);

  it('the page shows the fee on its 49.00 total: 2.5% is 1.225, up to 1.23', () => {
    expect(seen.shown).toEqual({ basisPoints: 250, flat: null, methods: ['card'], onDueNow: usdMicros(1_230_000) });
  });
  it('paying with no fee confirmed is invalid_input naming confirmFee, with nothing charged and the checkout still open', () => {
    expect(seen.refused).toEqual({ code: 'invalid_input', names: true, charged: [], status: 'open' });
  });
  it('confirming 1.23 charges 50.23 once; the order and the checkout total 49.00, and the payment keeps the 1.23 apart', () => {
    expect(seen.paid).toEqual({ charged: [50_230_000], order: 49_000_000, checkout: 49_000_000, payment: 50_230_000, fee: 1_230_000, status: 'paid' });
  });
  it("with a 9.00 gift card the card bears the fee on the 40.00 left (1.00: 0.99 is refused) and, the 1.23 the page showed for the whole confirmed, is charged the lower 41.00; the gift card's part bears none", () => {
    expect(seen.gift).toEqual({
      shown: 1_230_000,
      wrong: 'invalid_input',
      charged: [41_000_000],
      payments: [
        { method: 'gift-card', amount: 9_000_000, fee: 0, status: 'succeeded' },
        { method: 'card', amount: 41_000_000, fee: 1_000_000, status: 'succeeded' },
      ],
    });
  });
  it('a gift card that pays it all asks no fee and charges no card', () => {
    expect(seen.giftAll).toEqual({ charged: [], payments: [{ method: 'gift-card', amount: 49_000_000, fee: 0, status: 'succeeded' }], status: 'paid' });
  });
  it('cash bears none: the order waits with a 49.00 payment and no fee, nothing charged', () => {
    expect(seen.cash).toEqual({ charged: [], payments: [{ method: 'cash', amount: 49_000_000, fee: 0, status: 'processing' }] });
  });
  it('the waiting order paid later by card bears the fee on what is left: the page shows 1.23 and the card is charged 50.23', () => {
    expect(seen.later).toEqual({
      shown: 1_230_000,
      charged: [50_230_000],
      payments: [
        { method: 'cash', amount: 49_000_000, fee: 0, status: 'failed' },
        { method: 'card', amount: 50_230_000, fee: 1_230_000, status: 'succeeded' },
      ],
      status: 'paid',
    });
  });
  it("a monthly plan's first charge at the checkout bears the fee (20.50); its renewal is charged 20.00 with none", () => {
    expect(seen.recurring).toEqual({ shown: 500_000, charged: [20_500_000], renewal: [20_000_000], fees: [{ amount: 20_500_000, fee: 500_000 }, { amount: 20_000_000, fee: 0 }] });
  });
});

describe('the 10% cap at a checkout', () => {
  const seen = { shown: null as Page['processingFee'], charged: [] as number[], order: null as number | null, fee: null as number | null, receipt: '', said: '' };
  beforeAll(async () => {
    await setFee(h, { basisPoints: 290, flat: usd(25) });
    const kit = await product(h, { oneTime: usd(49) });
    const email = `isolde.marchbank.${randomUUID().slice(0, 6)}@example.com`;
    const co = ok<{ id: string }>(await visitor(h).call('payments.checkouts.create', { items: [{ priceId: oneTime(kit).id, quantity: 1 }], customer: { email } }), 'starting a checkout');
    seen.shown = (await checkoutPage(co.id)).processingFee;
    const mark = h.fakes.payments.sent.length;
    const emails = h.fakes.email.sent.length;
    const out = await completeWith(co.id, { confirmFee: seen.shown?.onDueNow ?? usdMicros(4_900_000) });
    const done = soft<Completed>(out);
    Object.assign(seen, { charged: chargedSince(h, mark), order: micros(done?.order?.total), fee: micros(done?.payment?.fee), said: said(out).slice(0, 240) });
    await settle();
    seen.receipt = emailsTo(h, email, emails).map((m) => `${m.subject}\n${m.text ?? ''}`).join('\n---\n');
    await feeOff(h);
  }, LONG);

  it('a 49.00 checkout at 2.9% + 25.00 shows the capped 4.90 and the card is charged 53.90; the order totals 49.00 and the payment keeps 4.90', () => {
    expect({ shown: seen.shown, charged: seen.charged, order: seen.order, fee: seen.fee }, seen.said).toEqual({
      shown: { basisPoints: 290, flat: usdMicros(25_000_000), methods: ['card'], onDueNow: usdMicros(4_900_000) },
      charged: [53_900_000],
      order: 49_000_000,
      fee: 4_900_000,
    });
  });
  it("the order's receipt says the capped fee, 4.90, and 53.90 paid", () => {
    expect({ total: seen.receipt.includes('Total: $49.00'), fee: seen.receipt.includes('Processing fee: $4.90'), paid: seen.receipt.includes('Paid: $53.90') }, seen.receipt).toEqual({ total: true, fee: true, paid: true });
  });
});

describe('a fee that names no card, at a checkout (which takes cards alone)', () => {
  const seen = { shown: 'unread' as unknown, confirmed: { code: '', charged: [] as number[], fee: null as number | null, said: '' }, plain: { charged: [] as number[], fee: null as number | null } };
  beforeAll(async () => {
    await setFee(h, { basisPoints: 250, methods: ['apple-pay'] });
    const kit = await product(h, { oneTime: usd(49) });
    const co = await checkout(h, [{ priceId: oneTime(kit).id, quantity: 1 }]);
    const page = await checkoutPage(co.id);
    seen.shown = page.processingFee;
    let mark = h.fakes.payments.sent.length;
    const confirmed = await completeWith(co.id, { confirmFee: page.processingFee?.onDueNow ?? usdMicros(1_230_000) });
    seen.confirmed = { code: code(confirmed), charged: chargedSince(h, mark), fee: micros(soft<Completed>(confirmed)?.payment?.fee), said: said(confirmed).slice(0, 240) };
    const other = await checkout(h, [{ priceId: oneTime(kit).id, quantity: 1 }]);
    mark = h.fakes.payments.sent.length;
    const plain = soft<Completed>(await completeWith(other.id));
    seen.plain = { charged: chargedSince(h, mark), fee: micros(plain?.payment?.fee) };
    await feeOff(h);
  }, LONG);

  it('a card pays 49.00 with no fee and none confirmed', () => {
    expect(seen.plain).toEqual({ charged: [49_000_000], fee: 0 });
  });
  it("a payer confirming 1.23 (Apple Pay's fee) for the card is charged the card's fee as it is, none: 49.00 once", () => {
    expect(seen.confirmed, seen.confirmed.said).toEqual({ code: 'ok', charged: [49_000_000], fee: 0, said: seen.confirmed.said });
  });
  it("regression: the checkout's page answers no fee for a fee named for Apple Pay alone, which a card (the only way it pays) never bears", () => {
    expect(seen.shown).toBeNull();
  });
});

describe('what the fee is worked out on: after a discount, with tax (in Cedar, which charges an 8% tax)', () => {
  const seen = { invoice: null as unknown, checkout: null as unknown };
  beforeAll(async () => {
    const cedar = ownerOf(h, 'Cedar');
    await setFee(h, { basisPoints: 290, flat: usd(0.3) }, 'Cedar');
    ok(await cedar.call('payments.taxes.create', { label: 'State sales tax', rateBps: 800 }), "adding Cedar's 8% tax");
    const inv = await invoiceOf(h, usd(100), { discount: { bps: 1000 } }, 'Cedar');
    const page = await pageOf(h, inv, 'Cedar');
    let mark = h.fakes.payments.sent.length;
    const paid = soft<Paid>(await payOnPage(h, inv, page.processingFee?.onDueNow ?? null, {}, 'Cedar'));
    seen.invoice = { total: micros(inv.total), shown: micros(page.processingFee?.onDueNow), charged: chargedSince(h, mark), fee: micros(paid?.payment.fee), paid: micros(paid?.invoice.amountPaid) };
    await setFee(h, { basisPoints: 250 }, 'Cedar');
    const kit = await product(h, { oneTime: usd(50), subAccount: 'Cedar' });
    const couponCode = `CEDAR${randomUUID().slice(0, 6).toUpperCase()}`;
    ok(await cedar.call('payments.coupons.create', { code: couponCode, percentOffBps: 1000 }), 'adding a 10% coupon');
    const co = ok<{ id: string }>(await visitor(h, 'Cedar').call('payments.checkouts.create', { items: [{ priceId: oneTime(kit).id, quantity: 1 }], customer: { email: `buyer-${randomUUID()}@example.com` }, couponCode }), 'starting a checkout with the coupon');
    const coPage = ok<Page>(await visitor(h, 'Cedar').call('payments.checkout-pages.get', { checkoutId: co.id }), 'opening its pay page');
    mark = h.fakes.payments.sent.length;
    const done = soft<Completed>(await visitor(h, 'Cedar').call('payments.checkouts.complete', { id: co.id, card: CARD, confirmFee: coPage.processingFee?.onDueNow }, { operationId: randomUUID() }));
    seen.checkout = { total: micros(coPage.checkout.total), shown: micros(coPage.processingFee?.onDueNow), charged: chargedSince(h, mark), fee: micros(done?.payment?.fee), order: micros(done?.order?.total) };
    await feeOff(h, 'Cedar');
  }, LONG);

  it('an invoice of 100.00 with 10% off and 8% tax totals 97.20 and bears 2.9% of that plus 0.30 (3.12): the provider is asked 100.32 and the invoice counts 97.20', () => {
    expect(seen.invoice).toEqual({ total: 97_200_000, shown: 3_120_000, charged: [100_320_000], fee: 3_120_000, paid: 97_200_000 });
  });
  it('a checkout of 50.00 with a 10% coupon and 8% tax totals 48.60 and bears 2.5% of that (1.215, up to 1.22): the card is charged 49.82 and the order totals 48.60', () => {
    expect(seen.checkout).toEqual({ total: 48_600_000, shown: 1_220_000, charged: [49_820_000], fee: 1_220_000, order: 48_600_000 });
  });
});

describe('payments that bear no fee, with the fee on for every method', () => {
  const seen: Record<string, { charged: number[]; fee: number | null; said: string }> = {};
  const probe = { staffByToken: null as { code: string; charged: number[]; fee: number | null; said: string } | null, namesConfirmFee: false };
  beforeAll(async () => {
    await setFee(h, { basisPoints: 250, flat: usd(0.3), methods: EVERY_METHOD });
    const record = async (name: string, act: () => Promise<{ outcome: Outcome; paymentId: () => Promise<string | null> }>) => {
      const mark = h.fakes.payments.sent.length;
      const { outcome, paymentId } = await act();
      const id = outcome.ok ? await paymentId() : null;
      const customer = id ? (await h.pools.admin.query<{ contact_id: string }>('SELECT contact_id FROM payments.payments WHERE id = $1', [id])).rows[0]?.contact_id : undefined;
      const charged = h.fakes.payments.sent.slice(mark).filter((c) => customer === undefined || c.customer === customer).map((c) => c.amountMicros);
      seen[name] = { charged, fee: id ? (await feeColumns(h, id)).fee : null, said: said(outcome).slice(0, 300) };
    };
    const fromPayment = (o: Outcome) => () => Promise.resolve(o.ok ? ((o.data as { payment?: { id: string } | null; id?: string }).payment?.id ?? (o.data as { id?: string }).id ?? null) : null);

    const subscriber = await payer(h);
    const card = await saveCard(h, subscriber.id);
    const monthly = await plan(h, [everyMonth(usd(30))]);
    let started: Outcome = { ok: false } as Outcome;
    await record('a subscription started by staff on a saved card', async () => {
      started = await rest(h).call('payments.subscriptions.create', { contactId: subscriber.id, priceId: monthly.prices[0]?.id, paymentMethodId: card.id });
      return { outcome: started, paymentId: fromPayment(started) };
    });
    await record('its renewal', async () => {
      const id = started.ok ? (started.data as { subscription: { id: string } }).subscription.id : '';
      await passPeriodEnd(h, id);
      await settle();
      const { rows } = await h.pools.admin.query<{ id: string }>("SELECT id FROM payments.payments WHERE subscription_id = $1 AND status = 'succeeded' ORDER BY created_at DESC, id DESC LIMIT 1", [id]);
      return { outcome: { ok: true, data: {} } as Outcome, paymentId: () => Promise.resolve(rows[0]?.id ?? null) };
    });
    await record('payments.cards.charge', async () => {
      const o = await rest(h).call('payments.cards.charge', { paymentMethodId: card.id, amount: usd(50), description: 'Replacement retainer' });
      return { outcome: o, paymentId: fromPayment(o) };
    });
    await record('an invoice paid by staff with a saved card', async () => {
      const inv = await invoiceFor(subscriber.id, 100);
      const o = await rest(h).call('payments.invoices.pay', { id: inv.id, paymentMethodId: card.id });
      return { outcome: o, paymentId: fromPayment(o) };
    });
    await record('a payment recorded by hand', async () => {
      const inv = await invoiceFor(subscriber.id, 100);
      const o = await rest(h).call('payments.invoices.record-payment', { id: inv.id, amount: usd(100), method: 'cash' });
      return {
        outcome: o,
        paymentId: async () => {
          const { rows } = await h.pools.admin.query<{ id: string }>('SELECT id FROM payments.payments WHERE invoice_id = $1 ORDER BY created_at DESC LIMIT 1', [inv.id]);
          return rows[0]?.id ?? null;
        },
      };
    });
    const priced = await product(h, { oneTime: usd(100) });
    const signing = await template(h, { body: prose(clientTree([{ type: 'lineItems' }, { type: 'totals' }])), items: [{ priceId: oneTime(priced).id, quantity: 1 }], payment: 'on-sign' });
    await record('a document paid as it is signed', async () => {
      const signer = await payer(h);
      const doc = await sendDocument(h, (await makeDocument(h, signing.id, [{ contactId: signer.id }])).id);
      const o = await visitor(h).call('payments.documents.sign', { token: tokenOf(linkOf(doc, signer.id)), signature: typed('Margot Fairweather'), values: GOOD, card: CARD });
      return {
        outcome: o,
        paymentId: async () => {
          const { rows } = await h.pools.admin.query<{ id: string }>("SELECT id FROM payments.payments WHERE contact_id = $1 AND status = 'succeeded' ORDER BY created_at DESC LIMIT 1", [signer.id]);
          return rows[0]?.id ?? null;
        },
      };
    });
    const main = await product(h, { oneTime: usd(10) });
    const extra = await product(h, { oneTime: usd(25) });
    const offered = ok<{ id: string }>(await owner().call('payments.checkouts.create', { items: [{ priceId: oneTime(main).id, quantity: 1 }], customer: { email: `buyer-${randomUUID()}@example.com` }, upsell: [oneTime(extra).id] }), 'the seller offering an upsell');
    await record('the checkout the upsell follows (10.00 at 2.5% + 0.30)', async () => {
      const o = await completeWith(offered.id, { confirmFee: usdMicros(550_000) });
      return { outcome: o, paymentId: fromPayment(o) };
    });
    await settle();
    await record('an upsell', async () => {
      const o = await visitor(h).call('payments.upsells.accept', { checkoutId: offered.id, priceId: oneTime(extra).id }, { operationId: randomUUID() });
      return { outcome: o, paymentId: fromPayment(o) };
    });

    const tokenInvoice = await invoiceFor(subscriber.id, 100);
    const mark = h.fakes.payments.sent.length;
    const byToken = await rest(h).call('payments.invoices.pay', { token: tokenOf(tokenInvoice.payUrl), paymentMethodId: card.id });
    const tokenPaymentId = byToken.ok ? (byToken.data as Paid).payment.id : null;
    probe.staffByToken = { code: code(byToken), charged: chargedSince(h, mark), fee: tokenPaymentId ? (await feeColumns(h, tokenPaymentId)).fee : null, said: said(byToken).slice(0, 300) };
    probe.namesConfirmFee = !byToken.ok && (byToken.error.fields ?? []).some((f) => f.path === 'confirmFee');
    await feeOff(h);
  }, 2 * LONG);

  const NONE: [string, number][] = [
    ['a subscription started by staff on a saved card', 30_000_000],
    ['its renewal', 30_000_000],
    ['payments.cards.charge', 50_000_000],
    ['an invoice paid by staff with a saved card', 100_000_000],
    ['a document paid as it is signed', 100_000_000],
    ['an upsell', 25_000_000],
  ];
  for (const [name, amount] of NONE) {
    it(`${name} is charged ${amount / 1_000_000}.00 with no fee`, () => {
      expect(seen[name], seen[name]?.said).toEqual({ charged: [amount], fee: 0, said: seen[name]?.said });
    });
  }
  it('a payment recorded by hand charges nothing and keeps no fee', () => {
    expect(seen['a payment recorded by hand'], seen['a payment recorded by hand']?.said).toEqual({ charged: [], fee: 0, said: seen['a payment recorded by hand']?.said });
  });
  it('the checkout an upsell follows bears its own fee, 0.55 on 10.00', () => {
    const name = 'the checkout the upsell follows (10.00 at 2.5% + 0.30)';
    expect(seen[name], seen[name]?.said).toEqual({ charged: [10_550_000], fee: 550_000, said: seen[name]?.said });
  });
  it("staff paying by the page token with a saved card either goes through or is refused for the fee alone (naming confirmFee), never for anything else", () => {
    expect(probe.staffByToken?.code === 'ok' || probe.namesConfirmFee, probe.staffByToken?.said).toBe(true);
  });
  it("regression: staff paying an invoice by its page token with the Contact's saved card is charged 100.00 with no fee, as a staff charge of a saved card bears none", () => {
    expect(probe.staffByToken, probe.staffByToken?.said).toEqual({ code: 'ok', charged: [100_000_000], fee: 0, said: probe.staffByToken?.said });
  });
});

async function invoiceFor(contactId: string, dollars: number): Promise<Invoice> {
  const draft = ok<Invoice>(await owner().call('payments.invoices.create', { contactId, lines: [{ description: 'Orthodontic review', unitAmount: usd(dollars), quantity: 1 }] }), 'drafting');
  const sent = ok<{ invoices: { invoice: Invoice }[] }>(await owner().call('payments.invoices.send', { ids: [draft.id], channels: ['email'] }), 'sending').invoices[0]?.invoice;
  if (!sent) throw new Error('no invoice sent');
  return sent;
}

interface RefundOut {
  refund: { id: string; amount: Money; fee: Money; status: string };
  payment: { refunded: Money; fee: Money };
}
const refundOf = (paymentId: string, amount?: Money): Promise<Outcome> => owner().call('payments.refunds.create', { paymentId, ...(amount ? { amount } : {}) });
const back = (o: Outcome) => (o.ok ? { amount: micros((o.data as RefundOut).refund.amount), fee: micros((o.data as RefundOut).refund.fee) } : code(o));

async function paid103(extra: Record<string, unknown> = {}): Promise<Paid> {
  await setFee(h, { basisPoints: 290, flat: usd(0.3) });
  return payAsShown(h, await invoiceOf(h, usd(100), extra), extra['tips'] ? { tip: 0 } : {});
}

describe('refunds give the fee back in proportion, the last one the rest', () => {
  const seen = {
    three: null as unknown,
    uneven: null as unknown,
    roundedDown: null as unknown,
    whole: null as unknown,
    gross: null as unknown,
    tip: null as unknown,
    together: null as { oks: number; back: number; refunded: number | null; columns: unknown } | null,
  };
  beforeAll(async () => {
    const p = await paid103();
    let mark = h.fakes.payments.refunds.length;
    const first = await refundOf(p.payment.id, usd(33.33));
    const afterFirst = await paymentRead(h, p.payment.id);
    const second = await refundOf(p.payment.id, usd(33.33));
    const over = await refundOf(p.payment.id, usd(34.35));
    const third = await refundOf(p.payment.id);
    const more = await refundOf(p.payment.id, usd(0.01));
    const inv = await invoiceRead(h, p.invoice.id);
    const end = await paymentRead(h, p.payment.id);
    seen.three = {
      back: [back(first), back(second), back(third)],
      refundableAfterFirst: micros(afterFirst.refundable),
      over: code(over),
      more: code(more),
      provider: refundedSince(h, mark),
      payment: { refunded: micros(end.refunded), refundable: micros(end.refundable) },
      columns: await feeColumns(h, p.payment.id),
      invoice: { refunded: micros(inv.amountRefunded), paid: micros(inv.amountPaid), status: inv.status },
    };

    const u = await paid103();
    mark = h.fakes.payments.refunds.length;
    const parts = [await refundOf(u.payment.id, usd(10)), await refundOf(u.payment.id, usd(25.55)), await refundOf(u.payment.id)];
    seen.uneven = { back: parts.map(back), provider: refundedSince(h, mark), columns: await feeColumns(h, u.payment.id) };

    await setFee(h, { basisPoints: 250 });
    const down = await payAsShown(h, await invoiceOf(h, usd(100)));
    mark = h.fakes.payments.refunds.length;
    const downParts = [await refundOf(down.payment.id, usd(33.33)), await refundOf(down.payment.id, usd(33.33)), await refundOf(down.payment.id)];
    seen.roundedDown = { charged: micros(down.payment.amount), back: downParts.map(back), provider: refundedSince(h, mark), columns: await feeColumns(h, down.payment.id) };

    const w = await paid103();
    mark = h.fakes.payments.refunds.length;
    seen.whole = { back: back(await refundOf(w.payment.id)), provider: refundedSince(h, mark), columns: await feeColumns(h, w.payment.id) };

    const g = await paid103();
    const gross = await refundOf(g.payment.id, usd(103.2));
    seen.gross = { gross: code(gross), names: !gross.ok && (gross.error.fields ?? []).some((f) => f.path === 'amount'), says: !gross.ok && gross.error.message.includes('100.00'), then: back(await refundOf(g.payment.id, usd(100))) };

    const t = await paid103({ tips: { percentBps: [1000] } });
    mark = h.fakes.payments.refunds.length;
    const base = await refundOf(t.payment.id, usd(100));
    const tipBack = await refundOf(t.payment.id, usd(10));
    const tInv = await invoiceRead(h, t.invoice.id);
    seen.tip = { charged: micros(t.payment.amount), back: [back(base), back(tipBack)], provider: refundedSince(h, mark), columns: await feeColumns(h, t.payment.id), invoice: { refunded: micros(tInv.amountRefunded), status: tInv.status } };

    const c = await paid103();
    mark = h.fakes.payments.refunds.length;
    const outcomes = await Promise.all([1, 2, 3].map(() => refundOf(c.payment.id, usd(60))));
    const given = refundedSince(h, mark);
    seen.together = { oks: outcomes.filter((o) => o.ok).length, back: given.reduce((a, b) => a + b, 0), refunded: micros((await paymentRead(h, c.payment.id)).refunded), columns: await feeColumns(h, c.payment.id) };
    await feeOff(h);
  }, 2 * LONG);

  it('three refunds of a 103.20 payment (33.33, 33.33, the rest) give back 34.40 each, fees 1.07, 1.07 and 1.06; 34.35 is more than the 33.34 left, and nothing is left after', () => {
    expect(seen.three).toEqual({
      back: [
        { amount: 34_400_000, fee: 1_070_000 },
        { amount: 34_400_000, fee: 1_070_000 },
        { amount: 34_400_000, fee: 1_060_000 },
      ],
      refundableAfterFirst: 66_670_000,
      over: 'invalid_input',
      more: 'invalid_input',
      provider: [34_400_000, 34_400_000, 34_400_000],
      payment: { refunded: 103_200_000, refundable: 0 },
      columns: { amount: 103_200_000, fee: 3_200_000, feeRefunded: 3_200_000, refunded: 103_200_000 },
      invoice: { refunded: 100_000_000, paid: 100_000_000, status: 'refunded' },
    });
  });
  it('uneven refunds (10.00, 25.55, the rest) give back 10.32, 26.37 and 66.51: fees 0.32, 0.82 and the 2.06 left', () => {
    expect(seen.uneven).toEqual({
      back: [
        { amount: 10_320_000, fee: 320_000 },
        { amount: 26_370_000, fee: 820_000 },
        { amount: 66_510_000, fee: 2_060_000 },
      ],
      provider: [10_320_000, 26_370_000, 66_510_000],
      columns: { amount: 103_200_000, fee: 3_200_000, feeRefunded: 3_200_000, refunded: 103_200_000 },
    });
  });
  it('a 2.50 fee refunded in three (33.33, 33.33, the rest) gives back 34.16, 34.16 and 34.18: each share rounds down to 0.83, and the last gives back the 0.84 left, so all 102.50 goes back', () => {
    expect(seen.roundedDown).toEqual({
      charged: 102_500_000,
      back: [
        { amount: 34_160_000, fee: 830_000 },
        { amount: 34_160_000, fee: 830_000 },
        { amount: 34_180_000, fee: 840_000 },
      ],
      provider: [34_160_000, 34_160_000, 34_180_000],
      columns: { amount: 102_500_000, fee: 2_500_000, feeRefunded: 2_500_000, refunded: 102_500_000 },
    });
  });
  it('a refund of everything, with no amount, gives back 103.20 with the whole fee', () => {
    expect(seen.whole).toEqual({ back: { amount: 103_200_000, fee: 3_200_000 }, provider: [103_200_000], columns: { amount: 103_200_000, fee: 3_200_000, feeRefunded: 3_200_000, refunded: 103_200_000 } });
  });
  it('the 103.20 charged, named as the amount, is invalid_input naming amount and the 100.00 that can be refunded; 100.00 gives back 103.20', () => {
    expect(seen.gross).toEqual({ gross: 'invalid_input', names: true, says: true, then: { amount: 103_200_000, fee: 3_200_000 } });
  });
  it('with a 10.00 tip in 113.20: refunding the 100.00 gives back 103.20 (the whole fee), the tip after it 10.00 with none, and the invoice counts 100.00 refunded', () => {
    expect(seen.tip).toEqual({
      charged: 113_200_000,
      back: [
        { amount: 103_200_000, fee: 3_200_000 },
        { amount: 10_000_000, fee: 0 },
      ],
      provider: [103_200_000, 10_000_000],
      columns: { amount: 113_200_000, fee: 3_200_000, feeRefunded: 3_200_000, refunded: 113_200_000 },
      invoice: { refunded: 100_000_000, status: 'refunded' },
    });
  });
  it('three refunds of 60.00 asked at once: one goes, giving back 61.92 (its 1.92 share), never more than was charged', () => {
    expect(seen.together).toEqual({ oks: 1, back: 61_920_000, refunded: 61_920_000, columns: { amount: 103_200_000, fee: 3_200_000, feeRefunded: 1_920_000, refunded: 61_920_000 } });
  });
});

describe('a refund the provider fails, and refunds made at the provider', () => {
  const seen = { pending: null as unknown, failed: null as unknown, after: null as unknown, dashboard: null as unknown, dashUneven: null as unknown };
  beforeAll(async () => {
    const failRefund = async (payment: Paid['payment'], refundId: string, amountMicros: number) => {
      const key = (await h.pools.admin.query<{ provider_key: string }>('SELECT provider_key FROM payments.refunds WHERE id = $1', [refundId])).rows[0]?.provider_key;
      const took = (await accounts(h)).find((a) => a.id === payment.paymentAccountId);
      ok(await deliver(h, took?.id ?? '', { type: 'refund.failed', data: { paymentId: payment.providerPaymentId, idempotencyKey: key, amountMicros, reason: 'The card issuer returned the refund.' } }, took?.provider), 'the refund.failed event');
    };
    const invoiceFigures = async (id: string) => {
      const listed = ok<{ invoices: (Invoice & { amountRefunding?: Money })[] }>(await owner().call('payments.invoices.list', { limit: 200 }), 'listing invoices').invoices.find((i) => i.id === id);
      return { refunded: micros(listed?.amountRefunded), refunding: micros(listed?.amountRefunding), status: listed?.status };
    };
    const p = await paid103();
    h.fakes.payments.behaveNextRefund('timeout-after-accept');
    const held = ok<RefundOut>(await refundOf(p.payment.id, usd(50)), 'the refund whose answer is lost');
    const whileHeld = await paymentRead(h, p.payment.id);
    seen.pending = { refund: { amount: micros(held.refund.amount), fee: micros(held.refund.fee), status: held.refund.status }, refundable: micros(whileHeld.refundable), columns: await feeColumns(h, p.payment.id), invoice: await invoiceFigures(p.invoice.id) };
    await failRefund(p.payment, held.refund.id, 51_600_000);
    const afterFail = await paymentRead(h, p.payment.id);
    seen.failed = { refundable: micros(afterFail.refundable), refunded: micros(afterFail.refunded), columns: await feeColumns(h, p.payment.id), invoice: await invoiceFigures(p.invoice.id) };
    const again = await refundOf(p.payment.id, usd(50));
    seen.after = { back: back(again), said: said(again).slice(0, 200) };

    const d = await paid103();
    const acct = d.payment.paymentAccountId ?? '';
    const dash = async (amountMicros: number) => ok(await deliver(h, acct, { type: 'refund.succeeded', data: { paymentId: d.payment.providerPaymentId, refundId: `re_dash_${randomUUID()}`, amountMicros } }), 'a refund made at the provider');
    await dash(51_600_000);
    const half = await feeColumns(h, d.payment.id);
    const halfRead = await paymentRead(h, d.payment.id);
    await dash(51_600_000);
    const dInv = await invoiceRead(h, d.invoice.id);
    const { rows: dRefunds } = await h.pools.admin.query<{ amount_micros: string; fee_micros: string }>('SELECT amount_micros, fee_micros FROM payments.refunds WHERE payment_id = $1 ORDER BY created_at, id', [d.payment.id]);
    seen.dashboard = { half, refundable: micros(halfRead.refundable), end: await feeColumns(h, d.payment.id), refunds: dRefunds.map((r) => [Number(r.amount_micros), Number(r.fee_micros)]), invoice: { refunded: micros(dInv.amountRefunded), status: dInv.status } };

    const e = await paid103();
    ok(await deliver(h, e.payment.paymentAccountId ?? '', { type: 'refund.succeeded', data: { paymentId: e.payment.providerPaymentId, refundId: `re_dash_${randomUUID()}`, amountMicros: 10_000_000 } }), 'a 10.00 refund made at the provider');
    const eRead = await paymentRead(h, e.payment.id);
    seen.dashUneven = { refundable: micros(eRead.refundable), columns: await feeColumns(h, e.payment.id), rest: back(await refundOf(e.payment.id)), end: await feeColumns(h, e.payment.id) };
    await feeOff(h);
  }, 2 * LONG);

  it('a refund of 50.00 whose first answer is lost holds 51.60 (its 1.60 share) off the payment, 50.00 left to refund; the invoice counts 50.00 refunded, never the fee', () => {
    expect(seen.pending).toEqual({
      refund: { amount: 51_600_000, fee: 1_600_000, status: 'pending' },
      refundable: 50_000_000,
      columns: { amount: 103_200_000, fee: 3_200_000, feeRefunded: 1_600_000, refunded: 51_600_000 },
      invoice: { refunded: 50_000_000, refunding: 0, status: 'partly-refunded' },
    });
  });
  it('once the provider says it failed, its share of the fee goes back with it: nothing refunded, 100.00 refundable, the invoice as paid', () => {
    expect(seen.failed).toEqual({ refundable: 100_000_000, refunded: 0, columns: { amount: 103_200_000, fee: 3_200_000, feeRefunded: 0, refunded: 0 }, invoice: { refunded: 0, refunding: 0, status: 'paid' } });
  });
  it('and the same 50.00 refunded again after it gives back 51.60 with its 1.60 share', () => {
    expect(seen.after).toEqual({ back: { amount: 51_600_000, fee: 1_600_000 }, said: (seen.after as { said: string } | null)?.said });
  });
  it('refunds made at the provider of 51.60 and 51.60 take 1.60 of the fee each; the invoice counts 100.00 refunded', () => {
    expect(seen.dashboard).toEqual({
      half: { amount: 103_200_000, fee: 3_200_000, feeRefunded: 1_600_000, refunded: 51_600_000 },
      refundable: 50_000_000,
      end: { amount: 103_200_000, fee: 3_200_000, feeRefunded: 3_200_000, refunded: 103_200_000 },
      refunds: [
        [51_600_000, 1_600_000],
        [51_600_000, 1_600_000],
      ],
      invoice: { refunded: 100_000_000, status: 'refunded' },
    });
  });
  it('10.00 made at the provider takes 0.31 of the fee (3.20 x 10.00 / 103.20); refunding the rest by the tools gives back 93.20 with the 2.89 left', () => {
    expect(seen.dashUneven).toEqual({
      refundable: 90_310_000,
      columns: { amount: 103_200_000, fee: 3_200_000, feeRefunded: 310_000, refunded: 10_000_000 },
      rest: { amount: 93_200_000, fee: 2_890_000 },
      end: { amount: 103_200_000, fee: 3_200_000, feeRefunded: 3_200_000, refunded: 103_200_000 },
    });
  });
});

interface Txn {
  id: string;
  kind: string;
  amount: Money;
  fee: Money | null;
  refundable: Money | null;
  tip: Money | null;
}

describe('the fee as its own figure in what the tools answer', () => {
  const seen = { get: null as unknown, list: null as unknown, header: [] as string[], rows: null as unknown, noFee: null as unknown };
  beforeAll(async () => {
    const p = await paid103();
    const refunded = ok<RefundOut>(await refundOf(p.payment.id, usd(33.33)), 'refunding 33.33');
    const read = await paymentRead(h, p.payment.id);
    seen.get = { amount: micros(read.amount), fee: micros(read.fee), refunded: micros(read.refunded), refundable: micros(read.refundable) };
    const { rows } = await h.pools.admin.query<{ contact_id: string }>('SELECT contact_id FROM payments.payments WHERE id = $1', [p.payment.id]);
    const contactId = rows[0]?.contact_id ?? '';
    const listed = ok<{ transactions: Txn[] }>(await owner().call('payments.transactions.list', { contactId, limit: 50 }), 'listing the transactions').transactions;
    const view = (t: Txn | undefined) => (t ? { kind: t.kind, amount: micros(t.amount), fee: micros(t.fee), refundable: micros(t.refundable) } : null);
    seen.list = { payment: view(listed.find((t) => t.id === p.payment.id)), refund: view(listed.find((t) => t.id === refunded.refund.id)) };
    const exported = ok<{ fileId: string | null }>(await owner().call('payments.transactions.export', { contactId }), 'exporting the transactions');
    const csv = exported.fileId ? await download(h, owner(), exported.fileId) : '';
    const lines = csv.trim().split('\n').map((l) => l.split(',').map((c) => c.replace(/"/g, '')));
    seen.header = lines[0] ?? [];
    const at = seen.header.indexOf('feeMicros');
    seen.rows = Object.fromEntries(lines.slice(1).map((l) => [l[0] === p.payment.id ? 'payment' : l[0] === refunded.refund.id ? 'refund' : (l[0] ?? ''), { amount: l[seen.header.indexOf('amountMicros')], fee: at < 0 ? 'no column' : l[at] }]));
    await feeOff(h);
    const plain = await payAsShown(h, await invoiceOf(h, usd(80)));
    const plainRead = await paymentRead(h, plain.payment.id);
    seen.noFee = { answered: micros(plain.payment.fee), get: micros(plainRead.fee), refundable: micros(plainRead.refundable) };
  }, LONG);

  it('payments.payments.get answers 103.20 with its 3.20 fee, 34.40 refunded and 66.67 refundable', () => {
    expect(seen.get).toEqual({ amount: 103_200_000, fee: 3_200_000, refunded: 34_400_000, refundable: 66_670_000 });
  });
  it("payments.transactions.list answers the payment's fee and refundable, and the refund's share of the fee", () => {
    expect(seen.list).toEqual({ payment: { kind: 'payment', amount: 103_200_000, fee: 3_200_000, refundable: 66_670_000 }, refund: { kind: 'refund', amount: 34_400_000, fee: 1_070_000, refundable: null } });
  });
  it('the transactions export has a feeMicros column: 3200000 on the payment, 1070000 on the refund', () => {
    expect({ column: seen.header.includes('feeMicros'), rows: seen.rows }).toEqual({ column: true, rows: { payment: { amount: '103200000', fee: '3200000' }, refund: { amount: '34400000', fee: '1070000' } } });
  });
  it('a payment with no fee answers a fee of nothing', () => {
    expect(seen.noFee).toEqual({ answered: 0, get: 0, refundable: 80_000_000 });
  });
});

describe('receipts say the fee as its own line', () => {
  const seen = { payment: '', refund: { subject: '', body: '' }, order: '', plain: '' };
  beforeAll(async () => {
    await setFee(h, { basisPoints: 290, flat: usd(0.3) });
    const who = await payer(h);
    const draft = ok<Invoice>(await owner().call('payments.invoices.create', { contactId: who.id, lines: [{ description: 'Implant consultation', unitAmount: usd(100), quantity: 1 }] }), 'drafting');
    const inv = ok<{ invoices: { invoice: Invoice }[] }>(await owner().call('payments.invoices.send', { ids: [draft.id], channels: ['email'] }), 'sending').invoices[0]?.invoice as Invoice;
    let mark = h.fakes.email.sent.length;
    const p = await payAsShown(h, inv);
    await settle();
    seen.payment = emailsTo(h, who.email, mark).map((m) => `${m.subject}\n${m.text ?? ''}`).join('\n---\n');
    mark = h.fakes.email.sent.length;
    ok(await refundOf(p.payment.id, usd(33.33)), 'refunding 33.33');
    await settle();
    const r = emailsTo(h, who.email, mark).find((m) => /refund/i.test(m.subject));
    seen.refund = { subject: r?.subject ?? '', body: r?.text ?? '' };
    const kit = await product(h, { oneTime: usd(49) });
    const email = `oriana.blackwood.${randomUUID().slice(0, 6)}@example.com`;
    const co = ok<{ id: string }>(await visitor(h).call('payments.checkouts.create', { items: [{ priceId: oneTime(kit).id, quantity: 1 }], customer: { email } }), 'starting a checkout');
    mark = h.fakes.email.sent.length;
    ok(await completeWith(co.id, { confirmFee: usdMicros(1_720_000) }), 'paying the checkout');
    await settle();
    seen.order = emailsTo(h, email, mark).map((m) => `${m.subject}\n${m.text ?? ''}`).join('\n---\n');
    await feeOff(h);
    const plainWho = await payer(h);
    const plainDraft = ok<Invoice>(await owner().call('payments.invoices.create', { contactId: plainWho.id, lines: [{ description: 'Check-up', unitAmount: usd(60), quantity: 1 }] }), 'drafting');
    const plainInv = ok<{ invoices: { invoice: Invoice }[] }>(await owner().call('payments.invoices.send', { ids: [plainDraft.id], channels: ['email'] }), 'sending').invoices[0]?.invoice as Invoice;
    mark = h.fakes.email.sent.length;
    await payAsShown(h, plainInv);
    await settle();
    seen.plain = emailsTo(h, plainWho.email, mark).map((m) => `${m.subject}\n${m.text ?? ''}`).join('\n---\n');
  }, LONG);

  it("the payer's receipt for 103.20 says the 3.20 processing fee as its own line", () => {
    expect({ received: seen.payment.includes('We received $103.20'), fee: seen.payment.includes('Processing fee: $3.20, included in $103.20.') }, seen.payment).toEqual({ received: true, fee: true });
  });
  it("staff's refund of 33.33 sends a receipt for 34.40 that says the 1.07 fee refunded", () => {
    expect({ subject: seen.refund.subject.startsWith('Refund of $34.40'), fee: seen.refund.body.includes('Processing fee refunded: $1.07, included in $34.40.') }, JSON.stringify(seen.refund)).toEqual({ subject: true, fee: true });
  });
  it("an order's receipt lists the total, then the processing fee and what was paid", () => {
    expect({ total: seen.order.includes('Total: $49.00'), fee: seen.order.includes('Processing fee: $1.72'), paid: seen.order.includes('Paid: $50.72'), received: seen.order.includes('We received $50.72') }, seen.order).toEqual({ total: true, fee: true, paid: true, received: true });
  });
  it('a payment with no fee says no fee line', () => {
    expect({ receipt: seen.plain.includes('We received $60.00'), fee: seen.plain.includes('Processing fee') }, seen.plain).toEqual({ receipt: true, fee: false });
  });
});

