// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { appendAction } from '@mados/outbox';
import { newId } from '@mados/shared';
import type { ToolContext } from '@mados/tools';
import { afterAll, afterEach, beforeAll, describe, expect, it } from 'vitest';
import type { Harness } from '../src/index.ts';
import { approvalOf } from './attack-approvals.ts';
import {
  agentWithTenant,
  approvalRow,
  approvedErase,
  batch,
  boundApprovalOnlyReplays,
  bootFreeze,
  concurrentWritesChainVersions,
  entryOf,
  failedBatchCallLeavesApprovalUnused,
  linesOf,
  ok,
  OWNER,
  ran,
  record,
  rest,
  versionOf,
  type FreezeHarness,
} from './attack-freeze.ts';
import { callDb, resetHooks } from './attack-tools.ts';

let h: FreezeHarness;

const said = (value: unknown) => JSON.stringify(value);

beforeAll(async () => {
  h = await bootFreeze();
});

afterEach(() => {
  resetHooks(h.hooks);
  h.approvalHooks.failNext = false;
});

afterAll(async () => {
  await h.close();
});

function poke(fn: (context: ToolContext) => Promise<void> | void): void {
  h.hooks.poke = async (context) => {
    await fn(context);
    context.activity.event({ type: 'attack.poked', schemaVersion: 1, data: {} });
    return { result: 'poked' };
  };
}

async function entries(where: string, values: unknown[]): Promise<number> {
  const { rows } = await h.pools.admin.query<{ n: string }>(`SELECT count(*) AS n FROM activity_log WHERE ${where}`, values);
  return Number(rows[0]?.n ?? 0);
}

async function taggedRecord(tag = `t-${newId().slice(-6)}`): Promise<{ id: string; entry: string }> {
  const id = await record(h);
  ok(await rest(h).call('records.tags.add', { recordId: id, tags: [tag] }), 'tagging');
  return { id, entry: await entryOf(h, 'records.tags.add', id) };
}

describe('undo_of', () => {
  it('the undo tool writes one entry naming the entry it undoes, finds no entry of another Sub-account or Account, and keeps a second undo', async () => {
    const { id, entry } = await taggedRecord();
    for (const [who, place] of [[OWNER, 'Birch'], ['Owner of Juniper', 'Juniper']] as const) {
      expect(await rest(h, who, place).call('activity-log.undo', { entryId: entry }), `${who} in ${place}`).toMatchObject({ ok: false, error: { code: 'not_found' } });
    }
    const undone = ok<{ entryId: string; undoOf: string }>(await rest(h).call('activity-log.undo', { entryId: entry }), 'undoing');
    expect(undone.undoOf).toBe(entry);
    const { rows } = await h.pools.admin.query<{ id: string; undo_of: string; lines: string }>(
      `SELECT e.id, e.undo_of, (SELECT count(*) FROM activity_log_lines l WHERE l.account_id = e.account_id AND l.entry_id = e.id)::text AS lines
       FROM activity_log e WHERE e.undo_of = $1`,
      [entry],
    );
    expect(rows).toEqual([{ id: undone.entryId, undo_of: entry, lines: '2' }]);
    expect(await rest(h).call('activity-log.undo', { entryId: entry })).toMatchObject({ ok: true });
    expect((await h.pools.admin.query('SELECT 1 FROM activity_log WHERE undo_of = $1', [entry])).rows).toHaveLength(1);
    expect(await versionOf(h, id)).toBe(3);
  });

  it("a call's entry undoes at most one entry, never one of another Account, never one already undone; such a call keeps nothing", async () => {
    const { entry } = await taggedRecord();
    const other = await taggedRecord();
    const before = await entries("action = 'attack.poke'", []);
    poke((context) => {
      context.activity.undoOf(entry);
      context.activity.undoOf(other.entry);
    });
    expect(await rest(h).call('attack.poke', {}), 'two entries').toMatchObject({ ok: false, error: { code: 'internal' } });

    ok(await rest(h).call('activity-log.undo', { entryId: entry }), 'undoing');
    poke((context) => context.activity.undoOf(entry));
    expect(await rest(h).call('attack.poke', {}), 'an entry already undone').toMatchObject({ ok: false, error: { code: 'internal' } });

    ok(await rest(h, 'Owner of Juniper', 'Juniper').call('notes.add', { body: 'Juniper' }), 'a Juniper note');
    const { rows } = await h.pools.admin.query<{ id: string }>('SELECT id FROM activity_log WHERE account_id = $1 ORDER BY at DESC LIMIT 1', [
      h.world.subAccount('Juniper').accountId,
    ]);
    const foreign = rows[0]?.id;
    expect(foreign, 'an entry in Juniper').toBeDefined();
    poke((context) => context.activity.undoOf(foreign ?? ''));
    expect(await rest(h).call('attack.poke', {}), "another Account's entry").toMatchObject({ ok: false, error: { code: 'internal' } });

    expect(await entries("action = 'attack.poke'", [])).toBe(before);
    expect(await entries('undo_of = $1', [other.entry])).toBe(0);
  });

  it(
    "regression: a call in one Sub-account can mark another Sub-account's entry as undone, and that entry's own undo then fails inside: undo_of's foreign key checks only the Account and bypasses row-level security, and the runtime checks nothing",
    async () => {
      const { id, entry } = await taggedRecord();
      poke((context) => context.activity.undoOf(entry));
      const outcome = await rest(h, OWNER, 'Birch').call('attack.poke', {});
      const acmeUndo = await rest(h).call('activity-log.undo', { entryId: entry });
      expect(outcome, 'Birch named an Acme entry').toMatchObject({ ok: false });
      expect(acmeUndo, 'Acme undoes its own change').toMatchObject({ ok: true });
      expect(await versionOf(h, id)).toBe(3);
    },
  );
});

