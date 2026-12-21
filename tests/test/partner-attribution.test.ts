// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { expect, it } from 'vitest';
import { type Harness, NEUTRAL_HOST, restDriver } from '../src/index.ts';
import { openEmailedLink, signUpInput } from '../src/sign-up.ts';
import { ADMIN, call, ok, OWNER, passTo, withHarness } from './attack-billing.ts';

async function prepare(h: Harness) {
  const db = h.pools.migrator;
  const direct = h.world.account('Harbor').id;
  const recruiter = h.world.account('Kestrel').id;
  await db.query(`INSERT INTO partners.partners(account_id,code,plan_id,terms,status)
    SELECT $1,'kestrel',id,terms || '{"secondBps":1000,"canRecruit":true}','active' FROM partners.plans WHERE name='Standard Affiliate'`, [recruiter]);
  await db.query(`INSERT INTO partners.partners(account_id,code,plan_id,terms,status,recruiter_id)
    SELECT $1,'harbor',id,terms || '{"directBps":3000}','active',$2 FROM partners.plans WHERE name='Standard Affiliate'`, [direct, recruiter]);
  await db.query(`INSERT INTO partners.discounts(code,bps,currency,months,max_uses,partner_id)
    VALUES ('SAVE20',2000,'USD',3,2,$1)`, [direct]);
  const api = restDriver({ registry: h.registry, client: h.client, fetch: h.fetch, host: NEUTRAL_HOST, subAccountId: null, token: () => Promise.resolve(null) });
  const create = (email: string, extras: object = {}) => api.call('accounts.signup.create', {
    ...signUpInput({ accountName: 'Example Buyer', email, planId: 'agency', acceptedPriceMicros: 99_000_000 }),
    discountCode: 'save20', ...extras,
  });
  return { direct, recruiter, create, db };
}

it('credits a coupon-only sale on the discounted collection and logs each tier privately exactly once', async () => {
  await withHarness(async h => {
    const { direct, recruiter, create, db } = await prepare(h);
    const email = 'coupon-buyer@example.org';
    expect(ok(await create(email), 'discount-only signup')).toMatchObject({ status: 'confirm-email' });
    await openEmailedLink(h, email, 0);
    const result = await db.query<{ customer_id: string; trial_ends_at: string }>(`SELECT r.partner_id, r.recruiter_id, r.source, r.discount_code, r.risk,
      b.status, b.trial_ends_at, r.customer_id FROM partners.referrals r JOIN billing.accounts b ON b.account_id=r.customer_id`);
    expect(result.rows).toMatchObject([{ partner_id: direct, recruiter_id: recruiter, source: 'discount', risk: null,
      discount_code: 'SAVE20', status: 'trialing' }]);
    const referral = result.rows[0];
    if (!referral) throw new Error('Missing coupon redemption');
    const customer = referral.customer_id;
    await passTo(h, Date.parse(referral.trial_ends_at) + 1000);
    const ledger = await db.query<{ id: string; event_type: string; data: unknown; snapshot: unknown }>(`SELECT l.id,l.partner_id,l.tier,l.revenue::int,l.commission::int,
      e.event_type,e.data,s.after AS snapshot FROM partners.ledger l
      LEFT JOIN public.activity_log_lines s ON s.record_id=l.id AND s.account_id=l.partner_id AND s.record_kind='partner-commission'
      LEFT JOIN public.activity_log a ON a.id=s.entry_id AND a.account_id=s.account_id AND a.principal_kind='system'
      LEFT JOIN public.outbox_events e ON e.account_id=a.account_id AND e.activity_id=a.id AND e.kind='business'
      WHERE l.customer_id=$1 ORDER BY l.tier`, [customer]);
    expect(ledger.rows).toMatchObject([
      { partner_id: direct, tier: 1, revenue: 79_200_000, commission: 23_760_000 },
      { partner_id: recruiter, tier: 2, revenue: 79_200_000, commission: 7_920_000 },
    ]);
    for (const row of ledger.rows) {
      expect(row.event_type).toBe('partners.commission.earned');
      expect(row.data).toEqual({ commissionId: row.id });
      expect(row.snapshot).toEqual(row.data);
    }
    const dashboard = async (who: string) => ok(await call(h, who, null, 'partners.dashboard', {}), 'direct dashboard');
    expect((await dashboard(OWNER))['referrals']).toMatchObject([{ email, name: 'Example Buyer', customerId: customer }]);
    const secondTier = await dashboard('Owner of Kestrel');
    expect(secondTier['referrals']).toMatchObject([{ tier: 2, name: null, email: null }]);
    expect(JSON.stringify(secondTier)).not.toContain(customer);
    expect(JSON.stringify(secondTier)).not.toContain(email);
    const admin = (await h.tenant(ADMIN, null)).principal.id;
    const grant = async (permissions: string[]) => ok(await call(h, OWNER, null, 'partners.update',
      { action: 'grant', data: { userId: admin, permissions } }), 'grant');
    await grant(['finance']);
    expect(await dashboard(ADMIN)).toMatchObject({ referrals: [{ name: null, email: null }], discounts: [] });
    await grant(['analytics']);
    expect(await dashboard(ADMIN)).toMatchObject({ referrals: [{ email, name: 'Example Buyer' }], discounts: [], ledger: [] });
    await grant(['links']);
    expect(await dashboard(ADMIN)).toMatchObject({ referrals: [], discounts: [{ code: 'SAVE20' }], ledger: [] });

    const operator = h.staffOperator().driver('internal');
    for (const status of ['suspended', 'terminated']) {
      ok(await operator.call('partners.manage', { action: 'status', data: {
        accountId: direct, status, reason: 'Stop accepting new introductions',
      } }), 'change status');
      const current = await db.query<{ period_end: string }>('SELECT period_end FROM billing.accounts WHERE account_id=$1', [customer]);
      const end = current.rows[0]?.period_end;
      if (!end) throw new Error('No period to renew');
      await passTo(h, Date.parse(end) + 1000);
    }
    const renewals = await db.query(`SELECT commission::int FROM partners.ledger WHERE customer_id=$1 AND partner_id=$2
      ORDER BY occurred_at`, [customer, direct]);
    expect(renewals.rows).toEqual(Array.from({ length: 3 }, () => ({ commission: 23_760_000 })));
  });
}, 180_000);

