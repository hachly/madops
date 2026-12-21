// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import type { Harness, Outcome } from '../src/index.ts';
import { CARD, OWNER, code, ok, rest, said, tokenOf, usd, visitor, type Money, type Payment } from './attack-payments.ts';
import { DAY, bootLifecycle, emailsTo, person, type Person } from './attack-payments-lifecycle.ts';

interface Line {
  kind: string;
  description: string;
  quantity: number;
  unitAmount: Money;
  discount: Money | null;
  taxRateBps: number;
  tax: Money;
  total: Money;
}
interface Part {
  id: string;
  dueOn: string;
  amount: Money;
  fee: Money;
  paid: Money;
  status: string;
}
interface Inv {
  id: string;
  number: string;
  status: string;
  currency: string;
  lines: Line[];
  subtotal: Money;
  tax: Money;
  total: Money;
  discountTotal: Money;
  amountPaid: Money;
  amountRefunded: Money;
  amountDue: Money;
  payUrl: string;
  paymentSchedule: Part[] | null;
}
type Paid = Payment & { tip: Money };

let h: Harness;
let who: Person;
beforeAll(async () => {
  h = await bootLifecycle();
  who = await person(h, 'Genevieve', 'Abernathy');
}, 10 * 60_000);
afterAll(async () => {
  await h?.close();
});

const owner = (subAccount = 'Acme') => rest(h, OWNER, subAccount);
const day = (offset: number) => new Date(h.clock.now() + offset * DAY).toISOString().slice(0, 10);
const cents = (m: Money | null | undefined) => (m ? m.amountMicros / 10_000 : null);
const line = (description: string, dollars: number, extra: Record<string, unknown> = {}) => ({ description, unitAmount: usd(dollars), quantity: 1, ...extra });
const draft = (lines: Record<string, unknown>[], extra: Record<string, unknown> = {}, contactId = who.id): Promise<Outcome> => owner().call('payments.invoices.create', { contactId, lines, ...extra });
const read = async (id: string) => ok<{ invoices: Inv[] }>(await owner().call('payments.invoices.list', { limit: 200 }), 'listing invoices').invoices.find((i) => i.id === id) as Inv;
async function sent(lines: Record<string, unknown>[], extra: Record<string, unknown> = {}): Promise<Inv> {
  const made = ok<Inv>(await draft(lines, extra), 'drafting');
  const out = ok<{ invoices: { invoice: Inv }[] }>(await owner().call('payments.invoices.send', { ids: [made.id], channels: ['email'] }), 'sending');
  return out.invoices[0]?.invoice as Inv;
}
const pay = (invoice: Inv, extra: Record<string, unknown> = {}): Promise<Outcome> => visitor(h).call('payments.invoices.pay', { token: tokenOf(invoice.payUrl), card: CARD, ...extra });
const wholeCents = (micros: number) => micros % 10_000 === 0;