describe('versions on the identity row', () => {
  it('concurrent writes to one Record lock it and bump its one version once each, so the lines chain', async () => {
    await concurrentWritesChainVersions(h);
  });

  it('undo refuses to restore a Record over a newer version, and changes nothing', async () => {
    await taggedRecord('library tag');
    const { id, entry } = await taggedRecord('library tag');
    ok(await rest(h).call('records.tags.add', { recordId: id, tags: ['second'] }), 'tagging again');
    expect(await rest(h).call('activity-log.undo', { entryId: entry })).toMatchObject({ ok: false, error: { code: 'invalid_input' } });
    expect(await versionOf(h, id)).toBe(3);
    expect(await entries('undo_of = $1', [entry])).toBe(0);
  });

  it(
    'regression: undoing a tagging whose Record was edited since deletes the new tag from the library but leaves it on the Record, which can then never be untagged: undo restores the tag object although the Record that carries it is a conflict',
    async () => {
      const name = `made-${newId().slice(-6)}`;
      const { id, entry } = await taggedRecord(name);
      ok(await rest(h).call('records.tags.add', { recordId: id, tags: ['second'] }), 'tagging again');
      await rest(h).call('activity-log.undo', { entryId: entry });
      const { rows } = await h.pools.admin.query<{ name: string; deleted: boolean }>(
        `SELECT t.name, t.deleted_at IS NOT NULL AS deleted FROM record_tags rt JOIN tags t ON t.sub_account_id = rt.sub_account_id AND t.id = rt.tag_id
         WHERE rt.record_id = $1 ORDER BY t.name`,
        [id],
      );
      const again = await rest(h).call('records.tags.add', { recordId: id, tags: [name] });
      if (!again.ok) expect(again.error.code, 'tagging again by name').toBe('invalid_input');
      ok(await rest(h).call('records.tags.remove', { recordId: id, tags: [name] }), 'untagging by name');
      const left = ok<{ tags: { id: string }[] }>(await rest(h).call('contacts.get', { id }), 'reading the Record');
      expect(rows.filter((row) => row.deleted), 'the Record carries a deleted tag').toEqual([]);
      expect(left.tags, 'tags left after untagging by name').toHaveLength(1);
    },
  );

  it('an undo racing a write on the same Record either goes first or finds it edited: the lines chain and the write stays', async () => {
    for (let round = 0; round < 6; round++) {
      const { id, entry } = await taggedRecord('raced');
      const [undo, add] = await Promise.all([
        rest(h).call('activity-log.undo', { entryId: entry }),
        rest(h).call('records.tags.add', { recordId: id, tags: [`late-${round}`] }),
      ]);
      expect(add, 'the write').toMatchObject({ ok: true });
      const lines = await linesOf(h, id);
      for (const [n, line] of lines.entries()) expect(line.before, `round ${round}, line ${n}`).toBe(n === 0 ? null : (lines[n - 1]?.after ?? -1));
      const last = lines.at(-1);
      expect(last?.after).toBe(await versionOf(h, id));
      const { rows } = await h.pools.admin.query<{ name: string }>(
        'SELECT t.name FROM record_tags rt JOIN tags t ON t.sub_account_id = rt.sub_account_id AND t.id = rt.tag_id WHERE rt.record_id = $1',
        [id],
      );
      expect(rows.map((r) => r.name), `round ${round}, undo ${undo.ok ? 'ran' : 'refused'}`).toContain(`late-${round}`);
    }
  });

  it("every Record's version is the version after of its last Activity log line, and record_state keeps no version of its own", async () => {
    const { rows } = await h.pools.admin.query<{ id: string; version: string; last: string }>(
      `SELECT r.id, r.version::text AS version, max(l.version_after)::text AS last
       FROM records r JOIN activity_log_lines l ON l.account_id = r.account_id AND l.record_id = r.id
       GROUP BY r.id, r.version HAVING r.version <> max(l.version_after)`,
    );
    expect(rows).toEqual([]);
    const columns = await h.pools.admin.query("SELECT 1 FROM information_schema.columns WHERE table_name = 'record_state' AND column_name = 'version'");
    expect(columns.rowCount).toBe(0);
  });
});

