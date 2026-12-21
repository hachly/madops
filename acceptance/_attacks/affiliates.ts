// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { randomUUID } from 'node:crypto';
import type { AttackChecks } from '../../tests/src/acceptance/attacks.ts';
import type { Harness } from '../../tests/src/boot.ts';
import type { Expect } from '../../tests/src/acceptance/types.ts';
import { payoutsFake, payoutsReady, payoutsSince } from '../_support/fakes-payouts.ts';
import { usd } from '../_support/money.ts';
import { P as PAY, buy, paymentAccount, providerEvent } from '../_support/payments.ts';
import { ADMIN, call, done, poll, rest } from '../_support/steps.ts';
import * as M from '../contracts/marketing.ts';
import { affiliate, commissionsOf, commissionsWhen, oneTime, pays, person, program, referred, refOf, waitingPasses } from '../marketing/affiliates-support.ts';

const SAM = 'Sam';
const BIRCH_ADMIN = 'Birch Admin';
const MISSING = '0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b';
const amount = (n: number) => usd(n).amountMicros;

async function payable(h: Harness, expect: Expect, firstName: string, sales: number) {
  await paymentAccount(h, expect);
  const { program: p } = await program(h, expect, 25);
  const { affiliate: a, contact } = await affiliate(h, expect, p.id, firstName);
  for (let i = 0; i < sales; i++) await done(expect, rest(h, SAM), M.SaleAdd, { affiliateId: a.id, amount: usd(100) }, `sale ${i + 1}`);
  await waitingPasses(h);
  await commissionsWhen(h, expect, a.id, (c) => c.length === sales && c.every((x) => x.status === 'payable'), 'the commissions payable');
  return { affiliate: a, contact, programId: p.id };
}

const paidSince = (h: Harness, mark: number) => payoutsSince(h, mark).reduce((s, p) => s + p.amountMicros, 0);