describe('a discount on an invoice', () => {
  it('regression: of 10 USD over lines of 33.33, 33.33 and 33.34 is split to the cent: the shares sum to 10.00 and the total is 90.00', async () => {
    const invoice = ok<Inv>(await draft([line('Hedge trim', 33.33), line('Lawn edging', 33.33), line('Leaf clearance', 33.34)], { discount: { amount: usd(10) } }), 'drafting');
    const shares = invoice.lines.map((l) => l.discount?.amountMicros ?? 0);
    const seen = { shares: shares.map((s) => s / 10_000), sum: shares.reduce((a, b) => a + b, 0) / 10_000, whole: shares.every(wholeCents), discountTotal: cents(invoice.discountTotal), total: cents(invoice.total), lines: invoice.lines.reduce((a, l) => a + l.total.amountMicros, 0) / 10_000 };
    expect(JSON.stringify({ sum: seen.sum, whole: seen.whole, discountTotal: seen.discountTotal, total: seen.total, lines: seen.lines }), JSON.stringify(seen)).toBe(JSON.stringify({ sum: 1000, whole: true, discountTotal: 1000, total: 9000, lines: 9000 }));
  });

  it('regression: of 15% over lines of 19.99, 0.01 and 5.00 takes 3.75 in all, each share a whole cent, and none more than its line', async () => {
    const invoice = ok<Inv>(await draft([line('Bulb planting', 19.99), line('Plant label', 0.01), line('Compost bag', 5)], { discount: { bps: 1500 } }), 'drafting');
    const shares = invoice.lines.map((l) => l.discount?.amountMicros ?? 0);
    const seen = { shares: shares.map((s) => s / 10_000), sum: shares.reduce((a, b) => a + b, 0) / 10_000, whole: shares.every(wholeCents), within: invoice.lines.every((l, i) => (shares[i] ?? 0) <= l.unitAmount.amountMicros * l.quantity), discountTotal: cents(invoice.discountTotal), total: cents(invoice.total) };
    expect(JSON.stringify({ sum: seen.sum, whole: seen.whole, within: seen.within, discountTotal: seen.discountTotal, total: seen.total }), JSON.stringify(seen)).toBe(JSON.stringify({ sum: 375, whole: true, within: true, discountTotal: 375, total: 2125 }));
  });

  it('regression: is refused when it is more than the lines, a fraction of a cent or in another currency, and the same over MCP', async () => {
    const lines = [line('Pond clean', 80)];
    const mcp = h.assistant(OWNER, { subAccount: 'Acme' }).driver('mcp');
    const outcomes = [
      await draft(lines, { discount: { amount: usd(80.01) } }),
      await draft(lines, { discount: { amount: { amountMicros: 10_005_000, currency: 'USD' } } }),
      await draft(lines, { discount: { amount: { amountMicros: 10_000_000, currency: 'EUR' } } }),
      await draft(lines, { discount: { amount: usd(5), bps: 500 } }),
      await mcp.call('payments.invoices.create', { contactId: who.id, lines, discount: { amount: { amountMicros: 10_000_000, currency: 'EUR' } } }),
    ];
    const whole = await mcp.call('payments.invoices.create', { contactId: who.id, lines, discount: { amount: usd(80) } });
    expect(JSON.stringify({ refused: outcomes.map(code), all: whole.ok ? cents((whole.data as Inv).total) : code(whole) }), [...outcomes, whole].map(said).join(' | ').slice(0, 900)).toBe(
      JSON.stringify({ refused: ['invalid_input', 'invalid_input', 'invalid_input', 'invalid_input', 'invalid_input'], all: 0 }),
    );
  });
});

describe('a tip on an invoice', () => {
  it('regression: of 15% is charged on top (115.00 for 100.00), is never counted as paid, and is refunded last: 10.00 back comes off the invoice, everything back leaves the invoice refunded 100.00', async () => {
    const invoice = await sent([line('Garden design visit', 100)], { tips: { percentBps: [1000, 1500, 2000] } });
    const charges = h.fakes.payments.sent.length;
    const refunds = h.fakes.payments.refunds.length;
    const paid = ok<{ invoice: Inv; payment: Paid }>(await pay(invoice, { tip: 1 }), 'paying with the second tip');
    const charged = h.fakes.payments.sent.slice(charges).map((c) => c.amountMicros / 10_000);
    const first = { charged, tip: cents(paid.payment.tip), amount: cents(paid.payment.amount), invoicePaid: cents(paid.invoice.amountPaid), due: cents(paid.invoice.amountDue), status: paid.invoice.status };
    expect(JSON.stringify(first)).toBe(JSON.stringify({ charged: [11500], tip: 1500, amount: 11500, invoicePaid: 10000, due: 0, status: 'paid' }));
    ok(await owner().call('payments.refunds.create', { paymentId: paid.payment.id, amount: usd(10) }), 'refunding 10 USD');
    const part = await read(invoice.id);
    ok(await owner().call('payments.refunds.create', { paymentId: paid.payment.id }), 'refunding the rest');
    const all = await read(invoice.id);
    const back = h.fakes.payments.refunds.slice(refunds).reduce((a, r) => a + r.amountMicros, 0) / 10_000;
    const over = await owner().call('payments.refunds.create', { paymentId: paid.payment.id, amount: usd(0.01) });
    expect(JSON.stringify({ afterTen: cents(part.amountRefunded), afterAll: cents(all.amountRefunded), back, over: code(over) }), said(over)).toBe(JSON.stringify({ afterTen: 1000, afterAll: 10000, back: 11500, over: 'invalid_input' }));
  });

  it('regression: is taken only where the invoice offers it: a tip on an invoice with none, and a third tip where two are offered, charge nothing', async () => {
    const plain = await sent([line('Soil test', 40)]);
    const two = await sent([line('Soil improvement', 60)], { tips: { amounts: [usd(2), usd(5)] } });
    const charges = h.fakes.payments.sent.length;
    const outcomes = [await pay(plain, { tip: 0 }), await pay(two, { tip: 2 })];
    const fixed = ok<{ invoice: Inv; payment: Paid }>(await pay(two, { tip: 1 }), 'paying with the 5 USD tip');
    expect(JSON.stringify({ refused: outcomes.map(code), charged: h.fakes.payments.sent.slice(charges).map((c) => c.amountMicros / 10_000), tip: cents(fixed.payment.tip), paid: cents(fixed.invoice.amountPaid) }), outcomes.map(said).join(' | ')).toBe(
      JSON.stringify({ refused: ['invalid_input', 'invalid_input'], charged: [6500], tip: 500, paid: 6000 }),
    );
  });
});