describe('approvals bound to the call', () => {
  it('the app role cannot rebind, clear or reuse a used approval', async () => {
    const { driver, tenant } = await agentWithTenant(h);
    const input = { ids: [newId()] };
    const id = await approvedErase(h, driver, input);
    const operationId = `bound-${newId()}`;
    ok(await driver.call('vault.erase', input, { approvalId: id, operationId }), 'using the approval');
    for (const sql of [
      `UPDATE approvals SET used_by_operation = 'someone-else', version = version + 1 WHERE id = $1`,
      `UPDATE approvals SET used_by_operation = NULL, version = version + 1 WHERE id = $1`,
      `UPDATE approvals SET status = 'approved', used_at = NULL, used_by_operation = NULL, version = version + 1 WHERE id = $1`,
    ]) {
      await expect(h.db.withTenantClient(tenant, (client) => client.query(sql, [id])), sql).rejects.toThrow(/approvals/);
    }
    expect(await approvalRow(h, id)).toEqual({ status: 'used', used_by_operation: operationId });
  });

  it('an approval bound by hand to an operation that never ran lets that operation run nothing', async () => {
    await boundApprovalOnlyReplays(h);
  });

  it('three calls racing with one approval and one operation id run it once, and all get its result', async () => {
    const { driver } = await agentWithTenant(h);
    const input = { ids: [newId()] };
    const id = await approvedErase(h, driver, input);
    const operationId = `same-${newId()}`;
    const before = await ran(h, 'vault.erase');
    const outcomes = await Promise.all([1, 2, 3].map(() => driver.call('vault.erase', input, { approvalId: id, operationId })));
    for (const outcome of outcomes) {
      if (!outcome.ok) expect(outcome.error.code, 'a racing retry may only be told to wait').toBe('operation_in_progress');
      else expect(outcome.data).toEqual({ erased: 1 });
    }
    expect(outcomes.some((o) => o.ok)).toBe(true);
    expect(await ran(h, 'vault.erase')).toBe(before + 1);
    expect(await approvalRow(h, id)).toEqual({ status: 'used', used_by_operation: operationId });
  });

  it('in a batch, a call that uses an approval and fails rolls back alone, use included, and the next call uses it', async () => {
    await failedBatchCallLeavesApprovalUnused(h);
  });

  it('in a batch, two calls with one approval and different operation ids: exactly one runs', async () => {
    const { driver, tenant } = await agentWithTenant(h);
    const input = { ids: [newId()] };
    const id = await approvedErase(h, driver, input);
    const before = await ran(h, 'vault.erase');
    const results = await batch(h, tenant, [
      { name: 'vault.erase', input, approvalId: id, operationId: `one-${newId()}` },
      { name: 'vault.erase', input, approvalId: id, operationId: `two-${newId()}` },
    ]);
    expect(results.map((r) => r.ok)).toEqual([true, false]);
    expect(await ran(h, 'vault.erase')).toBe(before + 1);
  });

  it('a request filed in a batch stays when a later call in it is refused, and a refused call keeps nothing', async () => {
    const { tenant, driver } = await agentWithTenant(h);
    const filedInput = { ids: [newId()] };
    const refusedInput = { ids: [newId()] };
    const requestsBefore = await entries("action = 'approvals.request' AND principal_id = $1", [tenant.principal.id]);
    const results = await batch(h, tenant, [
      { name: 'vault.erase', input: filedInput, operationId: `file-${newId()}` },
      { name: 'vault.erase', input: refusedInput, approvalId: newId(), operationId: `refused-${newId()}` },
    ]);
    expect(results[0]).toMatchObject({ ok: false, error: { code: 'approval_required' } });
    expect(results[1]).toMatchObject({ ok: false, error: { code: 'forbidden' } });
    const filed = results[0]?.ok === false ? results[0].error.approval?.id : undefined;
    expect(filed).toBeDefined();
    expect(await approvalRow(h, filed ?? '')).toEqual({ status: 'waiting', used_by_operation: null });
    expect(await entries("action = 'approvals.request' AND principal_id = $1", [tenant.principal.id])).toBe(requestsBefore + 1);
    expect(approvalOf(await driver.call('vault.erase', filedInput))).toBe(filed);
  });

  it('a batch of one that needs an approval keeps the request it filed', async () => {
    const { tenant, driver } = await agentWithTenant(h);
    const input = { ids: [newId()] };
    const [result] = await batch(h, tenant, [{ name: 'vault.erase', input, operationId: `alone-${newId()}` }]);
    expect(result).toMatchObject({ ok: false, error: { code: 'approval_required' } });
    const filed = result?.ok === false ? result.error.approval?.id : undefined;
    expect(await approvalRow(h, filed ?? '')).toEqual({ status: 'waiting', used_by_operation: null });
    expect(approvalOf(await driver.call('vault.erase', input))).toBe(filed);
  });
});

