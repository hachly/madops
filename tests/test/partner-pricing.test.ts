// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { randomUUID } from 'node:crypto';
import { expect, it } from 'vitest';
import { platformEvent } from './attack-payments.ts';
import type { Harness } from '../src/index.ts';
import { AGENCY, CARD_4242, DAY, FREE, JUNIPER, OWNER, STUDIO, billing, call, chargesSince, ok, onPlan, passPeriod, withHarness } from './attack-billing.ts';

async function coupon(h: Harness, months: number, amount: number) {
  const db = h.pools.migrator;
  const partner = h.world.account('Harbor').id;
  const buyer = h.world.account('Juniper').id;
  await db.query(`INSERT INTO partners.partners(account_id,code,plan_id,terms,status)
    SELECT $1,'price-demo',id,terms || '{"directBps":3000}','active' FROM partners.plans WHERE name='Standard Affiliate'`, [partner]);
  await db.query(`INSERT INTO partners.discounts(code,amount,currency,months,partner_id)
    VALUES ('FIXED', $1,'USD',$2,$3)`, [amount, months, partner]);
  await db.query(`INSERT INTO partners.referrals(customer_id,partner_id,terms,discount_code,signed_up_at)
    SELECT $1,account_id,terms,'FIXED',billing.now() FROM partners.partners WHERE account_id=$2`, [buyer, partner]);
}

it('applies each eligible month of a fixed discount to a prepaid year', async () => {
  await withHarness(async h => {
    const buyer = h.world.account('Juniper').id;
    await coupon(h, 1, 10_000_000);
    await h.pools.migrator.query('UPDATE billing.accounts SET trial_used=true WHERE account_id=$1', [buyer]);
    const mark = h.fakes.payments.sent.length;
    ok(await call(h, JUNIPER, null, 'billing.subscription.start', {
      planId: STUDIO, interval: 'year', paymentMethodToken: CARD_4242,
    }), 'yearly plan');
    expect(chargesSince(h, mark, 'Juniper').map(c => c.amountMicros)).toEqual([180_000_000]);
    await passPeriod(h, 'Juniper');
    expect(chargesSince(h, mark, 'Juniper').map(c => c.amountMicros)).toEqual([180_000_000, 190_000_000]);
  });
}, 180_000);

it('never sends a waived renewal to the provider', async () => {
  await withHarness(async h => {
    const buyer = h.world.account('Juniper').id;
    await onPlan(h, STUDIO, 'Juniper');
    await h.pools.migrator.query("INSERT INTO partners.waivers(account_id,bps,reason) VALUES ($1,10000,'Free subscription')", [buyer]);
    const mark = h.fakes.payments.sent.length;
    await passPeriod(h, 'Juniper');
    expect(chargesSince(h, mark, 'Juniper').map(c => c.amountMicros)).toEqual([]);
  });
}, 180_000);

it('protects a discounted pending interval change and bills each overdue period from its own boundary', async () => {
  await withHarness(async h => {
    const buyer = h.world.account('Juniper').id;
    const db = h.pools.migrator;
    ok(await call(h, JUNIPER, null, 'billing.payment-methods.set', { token: CARD_4242 }), 'provider connection');
    await coupon(h, 3, 10_000_000);
    const mark = h.fakes.payments.sent.length;
    await onPlan(h, STUDIO, 'Juniper');
    expect(chargesSince(h, mark, 'Juniper').map(c => c.amountMicros)).toEqual([9_000_000]);
    ok(await call(h, JUNIPER, null, 'billing.plan.change', { planId: STUDIO, interval: 'year' }), 'annual next period');
    const estimate = ok<{ planPrice: { amountMicros: number } }>(
      await call(h, JUNIPER, null, 'billing.estimate.get', {}), 'annual estimate');
    expect(estimate.planPrice.amountMicros).toBe(170_000_000);

    // Reproduce the full-price renewal an older worker would insert before charging.
    await expect(db.query(`INSERT INTO billing.invoices(account_id,id,number,kind,plan_id,period_start,period_end,
      issued_at,lines,currency,subtotal_micros,tax_micros,total_micros,billed_to)
      SELECT account_id,gen_random_uuid(),'OLD-1','renewal',plan_id,period_end,period_end + interval '1 year',period_end,
        '[{"kind":"plan","amount":{"amountMicros":190000000}}]','USD',190000000,0,190000000,'{}'
      FROM billing.accounts WHERE account_id=$1`, [buyer])).rejects.toMatchObject({ code: '23514' });

    await h.clock.advance(130 * DAY);
    expect(chargesSince(h, mark, 'Juniper').map(c => c.amountMicros)).toEqual([9_000_000, 170_000_000]);
    const renewal = (await db.query<{ id: string; payment_id: string }>(
      "SELECT id,payment_id FROM billing.invoices WHERE account_id=$1 AND kind='renewal' AND total_micros=170000000", [buyer])).rows[0];
    if (!renewal) throw new Error('Annual renewal missing');
    const data = { paymentId: renewal.payment_id, amountMicros: 85_000_000, currency: 'USD', refundId: randomUUID() };
    ok(await platformEvent(h, { type: 'refund.succeeded', data }, 'Juniper'), 'partial refund');
    const balance = await db.query<{ commission: number }>(
      'SELECT sum(commission)::int AS commission FROM partners.ledger WHERE customer_id=$1 AND invoice_id=$2', [buyer, renewal.id]);
    expect(balance.rows[0]?.commission).toBe(25_500_000);

    ok(await call(h, JUNIPER, null, 'billing.plan.change', { planId: STUDIO, interval: 'month' }), 'monthly next period');
    await passPeriod(h, 'Juniper');
    expect(chargesSince(h, mark, 'Juniper').map(c => c.amountMicros)).toEqual([9_000_000, 170_000_000, 19_000_000]);
  });
}, 180_000);