describe('a payment schedule', () => {
  it('regression: given as shares of 33.33%, 33.33% and 33.34% of 100.01 comes to the total exactly, each part a whole cent', async () => {
    const invoice = ok<Inv>(
      await draft([line('Patio laying', 100.01)], { paymentSchedule: [{ dueOn: day(5), bps: 3333 }, { dueOn: day(35), bps: 3333 }, { dueOn: day(65), bps: 3334 }] }),
      'drafting',
    );
    const parts = (invoice.paymentSchedule ?? []).map((p) => p.amount.amountMicros);
    const seen = { parts: parts.map((p) => p / 10_000), sum: parts.reduce((a, b) => a + b, 0) / 10_000, whole: parts.every(wholeCents), total: cents(invoice.total) };
    expect(JSON.stringify({ sum: seen.sum, whole: seen.whole, total: seen.total, parts: parts.length }), JSON.stringify(seen)).toBe(JSON.stringify({ sum: 10001, whole: true, total: 10001, parts: 3 }));
  });

  it('regression: is refused when its amounts do not come to the total, its shares do not come to 100%, its dates do not ascend, or an amount is in another currency', async () => {
    const lines = [line('Fence panels', 300)];
    const outcomes = [
      await draft(lines, { paymentSchedule: [{ dueOn: day(5), amount: usd(100) }, { dueOn: day(35), amount: usd(199.99) }] }),
      await draft(lines, { paymentSchedule: [{ dueOn: day(5), bps: 5000 }, { dueOn: day(35), bps: 4999 }] }),
      await draft(lines, { paymentSchedule: [{ dueOn: day(35), amount: usd(100) }, { dueOn: day(5), amount: usd(200) }] }),
      await draft(lines, { paymentSchedule: [{ dueOn: day(5), amount: usd(100) }, { dueOn: day(35), amount: { amountMicros: 200_000_000, currency: 'EUR' } }] }),
    ];
    expect(outcomes.map(code), outcomes.map(said).join(' | ').slice(0, 900)).toEqual(['invalid_input', 'invalid_input', 'invalid_input', 'invalid_input']);
  });

  it('regression: is paid in date order: with no amount the next part is paid, an amount that ends on no part is refused, and two parts paid at once fill the first two', async () => {
    const invoice = await sent([line('Greenhouse build', 300)], { paymentSchedule: [{ dueOn: day(5), amount: usd(100) }, { dueOn: day(35), amount: usd(120) }, { dueOn: day(65), amount: usd(80) }] });
    const next = ok<{ invoice: Inv; payment: Paid }>(await pay(invoice), 'paying with no amount');
    const odd = await pay(invoice, { amount: usd(50) });
    const two = ok<{ invoice: Inv }>(await pay(invoice, { amount: usd(200) }), 'paying the two parts left');
    const states = (i: Inv) => (i.paymentSchedule ?? []).map((p) => `${cents(p.paid)}/${cents(p.amount)} ${p.status}`);
    expect(JSON.stringify({ first: cents(next.payment.amount), afterFirst: states(next.invoice), odd: code(odd), afterAll: states(two.invoice), status: two.invoice.status }), said(odd)).toBe(
      JSON.stringify({ first: 10000, afterFirst: ['10000/10000 paid', '0/12000 upcoming', '0/8000 upcoming'], odd: 'invalid_input', afterAll: ['10000/10000 paid', '12000/12000 paid', '8000/8000 paid'], status: 'paid' }),
    );
  });
});