it('prioritizes the assigned discount over a different link and refuses contradictory typed codes and inactive offers', async () => {
  await withHarness(async h => {
    const { direct, recruiter, create, db } = await prepare(h);
    const visit = await db.query<{ id: string }>(`WITH c AS (
      INSERT INTO partners.campaigns(partner_id,slug,name,destination,kind)
      VALUES ($1,'video','Video','https://example.org','referral') RETURNING id,partner_id
    ) INSERT INTO partners.visits(campaign_id,partner_id,kind) SELECT id,partner_id,'click' FROM c RETURNING id`, [recruiter]);
    const referralClick = visit.rows[0]?.id;
    if (!referralClick) throw new Error('Missing campaign click');
    const conflict = await create('conflict@example.org', { referralClick, referralCode: 'kestrel' });
    expect(conflict.ok).toBe(false);
    if (!conflict.ok) expect(conflict.error.message).toMatch(/different partners/i);
    expect((await db.query('SELECT * FROM partners.referrals')).rows).toHaveLength(0);
    ok(await create('discount-wins@example.org', { referralClick }), 'discount overrides a different link');
    ok(await create('matching@example.org', { referralClick, referralCode: 'HARBOR' }), 'matching codes');
    expect((await db.query(`SELECT partner_id,campaign_id,source FROM partners.referrals ORDER BY signed_up_at`)).rows).toEqual([
      { partner_id: direct, campaign_id: null, source: 'discount' },
      { partner_id: direct, campaign_id: null, source: 'code' },
    ]);
    expect((await create('spent@example.org')).ok).toBe(false);
    await db.query("UPDATE partners.discounts SET max_uses=NULL WHERE code='SAVE20'");
    await db.query("UPDATE partners.partners SET status='suspended' WHERE account_id=$1", [direct]);
    expect((await create('suspended@example.org', { referralClick })).ok).toBe(false);
    expect((await db.query('SELECT * FROM partners.referrals')).rows).toHaveLength(2);
  });
}, 180_000);
