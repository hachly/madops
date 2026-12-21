// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { newId } from '@mados/shared';
import { expect } from 'vitest';
import type { Harness, Outcome } from '../src/index.ts';
import { pooledTenants } from '../src/runtime-faults.ts';

const dataOf = (outcome: Outcome) => (outcome.ok ? (outcome.data as { id: string }) : null);
const notesWithBody = async (h: Harness, body: string) =>
  Number((await h.pools.admin.query<{ n: string }>('SELECT count(*) AS n FROM notes WHERE body = $1', [body])).rows[0]?.n ?? 0);

export async function oneEntryAndNoticePerWrite(h: Harness): Promise<void> {
  const sam = h.as('Sam', { subAccount: 'Acme' });
  const assistant = h.assistant('Sam', { subAccount: 'Acme' });
  const made: string[] = [];
  for (const driver of [...sam.drivers, assistant.driver('mcp')]) {
    const added = await driver.call('notes.add', { body: `from ${driver.surface}` });
    if (!added.ok) throw new Error(JSON.stringify(added));
    const id = (added.data as { id: string }).id;
    made.push(id);
    expect(await driver.call('notes.remove', { id })).toMatchObject({ ok: true });
    expect(await driver.call('notes.restore', { id })).toMatchObject({ ok: true });
  }
  const { rows } = await h.pools.admin.query<{
    principal_kind: string;
    principal_id: string;
    on_behalf_of: string | null;
    lines: string;
    notices: string;
    matched: string;
  }>(
    `SELECT a.principal_kind, a.principal_id, a.on_behalf_of,
       (SELECT count(*) FROM activity_log_lines l WHERE l.account_id = a.account_id AND l.entry_id = a.id) AS lines,
       (SELECT count(*) FROM outbox_events o WHERE o.activity_id = a.id AND o.kind = 'change') AS notices,
       (SELECT count(*) FROM activity_log_lines l JOIN outbox_events o
          ON o.activity_id = l.entry_id AND o.record_id = l.record_id AND o.record_version = l.version_after AND o.sub_account_id = l.sub_account_id
        WHERE l.account_id = a.account_id AND l.entry_id = a.id) AS matched
     FROM activity_log a JOIN activity_log_lines l0 ON l0.account_id = a.account_id AND l0.entry_id = a.id
     WHERE l0.record_id = ANY($1::uuid[]) ORDER BY a.at`,
    [made],
  );
  expect(rows, 'one entry per write').toHaveLength(9);
  const samId = h.world.user('Sam').id;
  for (const row of rows) {
    expect([row.lines, row.notices, row.matched], 'a line and a matching change notice per changed Record').toEqual(['1', '1', '1']);
    if (row.principal_kind === 'user') expect([row.principal_id, row.on_behalf_of]).toEqual([samId, null]);
    else expect([row.principal_kind, row.principal_id, row.on_behalf_of]).toEqual(['connected-assistant', assistant.grant.id, samId]);
  }
  const versions = await h.pools.admin.query<{ version: string }>('SELECT version::text FROM notes WHERE id = ANY($1::uuid[])', [made]);
  for (const row of versions.rows) expect(row.version).toBe('3');
}

export async function noTenantLeftOnPool(h: Harness): Promise<void> {
  const owner = h.as('Owner of Harbor', { subAccount: 'Acme' }).driver('rest');
  await Promise.all(Array.from({ length: 10 }, (_, i) => owner.call('notes.add', { body: `pooled ${i}` })));
  for (const { a, s, rowCount } of await pooledTenants(h)) {
    expect([a ?? '', s ?? ''], 'a pooled connection kept a tenant').toEqual(['', '']);
    expect(rowCount, 'a pooled connection sees rows').toBe(0);
  }
}

export async function sameIdActsOnce(h: Harness): Promise<void> {
  const owner = h.as('Owner of Harbor', { subAccount: 'Acme' });
  const operationId = `attack-${newId()}`;
  const body = `concurrent ${operationId}`;
  const outcomes = await Promise.all([
    ...Array.from({ length: 4 }, () => owner.driver('rest').call('notes.add', { body }, { operationId })),
    owner.driver('cli').call('notes.add', { body }, { operationId }),
  ]);
  expect(outcomes.map((o) => o.ok)).toEqual([true, true, true, true, true]);
  expect(new Set(outcomes.map((o) => dataOf(o)?.id)).size, 'the replies carry different results').toBe(1);
  expect(outcomes.filter((o) => o.ok && o.operation?.replayed === false).length).toBeLessThanOrEqual(1);
  expect(await notesWithBody(h, body), 'the same operation id acted more than once').toBe(1);
}

export async function idsKeptApart(h: Harness): Promise<void> {
  const operationId = `attack-${newId()}`;
  const body = `apart ${operationId}`;
  const callers = [
    h.as('Owner of Harbor', { subAccount: 'Acme' }).driver('rest'),
    h.as('Admin of Harbor', { subAccount: 'Acme' }).driver('rest'),
    h.as('Owner of Harbor', { subAccount: 'Birch' }).driver('rest'),
    h.assistant('Owner of Harbor', { subAccount: 'Acme' }).driver('mcp'),
    h.assistant('Owner of Harbor', { subAccount: 'Acme' }).driver('mcp'),
  ];
  const outcomes: Outcome[] = [];
  for (const caller of callers) outcomes.push(await caller.call('notes.add', { body }, { operationId }));
  for (const outcome of outcomes) expect(outcome, "another caller got an earlier caller's operation").toMatchObject({ ok: true, operation: { replayed: false } });
  expect(new Set(outcomes.map((o) => dataOf(o)?.id)).size).toBe(callers.length);
  expect(await notesWithBody(h, body)).toBe(callers.length);
}

export async function sameErrorsEverywhere(h: Harness): Promise<void> {
  const owner = h.as('Owner of Harbor', { subAccount: 'Acme' });
  const drivers = [owner.driver('rest'), owner.driver('cli'), h.assistant('Owner of Harbor', { subAccount: 'Acme' }).driver('mcp')];
  const everywhere = async (tool: string, input: unknown) => {
    const out: Record<string, unknown> = {};
    for (const driver of drivers) {
      const outcome = await driver.call(tool, input);
      out[driver.surface] = outcome.ok ? { ok: true, data: outcome.data } : { ok: false, status: outcome.status, error: outcome.error };
    }
    return out;
  };
  const same = (value: unknown) => ({ rest: value, cli: value, mcp: value });
  expect(await everywhere('notes.add', { body: '' }), 'the surfaces disagree on invalid input').toEqual(
    same({
      ok: false,
      status: 400,
      error: { code: 'invalid_input', message: 'The input for notes.add is not valid.', fields: [{ path: 'body', message: 'This is required.' }] },
    }),
  );
  expect(await everywhere('notes.get', { id: newId() }), 'the surfaces disagree on a missing object').toEqual(
    same({ ok: false, status: 404, error: { code: 'not_found', message: 'Not found.' } }),
  );
}