describe('a late fee of 5 USD every 7 days, 12 USD at most', () => {
  it('regression: is charged once for the latest period when the clock runs 40 days past the due date in one move, then once per period, the last trimmed to the cap, and never again', async () => {
    const invoice = await sent([line('Tree surgery', 200)], { dueOn: day(3), lateFee: { kind: 'amount', amount: usd(5), graceDays: 0, every: { count: 7, unit: 'day' }, max: usd(12) } });
    const fees = async () => {
      const now = await read(invoice.id);
      return { fees: now.lines.filter((l) => l.kind === 'late-fee').map((l) => cents(l.total)), total: cents(now.total) };
    };
    await h.clock.advance(43 * DAY);
    const atOnce = await fees();
    await h.clock.advance(7 * DAY);
    const second = await fees();
    await h.clock.advance(7 * DAY);
    const third = await fees();
    await h.clock.advance(21 * DAY);
    const later = await fees();
    expect(JSON.stringify({ atOnce, second, third, later })).toBe(
      JSON.stringify({ atOnce: { fees: [500], total: 20500 }, second: { fees: [500, 500], total: 21000 }, third: { fees: [500, 500, 200], total: 21200 }, later: { fees: [500, 500, 200], total: 21200 } }),
    );
  });
});

describe('an invoice copied, reminded and sent with no channels', () => {
  it('regression: a copy over the CLI is a new draft with the next number, the same discount to the cent, and nothing paid; the original is untouched', async () => {
    const original = await sent([line('Orchard pruning', 150), line('Waste removal', 49.99)], { discount: { bps: 1000 } });
    ok(await pay(original), 'paying the original');
    const cli = h.as(OWNER, { subAccount: 'Acme' }).driver('cli');
    const copy = ok<Inv>(await cli.call('payments.invoices.duplicate', { id: original.id }), 'copying it over the CLI');
    const after = await read(original.id);
    expect(JSON.stringify({ other: copy.id !== original.id && copy.number !== original.number, status: copy.status, total: cents(copy.total), discount: cents(copy.discountTotal), paid: cents(copy.amountPaid), originalPaid: cents(after.amountPaid) })).toBe(
      JSON.stringify({ other: true, status: 'draft', total: cents(original.total), discount: cents(original.discountTotal), paid: 0, originalPaid: cents(original.total) }),
    );
  });

  it('regression: a send with no channels marks it sent with its link and sends nothing; a reminder then sends one email; a reminder of a draft or of a paid invoice is refused and sends none', async () => {
    const made = ok<Inv>(await draft([line('Gutter guard fitting', 95)]), 'drafting');
    const mark = h.fakes.email.sent.length;
    const quiet = ok<{ invoices: { invoice: Inv }[] }>(await owner().call('payments.invoices.send', { ids: [made.id] }), 'sending with no channels').invoices[0]?.invoice as Inv;
    const notAboutAnother = (m: { subject: string }) => !/INV-\d+/.test(m.subject) || m.subject.includes(made.number);
    const afterSend = emailsTo(h, who.email, mark).filter(notAboutAnother).length;
    const reminded = await owner().call('payments.invoices.remind', { id: made.id });
    const afterRemind = emailsTo(h, who.email, mark).filter(notAboutAnother).length;
    const stillDraft = ok<Inv>(await draft([line('Gutter brush', 12)]), 'drafting another');
    ok(await pay(quiet), 'paying it');
    const mark2 = h.fakes.email.sent.length;
    const refused = [await owner().call('payments.invoices.remind', { id: stillDraft.id }), await owner().call('payments.invoices.remind', { id: made.id })];
    const reminders = h.fakes.email.sent.slice(mark2).filter((m) => m.to.includes(who.email) && /remind/i.test(m.subject)).length;
    expect(JSON.stringify({ status: quiet.status, link: quiet.payUrl.length > 0, afterSend, reminded: code(reminded), afterRemind, refused: refused.map(code), reminders }), [reminded, ...refused].map(said).join(' | ')).toBe(
      JSON.stringify({ status: 'sent', link: true, afterSend: 0, reminded: 'ok', afterRemind: 1, refused: ['invalid_input', 'invalid_input'], reminders: 0 }),
    );
  });
});

