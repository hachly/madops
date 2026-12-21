// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { randomUUID } from 'node:crypto';
import { expect, it } from 'vitest';
import { AGENCY, CARD_4242, OWNER, STUDIO, call, ok, onPlan, passPeriod, withHarness } from './attack-billing.ts';
import { platformEvent } from './attack-payments.ts';

it('settles platform invoices once, including late attribution, both tiers, waivers and partial reversals', async () => {
  await withHarness(async h => {
    const buyer = h.world.account('Harbor').id;
    ok(await call(h, OWNER, null, 'billing.payment-methods.set', { token: CARD_4242 }), 'provider connection');
    const direct = h.world.account('Juniper').id;
    const recruiter = randomUUID();
    const invoice = randomUUID();
    const payment = `pay_${randomUUID()}`;
    const db = h.pools.migrator;

    await db.query("INSERT INTO public.accounts(id,name,kind) VALUES($1,'Recruiter','agency')", [recruiter]);
    await db.query(`INSERT INTO partners.partners(account_id,code,plan_id,terms,status)
      SELECT $1,'direct',id,terms || '{"directBps":3000}','active' FROM partners.plans WHERE name='Standard Affiliate'`, [direct]);
    await db.query(`INSERT INTO partners.partners(account_id,code,plan_id,terms,status)
      SELECT $1,'parent',id,terms || '{"secondBps":1000}','active' FROM partners.plans WHERE name='Standard Affiliate'`, [recruiter]);
    await db.query(`INSERT INTO partners.discounts(code,bps,currency,months,partner_id) VALUES ('INTRO20',2000,'USD',3,$1)`, [direct]);
    await db.query(`INSERT INTO partners.referrals(customer_id,partner_id,recruiter_id,terms,recruiter_terms,discount_code,risk,signed_up_at)
      SELECT $1,d.account_id,r.account_id,d.terms,r.terms,'INTRO20','Under review',billing.now() - interval '1 hour'
      FROM partners.partners d,partners.partners r WHERE d.account_id=$2 AND r.account_id=$3`, [buyer,direct,recruiter]);
    await db.query("UPDATE partners.discounts SET bps=100 WHERE code='INTRO20'");
    await db.query(`INSERT INTO billing.plans(id,name,price_micros,currency,trial_days,annual_months) VALUES ('test-partner','Test',100000000,'USD',0,10)`);
    const price = async (interval: string) =>
      (await db.query<{ price: number }>("SELECT billing.period_price($1,'test-partner',$2)::int AS price", [buyer,interval])).rows[0]?.price;
    expect(await price('month')).toBe(80_000_000);
    expect(await price('year')).toBe(950_000_000);
    await db.query("INSERT INTO partners.waivers(account_id,bps,reason) VALUES ($1,10000,'Test waiver')", [buyer]);
    expect(await price('year')).toBe(0);
    await db.query('DELETE FROM partners.waivers WHERE account_id=$1', [buyer]);

    await db.query(`INSERT INTO billing.invoices(account_id,id,number,kind,plan_id,period_start,period_end,issued_at,lines,currency,subtotal_micros,tax_micros,total_micros,billed_to)
      VALUES ($1,$2,'PARTNER-1','start','test-partner',billing.now(),billing.now()+interval '1 year',billing.now(),
              '[{"kind":"plan","amount":{"amountMicros":950000000}},{"kind":"extra","amount":{"amountMicros":60000000}},{"kind":"credit","amount":{"amountMicros":-10000000}}]',
              'USD',0,200000000,0,'{}')`, [buyer,invoice]);
    await db.query(`INSERT INTO billing.payments(payment_id,account_id,invoice_id,amount_micros,currency,confirmed_at)
      VALUES ($1,$2,$3,1200000000,'USD',billing.now())`, [payment,buyer,invoice]);
    await db.query("SELECT billing.invoice_paid($1,$2,$3,'{}',gen_random_uuid())", [buyer,invoice,payment]);
    const balances = async () => (await db.query<{ tier: number; earned: number; entries: number }>(`
      SELECT tier,sum(commission)::int AS earned,count(*)::int AS entries
        FROM partners.ledger WHERE customer_id=$1 GROUP BY tier ORDER BY tier`, [buyer])).rows;
    expect(await balances()).toEqual([]);
    // An existing sign-up warning and a billing match each need review.
    const review = async () => (await db.query<{ risk: string | null }>(
      'SELECT risk FROM partners.referrals WHERE customer_id=$1', [buyer])).rows[0]?.risk;
    const approve = () => db.query('UPDATE partners.referrals SET risk=NULL WHERE customer_id=$1', [buyer]);
    await db.query("UPDATE billing.accounts SET card_ref='cus_same:pm_customer' WHERE account_id=$1", [buyer]);
    await db.query("UPDATE billing.accounts SET card_ref='cus_same:pm_partner' WHERE account_id=$1", [direct]);
    await approve();
    expect(await review()).toBe('Matching payment provider identity');
    expect(await balances()).toEqual([]);
    await approve();
    expect(await review()).toBeNull();
    await db.query('SELECT partners.earn_invoice(i) FROM billing.invoices i WHERE account_id=$1 AND id=$2', [buyer,invoice]);
    expect(await balances()).toEqual([{ tier: 1, earned: 300_000_000, entries: 1 }, { tier: 2, earned: 100_000_000, entries: 1 }]);

    const data = { paymentId: payment, currency: 'USD', amountMicros: 600_000_000, refundId: randomUUID() };
    for (let i=0; i<2; i++) ok(await platformEvent(h, { type: 'refund.succeeded', data }), 'partial refund');
    expect(await balances()).toEqual([{ tier: 1, earned: 150_000_000, entries: 2 }, { tier: 2, earned: 50_000_000, entries: 2 }]);
    ok(await platformEvent(h, { type: 'dispute.lost', data: { paymentId: payment, currency: 'USD', amountMicros: 1_200_000_000, disputeId: randomUUID() } }), 'lost dispute');
    expect(await balances()).toEqual([{ tier: 1, earned: 0, entries: 3 }, { tier: 2, earned: 0, entries: 3 }]);
  });
}, 180_000);

