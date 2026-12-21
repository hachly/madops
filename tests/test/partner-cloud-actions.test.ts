// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { randomUUID } from 'node:crypto';
import { expect, it } from 'vitest';
import { ADMIN, call, JUNIPER, ok, OWNER, withHarness } from './attack-billing.ts';

const read = 'accounts.partner-cloud.get';
const update = 'accounts.partner-cloud.update';

it('limits Cloud pairing to agency Owners and records each actual change exactly once without the pairing code', async () => {
  await withHarness(async h => {
    const db = h.pools.migrator;
    const accountId = h.world.account('Harbor').id;
    const owner = h.as(OWNER, { subAccount: null }).driver('rest');
    const disconnect = { action: 'disconnect' };
    const request = { action: 'request', origin: 'https://agency.example.org' };
    const history = async () => (await db.query<{ change_id: string; action: string; after: unknown; data: unknown }>(
      `SELECT p.id AS change_id, p.action, l.after, e.data FROM partners.history p
         LEFT JOIN public.activity_log_lines l ON l.account_id=p.actor_account AND l.record_id=p.id AND l.record_kind='partner-change'
         LEFT JOIN public.outbox_events e ON e.account_id=p.actor_account AND e.activity_id=l.entry_id AND e.event_type='accounts.partner-cloud.changed'
         WHERE p.actor_account=$1 AND p.action LIKE 'cloud.%' ORDER BY p.created_at`, [accountId])).rows;
    expect(ok(await owner.call(read, {}), 'unpaired')).toMatchObject({ enabled: false, request: null });
    ok(await owner.call(update, disconnect), 'already disconnected');
    expect(await history()).toEqual([]);

    await db.query('UPDATE partners.settings SET data=data || $1::jsonb', [{ mode: 'both', cloudUrl: 'https://cloud.example.org/agency/partners' }]);
    for (const who of [ADMIN, JUNIPER]) {
      expect((await call(h, who, null, read, {})).ok).toBe(false);
      expect((await call(h, who, null, update, request)).ok).toBe(false);
    }
    const operationId = randomUUID();
    const paired = ok<{ request: { id: string } }>(await owner.call(update, request, { operationId }), 'request pairing');
    expect(paired.request.id).toBeTruthy();
    const replay = await owner.call(update, request, { operationId });
    expect(ok(replay, 'replay request')).toEqual(paired);
    expect(replay.ok && replay.operation?.replayed).toBe(true);
    expect(await history()).toHaveLength(1);

    // Changing the configured Cloud hides an old request. Disconnect must still remove it.
    await db.query('UPDATE partners.settings SET data=data || $1::jsonb', [{ cloudUrl: 'https://replacement.example.org/agency/partners' }]);
    expect(ok(await owner.call(read, {}), 'old request hidden')).toMatchObject({ request: null });
    ok(await owner.call(update, disconnect), 'disconnect');
    ok(await owner.call(update, disconnect), 'repeat disconnect');
    expect((await db.query('SELECT id FROM partners.cloud_requests WHERE account_id=$1', [accountId])).rows).toEqual([]);
    const rows = await history();
    expect(rows.map(row => row.action)).toEqual(['cloud.request', 'cloud.disconnect']);
    for (const row of rows) {
      const expected = { action: row.action.slice('cloud.'.length), changeId: row.change_id };
      expect(row.after).toEqual(expected);
      expect(row.data).toEqual(expected);
    }
  });
}, 180_000);
