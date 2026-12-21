// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { expect, it } from 'vitest';
import { bootRecords, code, field, job, ok, records, rest } from './attack-records.ts';

it('fails scheduled owner and team changes when a selected User can no longer work in the Sub-account', async () => {
  const h = await bootRecords();
  try {
    const caller = rest(h);
    const ids = await records(h, 3);
    const team = await field(h, { name: 'Review team', type: 'users' });
    const sam = h.world.user('Sam').id;
    const kim = h.world.user('Kim').id;
    const schedule = (key: string, value: unknown) =>
      caller.call('records.bulk.start', {
        kind: 'contact',
        selection: { ids },
        action: { type: 'update', field: key, value },
        startAt: new Date(h.clock.now() + 60_000).toISOString(),
      });
    expect(code(await schedule(team.key, [ids[0]]))).toBe('invalid_input');
    const owner = ok<{ id: string }>(await schedule('ownerId', sam), 'schedule the owner change');
    const members = ok<{ id: string }>(await schedule(team.key, [kim, sam]), 'schedule the team change');
    const sub = h.world.subAccount('Acme');
    await h.pools.admin.query('UPDATE users SET deactivated_at = now(), permission_version = permission_version + 1 WHERE account_id = $1 AND id = $2', [sub.accountId, sam]);
    await h.clock.advance(61_000);
    for (const id of [owner.id, members.id]) {
      expect(await job(caller, id)).toMatchObject({ status: 'finished', done: 0, failed: ids.length, notStarted: 0 });
    }
    const changed = await h.pools.admin.query(
      'SELECT record_id FROM record_state WHERE sub_account_id = $1 AND account_id = $2 AND record_id = ANY ($3::uuid[]) AND (owner_id = $4 OR fields ? $5)',
      [sub.id, sub.accountId, ids, sam, team.id],
    );
    expect(changed.rows).toEqual([]);
    const valid = ok<{ id: string }>(await schedule(team.key, [kim, kim]), 'schedule the valid assignment');
    await h.clock.advance(61_000);
    expect(await job(caller, valid.id)).toMatchObject({ status: 'finished', done: ids.length, failed: 0 });
  } finally {
    await h.close();
  }
});
