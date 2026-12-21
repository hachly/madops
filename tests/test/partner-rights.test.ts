// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { expect, it } from 'vitest';
import { call, ok, OWNER, withHarness } from './attack-billing.ts';

it('a delegated agency User can manage links without billing access until the Owner withdraws the grant', async () => {
  await withHarness(async (h) => {
    const db = h.pools.migrator;
    const accountId = h.world.account('Harbor').id;
    const userId = h.world.user('Sam').id;
    const portal = (tool: string, input: object = {}) => call(h, 'Sam', null, tool, input);
    const grant = (permissions: string[]) => call(h, OWNER, null, 'partners.update', { action: 'grant', data: { userId, permissions } });
    const access = async () => ok(await portal('partners.access'), 'partnership visibility')['visible'];
    const link = (slug: string) => portal('partners.update', {
      action: 'campaign',
      data: { name: 'Demo', slug, kind: 'referral', channel: 'newsletter', destination: 'https://product.example/pricing' },
    });

    await db.query('UPDATE partners.settings SET data=data || $1::jsonb WHERE id', [{ siteUrl: 'https://product.example', linkHost: 'go.product.example' }]);
    await db.query(
      `INSERT INTO partners.partners (account_id, code, plan_id, terms, status)
       SELECT $1, 'demo', id, terms, 'active' FROM partners.plans WHERE name='Standard Affiliate'`,
      [accountId],
    );
    expect(await access()).toBe(false);
    expect((await portal('partners.dashboard')).ok).toBe(false);
    expect((await link('before')).ok).toBe(false);
    ok(await grant(['links']), 'grant links');
    expect(await access()).toBe(true);
    ok(await link('during'), 'create a referral link');
    expect(ok(await portal('partners.dashboard'), 'link access')).toMatchObject({
      permissions: ['links'], campaigns: [{ slug: 'during' }], referrals: [], ledger: [], agreements: [],
    });
    expect((await portal('billing.get')).ok).toBe(false);
    expect((await portal('partners.update', { action: 'grant', data: { userId, permissions: ['finance'] } })).ok).toBe(false);
    expect((await portal('partners.update', { action: 'payoutDetails', data: { details: 'Replace my details' } })).ok).toBe(false);
    ok(await grant([]), 'withdraw grant');
    expect(await access()).toBe(false);
    expect((await link('after')).ok).toBe(false);
    expect((await portal('partners.dashboard')).ok).toBe(false);
    expect((await db.query('SELECT slug FROM partners.campaigns WHERE partner_id=$1', [accountId])).rows).toEqual([{ slug: 'during' }]);
  });
}, 180_000);