describe("another Sub-account's invoice", () => {
  it('regression: is not found by duplicate, remind, send, update or the attachment tools from Acme, and is left as it was', async () => {
    const theirs = await person(h, 'Ludovic', 'Hartmann', 'Birch');
    const invoice = ok<Inv>(await owner('Birch').call('payments.invoices.create', { contactId: theirs.id, lines: [line('Sauna stove service', 140)], discount: { amount: usd(15) } }), "drafting Birch's invoice");
    const outcomes = [
      await owner().call('payments.invoices.duplicate', { id: invoice.id }),
      await owner().call('payments.invoices.remind', { id: invoice.id }),
      await owner().call('payments.invoices.send', { ids: [invoice.id] }),
      await owner().call('payments.invoices.update', { id: invoice.id, discount: { amount: usd(140) } }),
      await owner().call('payments.invoices.update', { id: invoice.id, name: 'Taken over' }),
      await owner().call('payments.invoices.attachments.remove', { id: invoice.id, fileId: invoice.id }),
    ];
    const { rows } = await h.pools.admin.query<{ state: string; total: string }>('SELECT state, total_micros::text AS total FROM payments.invoices WHERE id = $1', [invoice.id]);
    expect(JSON.stringify({ codes: outcomes.map(code), state: rows[0]?.state, total: Number(rows[0]?.total) / 10_000 }), outcomes.map(said).join(' | ').slice(0, 900)).toBe(
      JSON.stringify({ codes: ['not_found', 'not_found', 'not_found', 'not_found', 'not_found', 'not_found'], state: 'draft', total: 12500 }),
    );
  });
});

describe('the smallest part payment', () => {
  it('regression: is the share the invoice settings keep (20% of the total), or everything due: less is refused naming the amount and charges nothing, and the last 50.00 is taken though it is less', async () => {
    const set = await owner().call('payments.settings.update', { invoicing: { partialPayments: { allowed: true, minimumBps: 2000 } } });
    expect(code(set), said(set)).toBe('ok');
    try {
      const invoice = await sent([line('Driveway resurfacing', 1000)], { allowPartial: true });
      const charges = h.fakes.payments.sent.length;
      const less = [await pay(invoice, { amount: usd(0.5) }), await pay(invoice, { amount: usd(199.99) })];
      const least = ok<{ invoice: Inv }>(await pay(invoice, { amount: usd(200) }), 'paying exactly the least');
      ok(await pay(invoice, { amount: usd(750) }), 'paying 750 more');
      const last = ok<{ invoice: Inv }>(await pay(invoice, { amount: usd(50) }), 'paying the 50 left');
      expect(JSON.stringify({ less: less.map(code), named: less.every((o) => !o.ok && (o.error.fields ?? []).some((f) => f.path === 'amount')), charged: h.fakes.payments.sent.slice(charges).map((c) => c.amountMicros / 10_000), afterLeast: cents(least.invoice.amountDue), status: last.invoice.status }), less.map(said).join(' | ')).toBe(
        JSON.stringify({ less: ['invalid_input', 'invalid_input'], named: true, charged: [20000, 75000, 5000], afterLeast: 80000, status: 'paid' }),
      );
    } finally {
      await owner().call('payments.settings.update', { invoicing: { partialPayments: { allowed: false, minimumBps: null } } });
    }
  });
});

describe('a discount and tax', () => {
  it('regression: tax of 10% is worked out on what is left after the discount: 200.00 less 50.00 bears 15.00, and 99.99 less 33% bears tax on 66.99 to the cent', async () => {
    const rate = ok<{ id: string }>(await owner().call('payments.taxes.create', { label: 'Garden services tax', rateBps: 1000, region: { country: 'ZZ' } }), 'adding a 10% tax rate');
    const round = ok<Inv>(await draft([line('Summerhouse build', 200, { taxRateId: rate.id })], { discount: { amount: usd(50) } }), 'drafting');
    const odd = ok<Inv>(await draft([line('Summerhouse paint', 99.99, { taxRateId: rate.id })], { discount: { bps: 3300 } }), 'drafting');
    const seen = (i: Inv) => ({ discount: cents(i.discountTotal), tax: cents(i.tax), total: cents(i.total), lineTax: i.lines.map((l) => cents(l.tax)), rate: i.lines.map((l) => l.taxRateBps) });
    expect(JSON.stringify({ round: seen(round), odd: seen(odd) })).toBe(
      JSON.stringify({ round: { discount: 5000, tax: 1500, total: 16500, lineTax: [1500], rate: [1000] }, odd: { discount: 3300, tax: 670, total: 7369, lineTax: [670], rate: [1000] } }),
    );
  });
});