it('keeps an expired first-month discount on a prepaid year when prorating a later upgrade', async () => {
  await withHarness(async h => {
    const buyer = h.world.account('Juniper').id;
    await coupon(h, 1, 10_000_000);
    await h.pools.migrator.query('UPDATE billing.accounts SET trial_used=true WHERE account_id=$1', [buyer]);
    ok(await call(h, JUNIPER, null, 'billing.subscription.start', {
      planId: STUDIO, interval: 'year', paymentMethodToken: CARD_4242,
    }), 'yearly plan');
    const prior = await billing(h, 'Juniper');
    await h.clock.advance(45 * DAY);
    const mark = h.fakes.payments.sent.length;
    await onPlan(h, AGENCY, 'Juniper');
    const start = Date.parse(prior.currentPeriodStart ?? '');
    const end = Date.parse(prior.currentPeriodEnd ?? '');
    // The prorated difference is $990 - $190, keeping the first month's $10 off.
    const expected = Math.round(80_000 * (end - h.clock.now()) / (end - start)) * 10_000;
    expect(chargesSince(h, mark, 'Juniper').map(c => c.amountMicros)).toEqual([expected]);
  });
}, 180_000);

it('caps a fixed coupon at the eligible share of the annual price and retains pending upgrade quotes', async () => {
  await withHarness(async h => {
    const buyer = h.world.account('Juniper').id;
    await coupon(h, 1, 100_000_000);
    const db = h.pools.migrator;
    await db.query('UPDATE billing.accounts SET trial_used=true WHERE account_id=$1', [buyer]);
    const mark = h.fakes.payments.sent.length;
    ok(await call(h, JUNIPER, null, 'billing.subscription.start', {
      planId: STUDIO, interval: 'year', paymentMethodToken: CARD_4242,
    }), 'yearly plan');
    expect(chargesSince(h, mark, 'Juniper').map(c => c.amountMicros)).toEqual([174_170_000]);
    await h.clock.advance(45 * DAY);
    await db.query(`INSERT INTO partners.waivers(account_id,bps,ends_at,reason)
      VALUES ($1,5000,billing.now()-interval '1 day','Recent waiver')`, [buyer]);
    await db.query(`INSERT INTO billing.proration_charge_attempts(account_id,invoice,provider,charge_key,card_ref,asked_at)
      SELECT account_id,jsonb_build_object('plan_id','agency','from_plan_id',plan_id,'issued_at',billing.now()-interval '2 days',
        'period_start',period_start),'fake','pending-change',card_ref,billing.now()-interval '2 days'
      FROM billing.accounts WHERE account_id=$1`, [buyer]);
    // issue_proration takes the target Plan's founding place before pricing the move.
    await db.query("SELECT billing.take_founding_place($1,'agency')", [buyer]);
    const price = await db.query<{ charged: number }>("SELECT billing.period_price($1,'agency','year')::int AS charged", [buyer]);
    expect(price.rows[0]?.charged).toBe(495_000_000);
  });
}, 180_000);

it('bills a trial at the suspended partner waiver, then restores full price after termination while Free stays free', async () => {
  await withHarness(async h => {
    const partner = h.world.account('Harbor').id;
    const db = h.pools.migrator;
    await db.query(`INSERT INTO partners.partners(account_id,code,plan_id,terms,status)
      SELECT $1,'suspended',id,terms,'suspended' FROM partners.plans WHERE name='Standard Affiliate'`, [partner]);
    await db.query(`INSERT INTO partners.waivers(account_id,bps,partner_only,reason)
      VALUES ($1,5000,true,'Half price'), ($2,10000,false,'Free')`, [partner, h.world.account('Juniper').id]);
    const mark = h.fakes.payments.sent.length;
    await onPlan(h, FREE, 'Juniper');
    ok(await call(h, OWNER, null, 'billing.subscription.start', { planId: AGENCY }), 'Agency trial');
    expect((await billing(h)).status).toBe('trialing');
    await passPeriod(h);
    expect(chargesSince(h, mark).map(c => c.amountMicros)).toEqual([49_500_000]);
    await db.query("UPDATE partners.partners SET status='terminated',terminated_at=billing.now() WHERE account_id=$1", [partner]);
    await passPeriod(h);
    expect(chargesSince(h, mark).map(c => c.amountMicros)).toEqual([49_500_000, 99_000_000]);
    expect(chargesSince(h, mark, 'Juniper')).toEqual([]);
  });
}, 180_000);
