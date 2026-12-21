// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { randomUUID } from 'node:crypto';
import { expect, it } from 'vitest';
import { ok, withHarness } from './attack-billing.ts';

type Statement = { ledger: { eventKey: string; held: boolean; rejected: boolean; payoutId: string | null }[] };

it('pays only eligible entries, protects resolved reviews and keeps reversals of paid sales collectible', async () => {
  await withHarness(async h => {
    const db = h.pools.migrator;
    const operator = h.staffOperator().driver('internal');
    const manage = (action: string, data: object) => operator.call('partners.manage', { action, data });
    const admin = async () => ok<Statement>(await operator.call('partners.admin', {}), 'read statement');
    const partnerId = h.world.account('Harbor').id;
    await db.query(`INSERT INTO partners.partners(account_id,code,plan_id,terms,status)
      SELECT $1,'harbor',id,terms,'active' FROM partners.plans WHERE name='Standard Affiliate'`, [partnerId]);
    const addBuyer = async (name: string) => {
      const customerId = randomUUID();
      await db.query("INSERT INTO public.accounts (id,kind,name) VALUES ($1,'agency',$2)", [customerId, name]);
      ok(await manage('attribute', { partnerId, customerId, reason: 'Verified introduction' }), 'attribute');
      return customerId;
    };
    const addEntry = (id: string, invoice: string, amount: number) => db.query(`
      INSERT INTO partners.ledger(partner_id,customer_id,invoice_id,event_key,tier,currency,revenue,commission,occurred_at)
      VALUES ($1,$2,$3,$4,1,'USD',$5,$6,date_trunc('month',now())-interval '2 days')`,
    [partnerId, id, invoice, (amount < 0 ? 'adjustment:' : 'sale:') + invoice, amount * 2500000, amount * 1000000]);
    const flag = (id: string) => db.query("UPDATE partners.referrals SET risk='Review' WHERE customer_id=$1", [id]);
    const review = (customerId: string, approve: boolean) => manage('risk', { customerId, approve, reason: 'Identity reviewed' });
    const pay = (dollars: number, reference: string) => manage('pay', {
      partnerId, currency: 'USD', amount: dollars * 1000000, reference,
      through: new Date(Date.now() - 86400000).toISOString().slice(0, 10),
    });
    const good = await addBuyer('Good');
    const denied = await addBuyer('Disqualified');
    const pending = await addBuyer('Pending');
    await addEntry(denied, 'old', 10);
    ok(await pay(10, 'before-review'), 'initial payout');
    await addEntry(denied, 'old', -3);
    await addEntry(denied, 'rejected', 8);
    await addEntry(denied, 'rejected', -4);
    await addEntry(pending, 'pending', 5);
    await addEntry(good, 'good', 20);
    await flag(denied);
    await flag(pending);
    ok(await review(denied, false), 'reject');
    expect((await pay(26, 'includes-disallowed')).ok).toBe(false);
    expect((await pay(20, 'omits-refund')).ok).toBe(false);
    ok(await pay(17, 'eligible-only'), 'unrelated earnings and prior refund');
    expect((await pay(17, 'eligible-only')).ok).toBe(false);
    const entries = (await admin()).ledger;
    const row = (key: string) => entries.find(l => l.eventKey === key);
    expect(row('sale:old')?.payoutId).toBeTruthy();
    expect(row('sale:good')?.payoutId).toBeTruthy();
    expect(row('sale:old')?.payoutId).not.toBe(row('sale:good')?.payoutId);
    expect(row('adjustment:old')).toMatchObject({ held: false, rejected: false, payoutId: row('sale:good')?.payoutId });
    for (const key of ['sale:rejected', 'adjustment:rejected']) {
      expect(row(key)).toMatchObject({ held: false, rejected: true, payoutId: null });
    }
    expect(row('sale:pending')).toMatchObject({ held: true, rejected: false, payoutId: null });
    expect((await review(denied, true)).ok).toBe(false);
    const audit = await db.query(`SELECT count(*)::int AS n FROM public.outbox_events e
      JOIN public.activity_log a ON e.activity_id=a.id AND e.account_id=a.account_id
      WHERE a.account_id=$1 AND a.action='partners.commission.adjusted' AND e.event_type=a.action`, [partnerId]);
    expect(audit.rows).toEqual([{ n: 2 }]);
    await db.query('SELECT partners.digests()');
    const report = await db.query<{ message: string }>("SELECT message FROM partners.notifications WHERE partner_id=$1 AND kind='statement'", [partnerId]);
    expect(report.rows[0]?.message).toContain('net 27.');
    ok(await review(pending, true), 'release pending');
    ok(await pay(5, 'released'), 'pay released earnings');
    expect((await pay(4, 'disqualified')).ok).toBe(false);
    expect((await db.query('SELECT count(*)::int AS n FROM partners.payouts WHERE partner_id=$1', [partnerId])).rows).toEqual([{ n: 3 }]);
  });
}, 180_000);

it('sends at most one cancellation email for a repeated cancellation and resumption in a day', async () => {
  await withHarness(async h => {
    const db = h.pools.migrator;
    const partner = h.world.account('Harbor').id;
    const buyer = h.world.account('Juniper').id;
    await db.query(`INSERT INTO partners.partners(account_id,code,plan_id,terms,status,preferences)
      SELECT $1,'harbor',id,terms,'active','{"email":true,"digest":"off","events":["cancel"]}'::jsonb
      FROM partners.plans WHERE name='Standard Affiliate'`, [partner]);
    await db.query(`INSERT INTO partners.referrals(customer_id,partner_id,terms)
      SELECT $1,account_id,terms FROM partners.partners WHERE account_id=$2`, [buyer, partner]);
    const cancel = () => db.query("UPDATE billing.accounts SET cancel_at=billing.now()+interval '2 days' WHERE account_id=$1", [buyer]);
    const resume = () => db.query('UPDATE billing.accounts SET cancel_at=NULL WHERE account_id=$1', [buyer]);
    const alerts = () => db.query(`SELECT n.id FROM partners.notifications n JOIN billing.mail m
      ON n.partner_id=m.account_id AND n.id=m.id WHERE n.partner_id=$1 AND n.kind='cancel'`, [partner]);
    await cancel();
    await resume();
    await cancel();
    expect((await alerts()).rows).toHaveLength(1);
    await resume();
    await db.query("UPDATE partners.referrals SET last_cancel_alert_at=billing.now()-interval '25 hours' WHERE customer_id=$1", [buyer]);
    await cancel();
    expect((await alerts()).rows).toHaveLength(2);
  });
}, 180_000);