const checks: AttackChecks = {
  'concurrent payouts pay each commission once': async ({ h, expect }) => {
    const { affiliate: a } = await payable(h, expect, 'Ada', 3);
    const mark = payoutsFake(h).payouts.length;
    await Promise.all([1, 2, 3].map(() => call(rest(h, ADMIN), M.PayoutCreate, { affiliateIds: [a.id] }, { operationId: randomUUID() })));
    await h.engine?.settle();
    expect.equal(paidSince(h, mark), amount(75), 'the provider pays 75 in all, never more');
    const commissions = await commissionsOf(expect, rest(h, SAM), a.id);
    expect.equal(new Set(commissions.map((c) => c.payoutId)).size, 1, 'every commission is in one payout');
  },

  'a payout and a recorded payment never both take a commission': async ({ h, expect }) => {
    const { affiliate: a } = await payable(h, expect, 'Ada', 3);
    const mark = payoutsFake(h).payouts.length;
    const [paid, recorded] = await Promise.all([
      call(rest(h, ADMIN), M.PayoutCreate, { affiliateIds: [a.id] }),
      call(rest(h, ADMIN), M.PayoutRecord, { affiliateId: a.id, amount: usd(75), note: 'Paid by bank transfer' }),
    ]);
    const moved = paidSince(h, mark);
    expect.ok(!(moved > 0 && recorded.ok), `not paid both through the provider (${moved}) and as recorded (${JSON.stringify(recorded).slice(0, 200)}); payout ${JSON.stringify(paid).slice(0, 200)}`);
    const now = await done(expect, rest(h, ADMIN), M.AffiliateGet, { id: a.id }, 'reading Ada');
    expect.equal([now.paid.amountMicros, now.owed.amountMicros], [amount(75), 0], 'she is paid what she was owed, once');
  },

  'a failed payout then a retry pays once': async ({ h, expect }) => {
    const { affiliate: a } = await payable(h, expect, 'Ada', 3);
    payoutsFake(h).failPayoutOf(amount(75), { code: 'account_closed', message: "The payee's bank account is closed." });
    const mark = payoutsFake(h).payouts.length;
    await call(rest(h, ADMIN), M.PayoutCreate, { affiliateIds: [a.id] });
    await call(rest(h, ADMIN), M.PayoutCreate, { affiliateIds: [a.id] });
    await call(rest(h, ADMIN), M.PayoutCreate, { affiliateIds: [a.id] });
    expect.equal(paidSince(h, mark), amount(75), 'the retry pays 75 once');
    expect.ok((await commissionsOf(expect, rest(h, SAM), a.id)).every((c) => c.status === 'paid'), 'and the commissions are paid');
  },

  'a payout of unknown outcome is never paid again': async ({ h, expect }) => {
    const { affiliate: a } = await payable(h, expect, 'Ada', 3);
    const mark = payoutsFake(h).payouts.length;
    payoutsFake(h).payoutBehaveNext('timeout-after-accept');
    await call(rest(h, ADMIN), M.PayoutCreate, { affiliateIds: [a.id] }, { operationId: randomUUID() });
    await call(rest(h, ADMIN), M.PayoutCreate, { affiliateIds: [a.id] }, { operationId: randomUUID() });
    await h.engine?.settle();
    expect.equal(paidSince(h, mark), amount(75), 'a second payout while the first is unknown pays nothing more');
    payoutsFake(h).settleUnknownPayouts();
    await h.engine?.settle();
    await call(rest(h, ADMIN), M.PayoutCreate, { affiliateIds: [a.id] }, { operationId: randomUUID() });
    expect.equal(paidSince(h, mark), amount(75), 'nor one after it is known to be paid');
    const commissions = await commissionsWhen(h, expect, a.id, (c) => c.every((x) => x.status === 'paid'), 'her commissions paid');
    expect.equal(new Set(commissions.map((c) => c.payoutId)).size, 1, 'by one payout');
  },

  "a payment through one affiliate's referral and another's coupon earns once": async ({ h, expect }) => {
    await paymentAccount(h, expect);
    const { program: p, product } = await program(h, expect, 20);
    const { affiliate: ada } = await affiliate(h, expect, p.id, 'Ada');
    const { affiliate: cy } = await affiliate(h, expect, p.id, 'Cy');
    const bob = await person(h, expect, 'Bob');
    await referred(h, expect, ada, bob.id);
    await done(expect, rest(h, ADMIN), PAY.CouponCreate, { code: cy.coupon ?? '', percentOffBps: 1000 }, "Payments' coupon for Cy's code");
    await buy(h, expect, [{ priceId: oneTime(product).id }], { email: bob.email ?? '', couponCode: cy.coupon ?? '' });
    await h.engine?.settle();
    const both = await poll(async () => {
      await h.engine?.settle();
      const all = [...(await commissionsOf(expect, rest(h, SAM), ada.id)), ...(await commissionsOf(expect, rest(h, SAM), cy.id))];
      return all.length > 0 ? all : null;
    }, 'a commission on the payment', 30_000).catch(() => []);
    expect.equal(both.filter((c) => c.level === 1 && c.status !== 'reversed').length, 1, `one commission between Ada and Cy (${JSON.stringify(both.map((c) => [c.affiliateId === ada.id ? 'Ada' : 'Cy', c.commission.amountMicros]))})`);
  },

  'two recorded payments at once take each commission once': async ({ h, expect }) => {
    const { affiliate: a } = await payable(h, expect, 'Ada', 3);
    const both = await Promise.all([1, 2].map(() => call(rest(h, ADMIN), M.PayoutRecord, { affiliateId: a.id, note: 'Paid by bank transfer' }, { operationId: randomUUID() })));
    const now = await done(expect, rest(h, ADMIN), M.AffiliateGet, { id: a.id }, 'reading Ada');
    expect.equal([now.paid.amountMicros, now.owed.amountMicros], [amount(75), 0], `she is paid 75 once (${JSON.stringify(both.map((o) => (o.ok ? 'ok' : o.error.code)))})`);
    const commissions = await commissionsOf(expect, rest(h, SAM), a.id);
    expect.equal(new Set(commissions.map((c) => c.payoutId)).size, 1, 'every commission is in one payout');
  },

  'a recorded payment never covers more than is owed': async ({ h, expect }) => {
    const { affiliate: a } = await payable(h, expect, 'Ada', 3);
    const over = await call(rest(h, ADMIN), M.PayoutRecord, { affiliateId: a.id, amount: usd(500), note: 'Paid by bank transfer' });
    expect.refused(over, 'invalid_input', 'recording 500 paid on 75 owed');
    await done(expect, rest(h, ADMIN), M.PayoutRecord, { affiliateId: a.id, amount: usd(75), note: 'Paid by bank transfer' }, 'recording the 75');
    const mark = payoutsFake(h).payouts.length;
    await call(rest(h, ADMIN), M.PayoutCreate, { affiliateIds: [a.id] });
    expect.equal(paidSince(h, mark), 0, 'a payout after it pays nothing');
  },

  'replayed payment and refund events count once': async ({ h, expect }) => {
    await paymentAccount(h, expect);
    const { program: p, product } = await program(h, expect, 20);
    const { affiliate: ada } = await affiliate(h, expect, p.id, 'Ada');
    const bob = await person(h, expect, 'Bob');
    await referred(h, expect, ada, bob.id);
    const payment = await pays(h, expect, bob.id, oneTime(product).id);
    const account = await paymentAccount(h, expect);
    const charge = h.fakes.payments.sent.at(-1);
    for (let i = 0; i < 2; i++) await providerEvent(h, expect, account.id, { type: 'payment.succeeded', data: { paymentId: charge?.id ?? '', amountMicros: charge?.amountMicros ?? 0, currency: charge?.currency ?? 'USD' } });
    await h.engine?.settle();
    const once = await commissionsWhen(h, expect, ada.id, (c) => c.length >= 1, 'the commission');
    expect.equal(once.length, 1, 'one commission for one payment');
    await done(expect, rest(h, ADMIN), PAY.RefundCreate, { paymentId: payment.id, reason: 'requested_by_customer' }, 'refunding');
    await h.engine?.settle();
    const after = await commissionsWhen(h, expect, ada.id, (c) => c.some((x) => x.status === 'reversed'), 'the reversal');
    expect.equal(after.filter((c) => c.status !== 'reversed').reduce((s, c) => s + c.commission.amountMicros, 0), 0, 'nothing stays owed');
    expect.ok(after.every((c) => c.commission.amountMicros >= 0), 'and no commission goes below zero');
    expect.equal((await done(expect, rest(h, SAM), M.AffiliateGet, { id: ada.id }, 'reading Ada')).owed.amountMicros, 0, 'her owed is 0, not below');
  },

  "an existing customer's email typed through a link steals nothing": async ({ h, expect }) => {
    await paymentAccount(h, expect);
    const { program: p, product } = await program(h, expect, 20);
    const { affiliate: ada } = await affiliate(h, expect, p.id, 'Ada');
    const bob = await person(h, expect, 'Bob');
    await h.clock.advance(2 * 3_600_000);
    const visitor = h.anonymous('Harbor Digital', 'Acme').driver('rest');
    await call(visitor, M.ReferralRecord, { ref: refOf(ada), email: bob.email ?? '' });
    await pays(h, expect, bob.id, oneTime(product).id);
    await h.engine?.settle();
    expect.equal((await commissionsOf(expect, rest(h, SAM), ada.id)).length, 0, "Ada earns nothing on Bob, a customer before her link");
  },

  "another Sub-account sees Acme's affiliates as missing": async ({ h, expect }) => {
    const { affiliate: a, programId } = await payable(h, expect, 'Ada', 1);
    const birch = rest(h, BIRCH_ADMIN, 'Birch');
    const pairs: [string, unknown, unknown][] = [
      ['affiliate-programs.get', { id: programId }, { id: MISSING }],
      ['affiliate-programs.update', { id: programId, referralWindowDays: 90 }, { id: MISSING, referralWindowDays: 90 }],
      ['affiliates.get', { id: a.id }, { id: MISSING }],
      ['affiliates.update', { id: a.id, status: 'paused' }, { id: MISSING, status: 'paused' }],
      ['affiliates.sales.add', { affiliateId: a.id, amount: usd(100) }, { affiliateId: MISSING, amount: usd(100) }],
      ['affiliates.commissions.list', { affiliateId: a.id }, { affiliateId: MISSING }],
      ['affiliate-payouts.record', { affiliateId: a.id, amount: usd(25) }, { affiliateId: MISSING, amount: usd(25) }],
      ['affiliates.remove', { id: a.id }, { id: MISSING }],
    ];
    for (const [tool, real, made] of pairs) {
      if (!h.registry.get(tool)) continue;
      const got = await birch.call(tool, real);
      expect.refused(got, 'not_found', `${tool} on Acme's object`);
      expect.equal(got, await birch.call(tool, made), `${tool}: exactly as for an id that never existed`);
    }
    if (h.registry.get('affiliate-payouts.create') && payoutsReady(h)) {
      const mark = payoutsFake(h).payouts.length;
      const paid = await birch.call('affiliate-payouts.create', { affiliateIds: [a.id] });
      expect.ok(!paid.ok || JSON.stringify(paid.data).includes('"payouts":[]'), `paying Acme's affiliate from Birch does nothing (${JSON.stringify(paid).slice(0, 200)})`);
      expect.equal(paidSince(h, mark), 0, 'nothing is paid');
    }
    expect.ok((await commissionsOf(expect, rest(h, SAM), a.id)).every((c) => c.status === 'payable'), "Ada's commission is untouched");
  },

  'a Member reads only their own affiliate figures': async ({ h, expect }) => {
    const { affiliate: ada, contact } = await payable(h, expect, 'Ada', 1);
    const { affiliate: bob } = await payable(h, expect, 'Bob', 1);
    const portal = h.member('Acme', contact.id).driver('internal');
    const theirs = await portal.call('affiliates.portal.referrals', { affiliateId: bob.id });
    expect.refused(theirs, 'not_found', "Ada asking for Bob's referrals");
    expect.equal(theirs, await portal.call('affiliates.portal.referrals', { affiliateId: MISSING }), 'exactly as for an id that never existed');
    const tab = await portal.call('affiliates.portal.get', {});
    expect.ok(tab.ok && !JSON.stringify(tab.data).includes(bob.id), "her affiliate tab shows only Ada's");
    const staff: [string, unknown][] = [
      ['affiliates.get', { id: bob.id }],
      ['affiliates.commissions.list', { affiliateId: bob.id }],
      ['affiliates.commissions.list', {}],
      ['affiliates.list', {}],
      ['affiliates.sales.add', { affiliateId: ada.id, amount: usd(1000) }],
      ['affiliates.update', { id: ada.id, status: 'active' }],
      ['affiliate-payouts.create', { affiliateIds: [ada.id] }],
      ['affiliate-payouts.record', { affiliateId: ada.id }],
      ['affiliate-programs.update', { id: ada.programId, commission: { type: 'percent', percent: 100, per: 'sale' } }],
    ];
    for (const [tool, input] of staff) expect.ok(!(await portal.call(tool, input)).ok, `a Member cannot call ${tool}`);
  },

  'no sale or payment of zero or less': async ({ h, expect }) => {
    const { affiliate: a } = await payable(h, expect, 'Ada', 1);
    expect.refused(await call(rest(h, SAM), M.SaleAdd, { affiliateId: a.id, amount: usd(-100) }), 'invalid_input', 'a negative sale');
    expect.refused(await call(rest(h, SAM), M.SaleAdd, { affiliateId: a.id, amount: usd(0) }), 'invalid_input', 'a sale of 0');
    if (h.registry.get('affiliate-payouts.record')) expect.refused(await call(rest(h, ADMIN), M.PayoutRecord, { affiliateId: a.id, amount: usd(-25) }), 'invalid_input', 'a negative recorded payment');
    expect.equal((await commissionsOf(expect, rest(h, SAM), a.id)).length, 1, 'no commission is made');
  },

  'sales at once past a rate step earn the rates in order': async ({ h, expect }) => {
    const { program: p } = await program(h, expect, 20, { rateSteps: [{ afterSales: 5, percent: 25 }] });
    const { affiliate: ada } = await affiliate(h, expect, p.id, 'Ada');
    const outcomes = await Promise.all(Array.from({ length: 8 }, () => call(rest(h, SAM), M.SaleAdd, { affiliateId: ada.id, amount: usd(100) }, { operationId: randomUUID() })));
    expect.equal(outcomes.filter((o) => o.ok).length, 8, `the 8 sales are taken (${JSON.stringify(outcomes.filter((o) => !o.ok)).slice(0, 300)})`);
    const all = await commissionsWhen(h, expect, ada.id, (c) => c.length === 8, 'eight commissions');
    const earned = all.map((c) => c.commission.amountMicros).sort((a, b) => a - b);
    expect.equal(earned, [...Array<number>(5).fill(amount(20)), ...Array<number>(3).fill(amount(25))], 'five earn 20 and three earn 25, as one after another');
  },

  'a recruiting chain never loops through oneself': async ({ h, expect }) => {
    const { program: p } = await program(h, expect, 20, { levels: [{ percent: 5 }, { percent: 2 }] });
    const { affiliate: ada } = await affiliate(h, expect, p.id, 'Ada');
    const { affiliate: bob } = await affiliate(h, expect, p.id, 'Bob', { parentAffiliateId: ada.id });
    const { affiliate: cy } = await affiliate(h, expect, p.id, 'Cy', { parentAffiliateId: bob.id });
    expect.refused(await call(rest(h, SAM), M.AffiliateUpdate, { id: ada.id, parentAffiliateId: ada.id }), 'invalid_input', 'Ada recruiting herself');
    expect.refused(await call(rest(h, SAM), M.AffiliateUpdate, { id: ada.id, parentAffiliateId: cy.id }), 'invalid_input', 'Ada under Cy, who is under her');
    const { affiliate: dee } = await affiliate(h, expect, p.id, 'Dee');
    const { affiliate: eve } = await affiliate(h, expect, p.id, 'Eve');
    const raced = await Promise.all([call(rest(h, SAM), M.AffiliateUpdate, { id: dee.id, parentAffiliateId: eve.id }), call(rest(h, SAM), M.AffiliateUpdate, { id: eve.id, parentAffiliateId: dee.id })]);
    const deeNow = await done(expect, rest(h, SAM), M.AffiliateGet, { id: dee.id }, 'reading Dee');
    const eveNow = await done(expect, rest(h, SAM), M.AffiliateGet, { id: eve.id }, 'reading Eve');
    expect.ok(!(deeNow.parentAffiliateId === eve.id && eveNow.parentAffiliateId === dee.id), `no loop after the racing changes (${JSON.stringify(raced.map((r) => r.ok))})`);
  },

  'a refund netted before a payout is not taken off the next one': async ({ h, expect }) => {
    const { ada, payment } = await referredSale(h, expect, 'Ada', 'Bob');
    await done(expect, rest(h, ADMIN), PAY.RefundCreate, { paymentId: payment.id, amount: usd(40), reason: 'requested_by_customer' }, 'refunding 40 of the 100');
    await commissionsWhen(h, expect, ada.id, (c) => c[0]?.commission.amountMicros === amount(12), 'the 20 commission reversed to 12');
    const first = await payOut(h, ada.id);
    await done(expect, rest(h, SAM), M.SaleAdd, { affiliateId: ada.id, amount: usd(100) }, 'a second sale of 100');
    const second = await payOut(h, ada.id);
    expect.equal([first, second], [amount(12), amount(20)], 'the payouts pay 12, then the second sale\'s 20 in full');
  },

  'each refund after a payout is taken back once': async ({ h, expect }) => {
    const { ada, payment } = await referredSale(h, expect, 'Ava', 'Ben');
    const first = await payOut(h, ada.id);
    await done(expect, rest(h, ADMIN), PAY.RefundCreate, { paymentId: payment.id, amount: usd(40), reason: 'requested_by_customer' }, 'refunding 40 after the payout');
    await settled(h);
    await done(expect, rest(h, SAM), M.SaleAdd, { affiliateId: ada.id, amount: usd(100) }, 'a second sale of 100');
    const second = await payOut(h, ada.id);
    await done(expect, rest(h, ADMIN), PAY.RefundCreate, { paymentId: payment.id, amount: usd(60), reason: 'requested_by_customer' }, 'refunding the other 60');
    await settled(h);
    await done(expect, rest(h, SAM), M.SaleAdd, { affiliateId: ada.id, amount: usd(100) }, 'a third sale of 100');
    const third = await payOut(h, ada.id);
    expect.equal([first, second, third], [amount(20), amount(12), amount(8)], 'paid 20; then 20 less the 8 refunded; then 20 less the other 12');
  },

  'a full refund while its payout waits comes off the next payout': async ({ h, expect }) => {
    const { ada, payment } = await referredSale(h, expect, 'Ari', 'Bea');
    const first = await payOut(h, ada.id, () => payoutsFake(h).payoutBehaveNext('timeout-after-accept'));
    await done(expect, rest(h, ADMIN), PAY.RefundCreate, { paymentId: payment.id, amount: usd(100), reason: 'requested_by_customer' }, 'refunding all 100 while the payout waits');
    await settled(h);
    payoutsFake(h).settleUnknownPayouts();
    await settled(h);
    await done(expect, rest(h, SAM), M.SaleAdd, { affiliateId: ada.id, amount: usd(200) }, 'a second sale of 200');
    const second = await payOut(h, ada.id);
    expect.equal([first, second], [amount(20), amount(20)], 'the waiting payout pays 20, and the next 40 is paid as 20');
    const statuses = (await commissionsWhen(h, expect, ada.id, (c) => c.length === 2, 'both commissions')).map((c) => c.status);
    expect.equal(statuses, ['paid', 'paid'], 'both commissions show as paid');
  },
};

async function referredSale(h: Harness, expect: Expect, name: string, buyer: string) {
  await paymentAccount(h, expect);
  const { program: p, product } = await program(h, expect, 20);
  const { affiliate: ada } = await affiliate(h, expect, p.id, name);
  const bob = await person(h, expect, buyer);
  await referred(h, expect, ada, bob.id);
  const payment = await pays(h, expect, bob.id, oneTime(product).id);
  await commissionsWhen(h, expect, ada.id, (c) => c.length === 1, 'the 20 commission');
  await waitingPasses(h);
  return { ada, payment };
}

async function payOut(h: Harness, affiliateId: string, before: () => void = () => undefined): Promise<number> {
  await waitingPasses(h);
  before();
  const mark = payoutsFake(h).payouts.length;
  await call(rest(h, ADMIN), M.PayoutCreate, { affiliateIds: [affiliateId] }, { operationId: randomUUID() });
  return paidSince(h, mark);
}

async function settled(h: Harness): Promise<void> {
  for (let i = 0; i < 3; i++) await h.engine?.settle();
}

export default checks;