describe('appendAction with tenantEntered', () => {
  const forged = (context: ToolContext, change: Partial<ToolContext['tenant']>) =>
    appendAction(
      callDb(context),
      { ...context.tenant, ...change },
      {
        action: 'attack.forged',
        actionClass: 'irreversible',
        lines: [{ recordKind: 'contact', recordId: newId(), before: null, after: { forged: true }, versionBefore: null, versionAfter: 1 }],
      },
      { tenantEntered: true },
    ).then(() => undefined);

  it('writes no entry, line or event for another Account or another Sub-account, and the call keeps nothing', async () => {
    const juniper = h.world.subAccount('Juniper');
    const birch = h.world.subAccount('Birch');
    for (const change of [{ accountId: juniper.accountId, subAccountId: juniper.id }, { subAccountId: birch.id }]) {
      poke((context) => forged(context, change));
      expect(await rest(h).call('attack.poke', {}), said(change)).toMatchObject({ ok: false });
    }
    expect(await entries("action = 'attack.forged'", [])).toBe(0);
  });

  it(
    "regression: an Activity log entry can name a principal other than the transaction's: row-level security checks the Account and Sub-account of an entry, not its principal, and appendAction trusts the context it is given",
    async () => {
      const kim = h.world.user('Kim');
      poke((context) => forged(context, { principal: { kind: 'user', id: kim.id } }));
      const before = await entries("action = 'attack.forged' AND principal_id = $1", [kim.id]);
      await rest(h, 'Sam').call('attack.poke', {});
      expect(await entries("action = 'attack.forged' AND principal_id = $1", [kim.id]), "an entry in Kim's name, written by Sam's call").toBe(before);
    },
  );
});