it('follows real subscription and upgrade invoices and skips waived renewals and bought-out periods', async () => {
  await withHarness(async h => {
    const customer = h.world.account('Juniper').id;
    const partner = h.world.account('Harbor').id;
    const db = h.pools.migrator;
    await db.query("UPDATE billing.accounts SET trial_used=true WHERE account_id=$1", [customer]);
    await db.query(`INSERT INTO partners.partners(account_id,code,plan_id,terms,status)
      SELECT $1,'example',id,terms || '{"directBps":3000}','active' FROM partners.plans WHERE name='Standard Affiliate'`, [partner]);
    await db.query(`INSERT INTO partners.referrals(customer_id,partner_id,terms,signed_up_at)
      SELECT $1,account_id,terms,billing.now()-interval '1 hour' FROM partners.partners WHERE account_id=$2`, [customer,partner]);
    const sales = async () => (await db.query<{ kind: string; revenue: number; commission: number }>(`
      SELECT i.kind,l.revenue::int,l.commission::int FROM partners.ledger l
      JOIN billing.invoices i ON i.account_id=l.customer_id AND i.id::text=l.invoice_id
      WHERE l.customer_id=$1 ORDER BY i.kind`, [customer])).rows;
    await db.query(`UPDATE billing.accounts SET details=jsonb_set(details,'{email}',to_jsonb('Shared@example.com'::text))
      WHERE account_id IN ($1,$2)`, [partner,customer]);
    await onPlan(h, STUDIO, 'Juniper');
    const risk = async () => (await db.query<{ risk: string | null }>(
      'SELECT risk FROM partners.referrals WHERE customer_id=$1', [customer])).rows[0]?.risk;
    expect(await risk()).toBe('Matching billing email');
    expect(await sales()).toEqual([]);
    await db.query('UPDATE partners.referrals SET risk=NULL WHERE customer_id=$1', [customer]);
    await onPlan(h, AGENCY, 'Juniper');
    expect(await sales()).toEqual([
      { kind: 'proration', revenue: 80_000_000, commission: 24_000_000 },
      { kind: 'start', revenue: 19_000_000, commission: 5_700_000 },
    ]);
    await db.query("INSERT INTO partners.waivers(account_id,bps,reason) VALUES ($1,10000,'Test waiver')", [customer]);
    await passPeriod(h, 'Juniper');
    expect(await sales()).toHaveLength(2);
    await db.query('DELETE FROM partners.waivers WHERE account_id=$1', [customer]);
    await passPeriod(h, 'Juniper');
    expect(await sales()).toContainEqual({ kind: 'renewal', revenue: 99_000_000, commission: 29_700_000 });
    await db.query('UPDATE partners.referrals SET bought_out_at=billing.now() WHERE customer_id=$1', [customer]);
    await passPeriod(h, 'Juniper');
    expect(await sales()).toHaveLength(3);

    const payments = await db.query<{ payment_id: string }>(
      'SELECT payment_id FROM billing.payments WHERE account_id=$1 ORDER BY confirmed_at LIMIT 3', [customer]);
    expect(payments.rows).toHaveLength(3);
    for (const { payment_id: id } of payments.rows) {
      expect(await risk()).toBeNull();
      await db.query("SELECT partners.record_adjustment($1,$2,$3,'USD',1000000)", [customer,id,randomUUID()]);
    }
    expect(await risk()).toMatch(/refunded subscription payments/);
    expect(await sales()).toHaveLength(6);
  });
}, 180_000);