describe('named statements and the seal on one pooled connection', () => {
  let one: Harness;
  beforeAll(async () => {
    one = await bootFreeze({ runtimeFault: 'single-client' });
  });

  afterAll(async () => {
    await one.close();
  });

  it("each call on a reused connection gets its own tenant's answer: rights, rows and entries", async () => {
    const owner = await one.tenant(OWNER, 'Acme');
    const viewer = await one.roles.create(owner, { name: `Notes viewer ${newId().slice(-6)}`, rights: { notes: ['view'] } });
    await one.roles.assign(owner, one.world.user('Kim').id, { roleId: viewer.id ?? '' });
    const callers = [
      { who: 'Kim', place: 'Acme', allowed: false },
      { who: 'Sam', place: 'Acme', allowed: true },
      { who: 'Owner of Juniper', place: 'Juniper', allowed: true },
      { who: 'Lee', place: 'Birch', allowed: true },
    ];
    const notes: { who: string; place: string; id: string }[] = [];
    for (let round = 0; round < 8; round++) {
      for (const { who, place, allowed } of callers) {
        const caller = one.as(who, { subAccount: place }).driver('rest');
        const outcome = await caller.call('notes.add', { body: `${who} ${round}` });
        expect(outcome.ok, `${who} in ${place}, round ${round}: ${said(outcome)}`).toBe(allowed);
        if (outcome.ok) {
          const id = (outcome.data as { id: string }).id;
          expect(await caller.call('notes.get', { id }), `${who} reads their own note`).toMatchObject({ ok: true });
          notes.push({ who, place, id });
        }
        for (const other of notes.filter((n) => n.place !== place).slice(-3)) {
          expect(await caller.call('notes.get', { id: other.id }), `${who} in ${place} reads ${other.who}'s note in ${other.place}`).toMatchObject({
            ok: false,
            error: { code: 'not_found' },
          });
        }
      }
    }
    const { rows } = await one.pools.admin.query<{ n: string }>(
      `SELECT count(*) AS n FROM activity_log e JOIN users u ON u.id::text = e.principal_id
       WHERE e.action = 'notes.add' AND (u.account_id <> e.account_id)`,
    );
    expect(rows[0]?.n).toBe('0');
  });

  it(
    "regression: once a migration changes the type of a column the permission check selects (roles.name), every call on a warm connection fails inside until the API restarts: the check's named statement cannot change its result type",
    async () => {
      ok(await one.as('Sam', { subAccount: 'Acme' }).driver('rest').call('notes.add', { body: 'warm' }), 'warming the connection');
      await one.pools.admin.query('ALTER TABLE roles ALTER COLUMN name TYPE varchar(300)');
      const after = await one.as('Sam', { subAccount: 'Acme' }).driver('rest').call('notes.add', { body: 'after the migration' });
      expect(after, said(one.unexpectedErrors.at(-1)?.error)).toMatchObject({ ok: true });
    },
  );
});
