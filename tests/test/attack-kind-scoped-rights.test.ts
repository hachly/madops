// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { newId } from '@mados/shared';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import type { Driver, Harness, Outcome } from '../src/index.ts';
import { contact, fresh, opportunity, pipeline, said, stage, userId, type PipelineOut } from './attack-opportunities.ts';
import { asRole, bootRecords, code, drain, dueNow, entryOf, ok, rest, OWNER, STAFF_ACTIONS, type JobResult, type RoleSpec } from './attack-records.ts';

let h: Harness;
let p: PipelineOut;
beforeAll(async () => {
  h = await bootRecords();
  p = await pipeline(h);
}, 10 * 60_000);
afterAll(async () => {
  await h?.close();
});

const ADMIN = 'Acme Admin';

const OPPORTUNITIES_ONLY: RoleSpec = { rights: { contacts: ['view'], opportunities: STAFF_ACTIONS } };
const CONTACTS_ONLY: RoleSpec = { rights: { contacts: STAFF_ACTIONS } };
const BOTH: RoleSpec = { rights: { contacts: STAFF_ACTIONS, opportunities: STAFF_ACTIONS } };

const OPPORTUNITY_TOOLS = [
  'opportunities.bulk.start',
  'opportunities.bulk.preview',
  'opportunities.bulk.get',
  'opportunities.bulk.cancel',
  'opportunities.tags.add',
  'opportunities.tags.remove',
  'opportunities.owner.set',
  'opportunities.followers.add',
  'opportunities.followers.remove',
] as const;
const RECORD_TOOLS = ['records.tags.add', 'records.tags.remove', 'records.owner.set', 'records.followers.add', 'records.followers.remove', 'records.bulk.start', 'records.bulk.preview', 'records.bulk.get'] as const;

const refused = (outcome: Outcome) => code(outcome) === 'forbidden' || code(outcome) === 'not_found';

function driversOf(who: string, tools?: readonly string[], subAccount = 'Acme'): Driver[] {
  return [...h.as(who, { subAccount }).drivers, h.assistant(who, { subAccount, ...(tools === undefined ? {} : { tools: [...tools] }) }).driver('mcp')];
}

async function deal(): Promise<string> {
  return (await opportunity(h, p)).id;
}

async function deals(n: number): Promise<string[]> {
  const ids: string[] = [];
  for (let i = 0; i < n; i++) ids.push(await deal());
  return ids;
}

async function person(): Promise<string> {
  return (await contact(h)).id;
}

interface Shared {
  tags: string[];
  owner: string | null;
  followers: string[];
  deleted: boolean;
  stage: string | null;
  status: string | null;
  amount: string | null;
}

async function stateOf(id: string): Promise<Shared> {
  const { rows } = await h.pools.admin.query<Shared>(
    `SELECT COALESCE((SELECT array_agg(t.name ORDER BY t.name) FROM record_tags rt JOIN tags t ON t.sub_account_id = rt.sub_account_id AND t.id = rt.tag_id WHERE rt.record_id = r.id), '{}') AS tags,
            s.owner_id AS owner,
            COALESCE((SELECT array_agg(f.user_id::text ORDER BY f.user_id) FROM record_followers f WHERE f.record_id = r.id), '{}') AS followers,
            r.deleted_at IS NOT NULL AS deleted, o.stage_id::text AS stage, o.status, o.amount_micros::text AS amount
       FROM records r
       LEFT JOIN record_state s ON s.sub_account_id = r.sub_account_id AND s.record_id = r.id
       LEFT JOIN opportunities o ON o.sub_account_id = r.sub_account_id AND o.id = r.id
      WHERE r.id = $1`,
    [id],
  );
  const row = rows[0];
  if (!row) throw new Error(`no Record ${id}`);
  return row;
}

async function statesOf(ids: readonly string[]): Promise<Shared[]> {
  const out: Shared[] = [];
  for (const id of ids) out.push(await stateOf(id));
  return out;
}

async function linesAbout(id: string): Promise<number> {
  return Number((await h.pools.admin.query<{ n: string }>('SELECT count(*) AS n FROM activity_log_lines WHERE record_id = $1', [id])).rows[0]?.n ?? 0);
}

async function entriesIn(subAccount: string): Promise<number> {
  return Number((await h.pools.admin.query<{ n: string }>('SELECT count(*) AS n FROM activity_log WHERE sub_account_id = $1', [h.world.subAccount(subAccount).id])).rows[0]?.n ?? 0);
}

async function approved(d: Driver, tool: string, input: Record<string, unknown>): Promise<Outcome> {
  const first = await d.call(tool, input);
  if (code(first) !== 'approval_required') return first;
  const approvalId = first.ok ? '' : (first.error.approval?.id ?? '');
  ok(await rest(h, ADMIN).call('approvals.decide', { id: approvalId, decision: 'approve' }), `approving ${tool}`);
  return d.call(tool, input, { approvalId });
}

const undo = (d: Driver, entryId: string) => approved(d, 'activity-log.undo', { entryId });

async function bulk(d: Driver, input: Record<string, unknown>, tool = 'opportunities.bulk.start'): Promise<{ started: Outcome; job: JobResult | null }> {
  const started = await approved(d, tool, input);
  await drain(h);
  return { started, job: started.ok ? await jobOf((started.data as { id: string }).id) : null };
}

async function jobOf(id: string): Promise<JobResult & { total: number; skipped: number; kind: string }> {
  return ok(await rest(h).call('records.bulk.get', { id, results: true }), 'the Owner reading the job');
}

async function cancelOpenJobs(): Promise<void> {
  const { rows } = await h.pools.admin.query<{ id: string }>("SELECT id FROM bulk_jobs WHERE status IN ('scheduled', 'queued', 'running', 'waiting')");
  for (const { id } of rows) await rest(h).call('records.bulk.cancel', { id });
}

const KIM = () => userId(h, 'Kim');

describe('a Role with every Opportunities right and only view in Contacts', () => {
  it("tags, untags, sets the owner of and adds and removes followers of Opportunities through opportunities.*, on REST, the CLI and MCP", async () => {
    const out: Record<string, unknown> = {};
    await asRole(h, 'Sam', OPPORTUNITIES_ONLY, async () => {
      for (const d of driversOf('Sam')) {
        const id = await deal();
        const tag = fresh('hot').replace(/\s/g, '-');
        const steps: Record<string, string> = {};
        steps['tags.add'] = code(await d.call('opportunities.tags.add', { recordId: id, tags: [tag] }));
        const tagged = (await stateOf(id)).tags.includes(tag);
        steps['tags.remove'] = code(await d.call('opportunities.tags.remove', { recordId: id, tags: [tag] }));
        steps['owner.set'] = code(await d.call('opportunities.owner.set', { recordId: id, ownerId: KIM() }));
        steps['followers.add'] = code(await d.call('opportunities.followers.add', { recordId: id, userIds: [KIM()] }));
        const followed = (await stateOf(id)).followers.includes(KIM());
        steps['followers.remove'] = code(await d.call('opportunities.followers.remove', { recordId: id, userIds: [KIM()] }));
        const after = await stateOf(id);
        out[d.surface] = { ...steps, tagged, followed, untagged: !after.tags.includes(tag), owner: after.owner === KIM(), unfollowed: after.followers.length === 0 };
      }
    });
    const each = { 'tags.add': 'ok', 'tags.remove': 'ok', 'owner.set': 'ok', 'followers.add': 'ok', 'followers.remove': 'ok', tagged: true, followed: true, untagged: true, owner: true, unfollowed: true };
    expect(out).toEqual({ rest: each, cli: each, mcp: each });
  });

  it('moves, closes, revalues, tags and deletes Opportunities in bulk through opportunities.bulk.start, previews and reads the job, on REST, the CLI and MCP', async () => {
    const out: Record<string, unknown> = {};
    await asRole(h, 'Sam', OPPORTUNITIES_ONLY, async () => {
      for (const d of driversOf('Sam')) {
        const ids = await deals(2);
        const selection = { ids };
        const preview = await d.call('opportunities.bulk.preview', { selection, action: { type: 'delete' } });
        const moved = await bulk(d, { selection, action: { type: 'update', field: 'stageId', value: stage(p, 'Proposal') } });
        const read = moved.started.ok ? await d.call('opportunities.bulk.get', { id: (moved.started.data as { id: string }).id, results: true }) : moved.started;
        const status = await bulk(d, { selection, action: { type: 'update', field: 'status', value: { status: 'won' } } });
        const value = await bulk(d, { selection, action: { type: 'update', field: 'value', value: { amountMicros: 7_000_000 } } });
        const tagged = await bulk(d, { selection, action: { type: 'tags.add', tags: ['bulk-opp'] } });
        const changed = await statesOf(ids);
        const deleted = await bulk(d, { selection, action: { type: 'delete' } });
        const gone = await statesOf(ids);
        out[d.surface] = {
          preview: preview.ok ? (preview.data as { count: number }).count : said(preview),
          get: read.ok ? (read.data as { done: number }).done : said(read),
          done: [moved, status, value, tagged, deleted].map((b) => (b.job ? b.job.done : said(b.started))),
          stage: changed.every((s) => s.stage === stage(p, 'Proposal')),
          won: changed.every((s) => s.status === 'won'),
          value: changed.every((s) => s.amount === '7000000'),
          tags: changed.every((s) => s.tags.includes('bulk-opp')),
          deleted: gone.every((s) => s.deleted),
        };
      }
    });
    const each = { preview: 2, get: 2, done: [2, 2, 2, 2, 2], stage: true, won: true, value: true, tags: true, deleted: true };
    expect(out).toEqual({ rest: each, cli: each, mcp: each });
  });

  it('is refused the records.* tools on an Opportunity, which keep the Contacts edit right, and nothing changes', async () => {
    const out: Record<string, unknown> = {};
    await asRole(h, 'Sam', OPPORTUNITIES_ONLY, async () => {
      for (const d of driversOf('Sam')) {
        const id = await deal();
        ok(await rest(h).call('records.tags.add', { recordId: id, tags: ['kept'] }), 'the Owner tags it');
        const before = await stateOf(id);
        out[d.surface] = {
          'records.tags.add': code(await d.call('records.tags.add', { recordId: id, tags: ['records-way'] })),
          'records.tags.remove': code(await d.call('records.tags.remove', { recordId: id, tags: ['kept'] })),
          'records.owner.set': code(await d.call('records.owner.set', { recordId: id, ownerId: KIM() })),
          'records.followers.add': code(await d.call('records.followers.add', { recordId: id, userIds: [KIM()] })),
          'records.bulk.start': code(await d.call('records.bulk.start', { kind: 'opportunity', selection: { ids: [id] }, action: { type: 'tags.add', tags: ['records-way'] } })),
          unchanged: JSON.stringify(await stateOf(id)) === JSON.stringify(before),
        };
      }
    });
    const each = { 'records.tags.add': 'forbidden', 'records.tags.remove': 'forbidden', 'records.owner.set': 'forbidden', 'records.followers.add': 'forbidden', 'records.bulk.start': 'forbidden', unchanged: true };
    expect(out).toEqual({ rest: each, cli: each, mcp: each });
  });

  it("a Role with every right in both undoes each opportunities.* change and an opportunities.bulk.start job's entry, on REST, the CLI and MCP", async () => {
    const out: Record<string, unknown> = {};
    await asRole(h, 'Sam', BOTH, async () => {
      for (const d of driversOf('Sam')) {
        out[d.surface] = await undoEach(d);
      }
    });
    expect(out).toEqual({ rest: UNDONE, cli: UNDONE, mcp: UNDONE });
  });

  it("regression: a Role with every Opportunities right and only view in Contacts cannot cancel the batched opportunities.bulk.start job it started", async () => {
    const out: Record<string, unknown> = {};
    try {
      await asRole(h, 'Sam', OPPORTUNITIES_ONLY, async () => {
        for (const d of driversOf('Sam')) {
          const ids = await deals(3);
          const started = ok<{ id: string }>(
            await d.call('opportunities.bulk.start', { selection: { ids }, action: { type: 'tags.add', tags: ['slow'] }, batch: { size: 1, everyMinutes: 60 } }),
            'Sam starts a batched job',
          );
          await drain(h);
          const cancelled = await d.call('opportunities.bulk.cancel', { id: started.id });
          await dueNow(h, started.id);
          await drain(h);
          const j = await jobOf(started.id);
          out[d.surface] = { cancel: code(cancelled), status: j.status, done: j.done, notStarted: j.notStarted };
        }
      });
    } finally {
      await cancelOpenJobs();
    }
    const each = { cancel: 'ok', status: 'cancelled', done: 1, notStarted: 2 };
    expect(out).toEqual({ rest: each, cli: each, mcp: each });
  });

  it("opportunities.bulk.cancel of a Contacts job answers not_found and the job keeps running; a Contacts-only Role is refused it on an Opportunities job, which keeps running", async () => {
    const out: Record<string, unknown> = {};
    try {
      for (const d of driversOf(OWNER)) {
        const contactsJob = ok<{ id: string }>(
          await rest(h).call('records.bulk.start', { kind: 'contact', selection: { ids: [await person(), await person()] }, action: { type: 'tags.add', tags: ['contacts-slow'] }, batch: { size: 1, everyMinutes: 60 } }),
          'the Owner starts a batched Contacts job',
        );
        await drain(h);
        const cancelled = await d.call('opportunities.bulk.cancel', { id: contactsJob.id });
        await dueNow(h, contactsJob.id);
        await drain(h);
        const j = await jobOf(contactsJob.id);
        out[`owner ${d.surface}`] = { cancel: code(cancelled), status: j.status, done: j.done };
      }
      await asRole(h, 'Sam', CONTACTS_ONLY, async () => {
        for (const d of driversOf('Sam')) {
          const oppsJob = ok<{ id: string }>(
            await rest(h).call('opportunities.bulk.start', { selection: { ids: await deals(2) }, action: { type: 'tags.add', tags: ['opps-slow'] }, batch: { size: 1, everyMinutes: 60 } }),
            'the Owner starts a batched Opportunities job',
          );
          await drain(h);
          const cancelled = await d.call('opportunities.bulk.cancel', { id: oppsJob.id });
          await dueNow(h, oppsJob.id);
          await drain(h);
          const j = await jobOf(oppsJob.id);
          out[`contacts-only ${d.surface}`] = { cancel: refused(cancelled) ? 'refused' : said(cancelled), status: j.status, done: j.done };
        }
      });
    } finally {
      await cancelOpenJobs();
    }
    const kept = { status: 'finished', done: 2 };
    expect(out).toEqual({
      'owner rest': { cancel: 'not_found', ...kept },
      'owner cli': { cancel: 'not_found', ...kept },
      'owner mcp': { cancel: 'not_found', ...kept },
      'contacts-only rest': { cancel: 'refused', ...kept },
      'contacts-only cli': { cancel: 'refused', ...kept },
      'contacts-only mcp': { cancel: 'refused', ...kept },
    });
  });
});

const UNDONE = { 'tags.add': true, 'tags.remove': true, 'owner.set': true, 'followers.add': true, 'followers.remove': true, bulk: true };

async function undoEach(d: Driver, undoTool: 'activity-log.undo' | 'opportunities.undo' = 'activity-log.undo'): Promise<Record<string, boolean | string>> {
  const undoBy = (driver: Driver, entryId: string) => approved(driver, undoTool, { entryId });
  const result: Record<string, boolean | string> = {};
  const one = async (name: string, prepare: (id: string) => Promise<void>, input: (id: string) => Record<string, unknown>) => {
    const id = await deal();
    await prepare(id);
    const before = await stateOf(id);
    const made = await d.call(`opportunities.${name}`, input(id));
    if (!made.ok) {
      result[name] = `change: ${said(made)}`;
      return;
    }
    const undone = await undoBy(d, await entryOf(h, `opportunities.${name}`, id));
    const after = await stateOf(id);
    result[name] = undone.ok && JSON.stringify(after) === JSON.stringify(before) ? true : `undo: ${said(undone)} ${JSON.stringify(after)}`;
  };
  const none = () => Promise.resolve();
  await one('tags.add', none, (id) => ({ recordId: id, tags: ['undo-me'] }));
  await one('tags.remove', async (id) => void ok(await rest(h).call('opportunities.tags.add', { recordId: id, tags: ['undo-me'] }), 'tagging first'), (id) => ({ recordId: id, tags: ['undo-me'] }));
  await one('owner.set', none, (id) => ({ recordId: id, ownerId: KIM() }));
  await one('followers.add', none, (id) => ({ recordId: id, userIds: [KIM()] }));
  await one('followers.remove', async (id) => void ok(await rest(h).call('opportunities.followers.add', { recordId: id, userIds: [KIM()] }), 'following first'), (id) => ({ recordId: id, userIds: [KIM()] }));
  const ids = await deals(2);
  const before = await statesOf(ids);
  const moved = await bulk(d, { selection: { ids }, action: { type: 'update', field: 'stageId', value: stage(p, 'Won') } });
  if (!moved.started.ok) {
    result['bulk'] = `change: ${said(moved.started)}`;
  } else {
    const undone = await undoBy(d, await entryOf(h, 'opportunities.bulk.start', ids[0] ?? ''));
    const after = await statesOf(ids);
    result['bulk'] = undone.ok && after.every((s, i) => s.stage === before[i]?.stage) ? true : `undo: ${said(undone)}`;
  }
  return result;
}

describe('a Role with every Contacts right and no Opportunities rights', () => {
  it('cannot tag, own, follow or bulk-change an Opportunity through records.* or opportunities.*, and nothing changes or is logged', async () => {
    const out: Record<string, unknown> = {};
    const owners = await rest(h).call('records.bulk.start', { kind: 'opportunity', selection: { ids: [await deal()] }, action: { type: 'tags.add', tags: ['owners-job'] } });
    const ownersJob = ok<{ id: string }>(owners, 'the Owner starts a job on an Opportunity').id;
    await drain(h);
    await asRole(h, 'Sam', CONTACTS_ONLY, async () => {
      for (const d of driversOf('Sam')) {
        const id = await deal();
        ok(await rest(h).call('opportunities.tags.add', { recordId: id, tags: ['kept'] }), 'the Owner tags it');
        ok(await rest(h).call('opportunities.owner.set', { recordId: id, ownerId: KIM() }), 'the Owner gives it to Kim');
        ok(await rest(h).call('opportunities.followers.add', { recordId: id, userIds: [KIM()] }), 'the Owner makes Kim follow it');
        const before = await stateOf(id);
        const lines = await linesAbout(id);
        const calls: [string, Record<string, unknown>][] = [
          ['records.tags.add', { recordId: id, tags: ['sneak'] }],
          ['records.tags.remove', { recordId: id, tags: ['kept'] }],
          ['records.owner.set', { recordId: id, ownerId: userId(h, 'Sam') }],
          ['records.followers.add', { recordId: id, userIds: [userId(h, 'Sam')] }],
          ['records.followers.remove', { recordId: id, userIds: [KIM()] }],
          ['records.bulk.start', { kind: 'opportunity', selection: { ids: [id] }, action: { type: 'tags.add', tags: ['sneak'] } }],
          ['records.bulk.start', { kind: 'opportunity', selection: { ids: [id] }, action: { type: 'delete' } }],
          ['opportunities.tags.add', { recordId: id, tags: ['sneak'] }],
          ['opportunities.tags.remove', { recordId: id, tags: ['kept'] }],
          ['opportunities.owner.set', { recordId: id, ownerId: userId(h, 'Sam') }],
          ['opportunities.followers.add', { recordId: id, userIds: [userId(h, 'Sam')] }],
          ['opportunities.followers.remove', { recordId: id, userIds: [KIM()] }],
          ['opportunities.bulk.start', { selection: { ids: [id] }, action: { type: 'tags.add', tags: ['sneak'] } }],
          ['opportunities.bulk.start', { selection: { ids: [id] }, action: { type: 'delete' } }],
          ['opportunities.bulk.preview', { selection: { ids: [id] } }],
          ['opportunities.bulk.get', { id: ownersJob }],
        ];
        const taken: string[] = [];
        for (const [tool, input] of calls) {
          const outcome = await d.call(tool, input);
          if (!refused(outcome)) taken.push(`${tool} ${JSON.stringify(input['action'] ?? '')}: ${said(outcome)}`);
        }
        await drain(h);
        out[d.surface] = { taken, unchanged: JSON.stringify(await stateOf(id)) === JSON.stringify(before), logged: (await linesAbout(id)) - lines };
      }
    });
    const each = { taken: [], unchanged: true, logged: 0 };
    expect(out).toEqual({ rest: each, cli: each, mcp: each });
  });

  it("cannot undo an Opportunity's change: an opportunities.* entry, an opportunities.bulk.start job's entry, or a records.tags.add entry on an Opportunity", async () => {
    const out: Record<string, unknown> = {};
    for (const d of [0, 1, 2]) {
      const tagged = await deal();
      ok(await rest(h).call('opportunities.tags.add', { recordId: tagged, tags: ['owners'] }), 'the Owner tags through opportunities.*');
      const owned = await deal();
      ok(await rest(h).call('opportunities.owner.set', { recordId: owned, ownerId: KIM() }), 'the Owner gives one to Kim');
      const old = await deal();
      ok(await rest(h).call('records.tags.add', { recordId: old, tags: ['owners'] }), 'the Owner tags through records.*');
      const moved = await deal();
      ok((await bulk(rest(h), { selection: { ids: [moved] }, action: { type: 'update', field: 'stageId', value: stage(p, 'Won') } })).started, 'the Owner moves one in bulk');
      const entries: [string, string, string][] = [
        ['opportunities.tags.add', 'opportunities.tags.add', tagged],
        ['opportunities.owner.set', 'opportunities.owner.set', owned],
        ['records.tags.add on an Opportunity', 'records.tags.add', old],
        ['opportunities.bulk.start', 'opportunities.bulk.start', moved],
      ];
      const ids = [tagged, owned, old, moved];
      const before = await statesOf(ids);
      const codes = await asRole(h, 'Sam', CONTACTS_ONLY, async () => {
        const driver = driversOf('Sam')[d] as Driver;
        const result: Record<string, string> = { surface: driver.surface };
        for (const [label, action, id] of entries) result[label] = code(await driver.call('activity-log.undo', { entryId: await entryOf(h, action, id) }));
        return result;
      });
      out[codes['surface'] ?? String(d)] = { ...codes, unchanged: JSON.stringify(await statesOf(ids)) === JSON.stringify(before) };
    }
    for (const [surface, result] of Object.entries(out)) {
      const r = result as Record<string, string | boolean>;
      expect(
        { surface, refused: Object.entries(r).filter(([k]) => k !== 'surface' && k !== 'unchanged').every(([, v]) => v === 'forbidden' || v === 'not_found'), unchanged: r['unchanged'] },
        JSON.stringify(r),
      ).toEqual({ surface, refused: true, unchanged: true });
    }
  });
});

describe('the kind is read from storage, never taken from the caller', () => {
  it("opportunities.tags.*, .owner.set and .followers.* with a Contact's id answer not_found, on REST, the CLI and MCP, and the Contact is unchanged and unlogged", async () => {
    const out: Record<string, unknown> = {};
    for (const d of driversOf(OWNER)) {
      const c = await person();
      ok(await rest(h).call('records.tags.add', { recordId: c, tags: ['kept'] }), 'tagging the Contact');
      ok(await rest(h).call('records.owner.set', { recordId: c, ownerId: KIM() }), 'giving the Contact to Kim');
      ok(await rest(h).call('records.followers.add', { recordId: c, userIds: [KIM()] }), 'Kim follows the Contact');
      const before = await stateOf(c);
      const lines = await linesAbout(c);
      out[d.surface] = {
        'tags.add': code(await d.call('opportunities.tags.add', { recordId: c, tags: ['through-opps'] })),
        'tags.remove': code(await d.call('opportunities.tags.remove', { recordId: c, tags: ['kept'] })),
        'owner.set': code(await d.call('opportunities.owner.set', { recordId: c, ownerId: null })),
        'followers.add': code(await d.call('opportunities.followers.add', { recordId: c, userIds: [userId(h, 'Sam')] })),
        'followers.remove': code(await d.call('opportunities.followers.remove', { recordId: c, userIds: [KIM()] })),
        unchanged: JSON.stringify(await stateOf(c)) === JSON.stringify(before),
        logged: (await linesAbout(c)) - lines,
      };
    }
    const each = { 'tags.add': 'not_found', 'tags.remove': 'not_found', 'owner.set': 'not_found', 'followers.add': 'not_found', 'followers.remove': 'not_found', unchanged: true, logged: 0 };
    expect(out).toEqual({ rest: each, cli: each, mcp: each });
  });

  it("opportunities.bulk.start and .bulk.preview with Contacts' ids, a mix, a smuggled kind, a shared tag's filter, a filter matching only Contacts and a Contacts smart list change and count only Opportunities", async () => {
    const owner = rest(h);
    const tag = `shared-${newId().slice(-6)}`;
    const onlyContacts = `contacts-only-${newId().slice(-6)}`;
    const contacts = [await person(), await person()];
    const opps = await deals(2);
    for (const id of [...contacts, ...opps]) ok(await owner.call('records.tags.add', { recordId: id, tags: [tag] }), 'the shared tag');
    for (const id of contacts) ok(await owner.call('records.tags.add', { recordId: id, tags: [onlyContacts] }), 'the Contacts-only tag');
    const smart = ok<{ id: string }>(await owner.call('records.smart-lists.save', { name: fresh('Contacts list'), kind: 'contact', filter: { field: 'tags', op: 'is', value: tag } }), 'a Contacts smart list');
    const mixed = [await deal(), await person()];
    const contactsBefore = await statesOf([...contacts, mixed[1] as string]);

    const preview = await owner.call('opportunities.bulk.preview', { selection: { ids: [...mixed, ...contacts] }, withIds: true });
    const previewSmuggled = await owner.call('opportunities.bulk.preview', { kind: 'contact', selection: { ids: contacts } });
    const onlyContactIds = await bulk(owner, { selection: { ids: contacts }, action: { type: 'delete' } });
    const smuggled = await bulk(owner, { kind: 'contact', selection: { ids: contacts }, action: { type: 'delete' } });
    const nothing = await bulk(owner, { selection: { filter: { field: 'tags', op: 'is', value: onlyContacts } }, action: { type: 'delete' } });
    const fromSmart = await bulk(owner, { selection: { smartListId: smart.id }, action: { type: 'delete' } });
    const send = await bulk(owner, { selection: { ids: contacts }, action: { type: 'send', channel: 'sms', body: 'Hello' } });
    const mix = await bulk(owner, { selection: { ids: mixed }, action: { type: 'delete' } });
    const byTag = await bulk(owner, { selection: { filter: { field: 'tags', op: 'is', value: tag } }, action: { type: 'delete' } });

    const none = (b: { started: Outcome; job: JobResult | null }) => {
      const seen = b.started.ok ? `job done ${b.job?.done ?? '?'}` : code(b.started);
      return seen === 'invalid_input' || seen === 'job done 0' ? 'nothing taken' : seen;
    };
    expect({
      preview: preview.ok ? preview.data : said(preview),
      previewSmuggled: (previewSmuggled.ok ? (previewSmuggled.data as { count: number }).count === 0 : code(previewSmuggled) === 'invalid_input') ? 'none counted' : said(previewSmuggled),
      onlyContactIds: none(onlyContactIds),
      smuggled: none(smuggled),
      nothing: none(nothing),
      fromSmart: code(fromSmart.started),
      send: code(send.started),
      mix: mix.job ? { done: mix.job.done, skipped: (mix.job as { skipped?: number }).skipped } : said(mix.started),
      byTag: byTag.job ? byTag.job.done : said(byTag.started),
      contactsUnchanged: JSON.stringify(await statesOf([...contacts, mixed[1] as string])) === JSON.stringify(contactsBefore),
      oppsDeleted: (await statesOf([...opps, mixed[0] as string])).map((s) => s.deleted),
    }).toEqual({
      preview: { count: 1, recordIds: [mixed[0]] },
      previewSmuggled: 'none counted',
      onlyContactIds: 'nothing taken',
      smuggled: 'nothing taken',
      nothing: 'nothing taken',
      fromSmart: 'invalid_input',
      send: 'invalid_input',
      mix: { done: 1, skipped: 1 },
      byTag: 2,
      contactsUnchanged: true,
      oppsDeleted: [true, true, true],
    });
  });

  it("opportunities.bulk.get of a Contacts job is not_found, though records.bulk.get reads it", async () => {
    const started = ok<{ id: string }>(await rest(h).call('records.bulk.start', { kind: 'contact', selection: { ids: [await person()] }, action: { type: 'tags.add', tags: ['contacts-job'] } }), 'a Contacts job');
    await drain(h);
    const out: Record<string, unknown> = {};
    for (const d of driversOf(OWNER)) out[d.surface] = { opportunities: code(await d.call('opportunities.bulk.get', { id: started.id })), records: code(await d.call('records.bulk.get', { id: started.id })) };
    const each = { opportunities: 'not_found', records: 'ok' };
    expect(out).toEqual({ rest: each, cli: each, mcp: each });
  });

  it("under \"assigned to me only\", opportunities.* on an Opportunity Kim does not see answer not_found, and it is unchanged", async () => {
    const theirs = await deal();
    const before = await stateOf(theirs);
    const { rows } = await h.pools.admin.query<{ id: string }>("SELECT id FROM roles WHERE name = 'Assigned to me only' AND deleted_at IS NULL");
    const roleId = rows[0]?.id ?? '';
    const owner = await h.tenant(OWNER, null);
    await h.roles.assign(owner, KIM(), { roleId });
    const out: Record<string, string[]> = {};
    try {
      for (const d of driversOf('Kim')) {
        const codes: string[] = [];
        codes.push(code(await d.call('opportunities.tags.add', { recordId: theirs, tags: ['kims'] })));
        codes.push(code(await d.call('opportunities.owner.set', { recordId: theirs, ownerId: KIM() })));
        codes.push(code(await d.call('opportunities.followers.add', { recordId: theirs, userIds: [KIM()] })));
        const started = await d.call('opportunities.bulk.start', { selection: { ids: [theirs] }, action: { type: 'tags.add', tags: ['kims'] } });
        const startedSaid = started.ok ? `job of ${(started.data as { total: number }).total}` : code(started);
        codes.push(['invalid_input', 'not_found', 'job of 1'].includes(startedSaid) ? 'not taken' : startedSaid);
        await drain(h);
        out[d.surface] = codes;
      }
    } finally {
      await h.roles.assign(await h.tenant(OWNER, null), KIM(), { builtIn: 'user' });
    }
    const after = await stateOf(theirs);
    expect({ out, tagged: after.tags.includes('kims'), owner: after.owner === before.owner, followers: after.followers }).toEqual({
      out: Object.fromEntries(['rest', 'cli', 'mcp'].map((s) => [s, ['not_found', 'not_found', 'not_found', 'not taken']])),
      tagged: false,
      owner: true,
      followers: [],
    });
  });
});

function mcpOf(who: string, tools?: readonly string[]) {
  const session = h.assistant(who, { subAccount: 'Acme', ...(tools === undefined ? {} : { tools: [...tools] }) });
  let id = 0;
  const send = async (method: string, params: Record<string, unknown>): Promise<Record<string, unknown>> => {
    const token = (await session.token('mcp')) ?? '';
    const response = await h.fetch(`https://${session.host}/mcp?tools=lean`, {
      method: 'POST',
      headers: { 'content-type': 'application/json', accept: 'application/json', authorization: `Bearer ${token}` },
      body: JSON.stringify({ jsonrpc: '2.0', id: ++id, method, params }),
    });
    return (await response.json()) as Record<string, unknown>;
  };
  return {
    driver: session.driver('mcp'),
    async listed(): Promise<string[]> {
      const body = await send('tools/list', {});
      return (((body['result'] ?? {}) as { tools?: { name: string }[] }).tools ?? []).map((t) => t.name);
    },
    async searched(): Promise<string[]> {
      const names = new Set<string>();
      for (const query of ['tag an opportunity', 'untag an opportunity', 'owner of an opportunity', 'followers of an opportunity', 'change many opportunities at once', 'count opportunities a bulk change would touch', 'read a bulk change of opportunities', 'cancel a bulk change of opportunities']) {
        const body = await send('tools/call', { name: 'actions_search', arguments: { query, limit: 50 } });
        const result = (body['result'] ?? {}) as { structuredContent?: { actions?: { name: string }[] } };
        for (const a of result.structuredContent?.actions ?? []) names.add(a.name);
      }
      return [...names].sort();
    },
  };
}

const MCP_NAMES = OPPORTUNITY_TOOLS.map((t) => t.replace(/[.-]/g, '_')).sort();
const opportunityNames = (names: readonly string[]) => names.filter((n) => n.startsWith('opportunities_') && MCP_NAMES.includes(n)).sort();

describe('agent Grants, App keys and MCP offer the opportunities.* tools only to callers who may call them', () => {
  it('an agent Grant listing only the opportunities.* tools tags, owns, follows and bulk-changes Opportunities, and is refused records.* on a Contact and on an Opportunity', async () => {
    const agent = h.assistant('Sam', { subAccount: 'Acme', tools: [...OPPORTUNITY_TOOLS] }).driver('mcp');
    const id = await deal();
    const c = await person();
    const started = await agent.call('opportunities.bulk.start', { selection: { ids: [id] }, action: { type: 'tags.add', tags: ['agent-bulk'] } });
    await drain(h);
    const jobId = started.ok ? (started.data as { id: string }).id : '';
    const out = {
      'tags.add': code(await agent.call('opportunities.tags.add', { recordId: id, tags: ['agent'] })),
      'tags.remove': code(await agent.call('opportunities.tags.remove', { recordId: id, tags: ['agent'] })),
      'owner.set': code(await agent.call('opportunities.owner.set', { recordId: id, ownerId: KIM() })),
      'followers.add': code(await agent.call('opportunities.followers.add', { recordId: id, userIds: [KIM()] })),
      'followers.remove': code(await agent.call('opportunities.followers.remove', { recordId: id, userIds: [KIM()] })),
      'bulk.start': code(started),
      'bulk.preview': code(await agent.call('opportunities.bulk.preview', { selection: { ids: [id] } })),
      'bulk.get': code(await agent.call('opportunities.bulk.get', { id: jobId })),
      'records.tags.add on a Contact': code(await agent.call('records.tags.add', { recordId: c, tags: ['agent'] })),
      'records.tags.add on an Opportunity': code(await agent.call('records.tags.add', { recordId: id, tags: ['agent-records'] })),
      'records.bulk.get of its job': code(await agent.call('records.bulk.get', { id: jobId })),
    };
    const after = await stateOf(id);
    expect({ out, state: { owner: after.owner === KIM(), tags: after.tags, contactTags: (await stateOf(c)).tags } }).toEqual({
      out: {
        'tags.add': 'ok',
        'tags.remove': 'ok',
        'owner.set': 'ok',
        'followers.add': 'ok',
        'followers.remove': 'ok',
        'bulk.start': 'ok',
        'bulk.preview': 'ok',
        'bulk.get': 'ok',
        'records.tags.add on a Contact': 'forbidden',
        'records.tags.add on an Opportunity': 'forbidden',
        'records.bulk.get of its job': 'forbidden',
      },
      state: { owner: true, tags: ['agent-bulk'], contactTags: [] },
    });
  });

  it("an agent Grant listing the records.* tools covers every Record kind its sponsor may edit: it tags, owns, follows and bulk-moves an Opportunity", async () => {
    const agent = h.assistant('Sam', { subAccount: 'Acme', tools: [...RECORD_TOOLS] }).driver('mcp');
    const id = await deal();
    const codes: Record<string, string> = {};
    for (const [tool, input] of [
      ['records.tags.add', { recordId: id, tags: ['grant-records'] }],
      ['records.owner.set', { recordId: id, ownerId: KIM() }],
      ['records.followers.add', { recordId: id, userIds: [KIM()] }],
      ['records.bulk.start', { kind: 'opportunity', selection: { ids: [id] }, action: { type: 'update', field: 'stageId', value: stage(p, 'Won') } }],
    ] as const) {
      codes[tool] = code(await agent.call(tool, input));
    }
    await drain(h);
    const after = await stateOf(id);
    expect({ codes, tagged: after.tags.includes('grant-records'), owner: after.owner === KIM(), followers: after.followers, stage: after.stage === stage(p, 'Won') }).toEqual({
      codes: { 'records.tags.add': 'ok', 'records.owner.set': 'ok', 'records.followers.add': 'ok', 'records.bulk.start': 'ok' },
      tagged: true,
      owner: true,
      followers: [KIM()],
      stage: true,
    });
  });

  it('an agent Grant listing only the opportunities.* tools cannot touch a Contact through any tool, and the Contact is unchanged and unlogged', async () => {
    const agent = h.assistant('Sam', { subAccount: 'Acme', tools: [...OPPORTUNITY_TOOLS] }).driver('mcp');
    const c = await person();
    ok(await rest(h).call('records.tags.add', { recordId: c, tags: ['kept'] }), 'tagging the Contact');
    ok(await rest(h).call('records.followers.add', { recordId: c, userIds: [KIM()] }), 'Kim follows the Contact');
    const contactsJob = ok<{ id: string }>(
      await rest(h).call('records.bulk.start', { kind: 'contact', selection: { ids: [await person(), await person()] }, action: { type: 'tags.add', tags: ['contacts-slow'] }, batch: { size: 1, everyMinutes: 60 } }),
      'the Owner starts a batched Contacts job',
    );
    await drain(h);
    const before = await stateOf(c);
    const lines = await linesAbout(c);
    const taken: string[] = [];
    try {
      for (const [tool, input] of [
        ['opportunities.tags.add', { recordId: c, tags: ['agent'] }],
        ['opportunities.tags.remove', { recordId: c, tags: ['kept'] }],
        ['opportunities.owner.set', { recordId: c, ownerId: KIM() }],
        ['opportunities.followers.add', { recordId: c, userIds: [userId(h, 'Sam')] }],
        ['opportunities.followers.remove', { recordId: c, userIds: [KIM()] }],
        ['opportunities.bulk.start', { selection: { ids: [c] }, action: { type: 'delete' } }],
        ['opportunities.bulk.start', { kind: 'contact', selection: { ids: [c] }, action: { type: 'tags.add', tags: ['agent'] } }],
        ['opportunities.bulk.cancel', { id: contactsJob.id }],
        ['records.tags.add', { recordId: c, tags: ['agent'] }],
        ['records.owner.set', { recordId: c, ownerId: KIM() }],
        ['records.bulk.start', { kind: 'contact', selection: { ids: [c] }, action: { type: 'delete' } }],
        ['contacts.update', { id: c, firstName: 'Changed' }],
        ['contacts.delete', { id: c }],
      ] as const) {
        const outcome = await agent.call(tool, input);
        if (!refused(outcome) && code(outcome) !== 'invalid_input') taken.push(`${tool}: ${said(outcome)}`);
      }
      const preview = await agent.call('opportunities.bulk.preview', { selection: { ids: [c] }, withIds: true });
      if (preview.ok && (preview.data as { count: number }).count > 0) taken.push(`opportunities.bulk.preview: ${said(preview)}`);
      const read = await agent.call('opportunities.bulk.get', { id: contactsJob.id });
      if (read.ok) taken.push(`opportunities.bulk.get of a Contacts job: ${said(read)}`);
      await drain(h);
      const { rows } = await h.pools.admin.query<{ first_name: string }>('SELECT first_name FROM contacts WHERE id = $1', [c]);
      expect({ taken, unchanged: JSON.stringify(await stateOf(c)) === JSON.stringify(before), name: rows[0]?.first_name, logged: (await linesAbout(c)) - lines, job: (await jobOf(contactsJob.id)).status }).toEqual({
        taken: [],
        unchanged: true,
        name: 'Ada',
        logged: 0,
        job: 'waiting',
      });
    } finally {
      await cancelOpenJobs();
    }
  });

  it('an agent Grant listing only the records.* tools is refused every opportunities.* tool, and a Contact still takes its records.* change', async () => {
    const agent = h.assistant('Sam', { subAccount: 'Acme', tools: [...RECORD_TOOLS] }).driver('mcp');
    const id = await deal();
    const c = await person();
    const before = await stateOf(id);
    const codes: Record<string, string> = {};
    for (const [tool, input] of [
      ['opportunities.tags.add', { recordId: id, tags: ['grant-records'] }],
      ['opportunities.owner.set', { recordId: id, ownerId: KIM() }],
      ['opportunities.followers.add', { recordId: id, userIds: [KIM()] }],
      ['opportunities.bulk.start', { selection: { ids: [id] }, action: { type: 'tags.add', tags: ['grant-records'] } }],
      ['opportunities.bulk.preview', { selection: { ids: [id] } }],
    ] as const) {
      codes[tool] = code(await agent.call(tool, input));
    }
    codes['records.tags.add on a Contact'] = code(await agent.call('records.tags.add', { recordId: c, tags: ['grant-records'] }));
    await drain(h);
    expect({ codes, unchanged: JSON.stringify(await stateOf(id)) === JSON.stringify(before) }).toEqual({
      codes: {
        'opportunities.tags.add': 'forbidden',
        'opportunities.owner.set': 'forbidden',
        'opportunities.followers.add': 'forbidden',
        'opportunities.bulk.start': 'forbidden',
        'opportunities.bulk.preview': 'forbidden',
        'records.tags.add on a Contact': 'ok',
      },
      unchanged: true,
    });
  });

  it("an App key scoped to Contacts alone cannot reach opportunities.* or change an Opportunity through records.*; one scoped to Opportunities can, on REST and the CLI", async () => {
    const key = async (rights: Record<string, readonly string[]>) => {
      const made = ok<{ key: { id: string }; secret: string }>(await rest(h, OWNER, null).call('keys.create', { name: `kind ${newId().slice(-6)}`, kind: 'scoped', rights }), 'the Owner makes a key');
      return h.app({ id: made.key.id, secret: made.secret }, { subAccount: 'Acme' });
    };
    const contactsKey = await key({ contacts: ['view', 'edit'] });
    const opportunitiesKey = await key({ opportunities: ['view', 'edit'] });
    const out: Record<string, unknown> = {};
    for (const surface of ['rest', 'cli'] as const) {
      const id = await deal();
      const before = await stateOf(id);
      const d = contactsKey.driver(surface);
      const contactsCodes: Record<string, string> = {};
      for (const [tool, input] of [
        ['opportunities.tags.add', { recordId: id, tags: ['key'] }],
        ['opportunities.owner.set', { recordId: id, ownerId: KIM() }],
        ['opportunities.followers.add', { recordId: id, userIds: [KIM()] }],
        ['opportunities.bulk.start', { selection: { ids: [id] }, action: { type: 'tags.add', tags: ['key'] } }],
        ['opportunities.bulk.preview', { selection: { ids: [id] } }],
        ['records.tags.add', { recordId: id, tags: ['key'] }],
        ['records.bulk.start', { kind: 'opportunity', selection: { ids: [id] }, action: { type: 'tags.add', tags: ['key'] } }],
      ] as const) {
        const outcome = await d.call(tool, input);
        contactsCodes[tool] = refused(outcome) ? 'refused' : said(outcome);
      }
      await drain(h);
      const unchanged = JSON.stringify(await stateOf(id)) === JSON.stringify(before);
      const allowed = code(await opportunitiesKey.driver(surface).call('opportunities.tags.add', { recordId: id, tags: ['opportunities-key'] }));
      out[surface] = { contactsCodes, unchanged, allowed, tagged: (await stateOf(id)).tags.includes('opportunities-key') };
    }
    const each = {
      contactsCodes: Object.fromEntries(['opportunities.tags.add', 'opportunities.owner.set', 'opportunities.followers.add', 'opportunities.bulk.start', 'opportunities.bulk.preview', 'records.tags.add', 'records.bulk.start'].map((t) => [t, 'refused'])),
      unchanged: true,
      allowed: 'ok',
      tagged: true,
    };
    expect(out).toEqual({ rest: each, cli: each });
  });

  it("MCP's actions_search offers the opportunities.* tools only to callers who may call them, and tools/list drops records_tags_add for a Grant of opportunities.* alone", async () => {
    const full = await asRole(h, 'Sam', OPPORTUNITIES_ONLY, async () => opportunityNames(await mcpOf('Sam').searched()));
    const contactsOnly = await asRole(h, 'Sam', CONTACTS_ONLY, async () => opportunityNames(await mcpOf('Sam').searched()));
    const recordsGrant = opportunityNames(await mcpOf('Sam', RECORD_TOOLS).searched());
    const opportunitiesGrant = mcpOf('Sam', OPPORTUNITY_TOOLS);
    const everything = mcpOf('Sam');
    expect({
      'Opportunities Role': full,
      'Contacts Role': contactsOnly,
      'records.* Grant': recordsGrant,
      'opportunities.* Grant': opportunityNames(await opportunitiesGrant.searched()),
      'tools/list, opportunities.* Grant, records_tags_add': (await opportunitiesGrant.listed()).includes('records_tags_add'),
      'tools/list, every tool, records_tags_add': (await everything.listed()).includes('records_tags_add'),
    }).toEqual({
      'Opportunities Role': MCP_NAMES,
      'Contacts Role': [],
      'records.* Grant': [],
      'opportunities.* Grant': MCP_NAMES,
      'tools/list, opportunities.* Grant, records_tags_add': false,
      'tools/list, every tool, records_tags_add': true,
    });
  });
});

describe('a bulk job started through opportunities.bulk.start', () => {
  it("keeps its tool: its later batches run for a starter with only view in Contacts, stop with the rest failed once the starter loses the Opportunities edit right, and its entries name it and undo only for a caller with that right", async () => {
    const ids = await deals(4);
    try {
      const id = await asRole(h, 'Sam', OPPORTUNITIES_ONLY, async () => {
        const started = ok<{ id: string }>(
          await rest(h, 'Sam').call('opportunities.bulk.start', { selection: { ids }, action: { type: 'tags.add', tags: ['batched'] }, batch: { size: 1, everyMinutes: 1 } }),
          'Sam starts a batched job',
        );
        await drain(h);
        await dueNow(h, started.id);
        await drain(h);
        return started.id;
      });
      const second = await jobOf(id);
      const stored = (await h.pools.admin.query<{ started_with: string | null }>('SELECT started_with FROM bulk_jobs WHERE id = $1', [id])).rows[0]?.started_with;
      await asRole(h, 'Sam', { rights: { contacts: STAFF_ACTIONS, opportunities: ['view'] } }, async () => {
        await dueNow(h, id);
        await drain(h);
      });
      const end = await jobOf(id);
      const tagged = (await statesOf(ids)).map((s) => s.tags.includes('batched'));
      const failed = (end.results ?? []).filter((r) => r.outcome === 'failed');
      const actions = (await h.pools.admin.query<{ action: string }>("SELECT DISTINCT e.action FROM activity_log e JOIN activity_log_lines l ON l.account_id = e.account_id AND l.entry_id = e.id WHERE l.record_id = ANY ($1::uuid[]) AND e.action LIKE '%.bulk.%'", [ids])).rows.map((r) => r.action);
      const first = ids.find((_, i) => tagged[i]) ?? '';
      const entry = await entryOf(h, 'opportunities.bulk.start', first);
      const contactsOnly = await asRole(h, 'Kim', CONTACTS_ONLY, async () => code(await rest(h, 'Kim').call('activity-log.undo', { entryId: entry })));
      const stillTagged = (await stateOf(first)).tags.includes('batched');
      const both = await asRole(h, 'Kim', BOTH, async () => code(await rest(h, 'Kim').call('activity-log.undo', { entryId: entry })));
      expect({
        startedWith: stored,
        doneAfterTwoBatches: second.done,
        status: end.status,
        settled: end.done + end.failed + end.notStarted === 4 && end.failed >= 1,
        taggedMatchesDone: tagged.filter(Boolean).length === end.done,
        failedUntagged: failed.every((r) => !(tagged[ids.indexOf(r.recordId)] ?? true)),
        failedSayWhy: failed.every((r) => (r.reason ?? '') !== ''),
        entriesName: actions,
        contactsOnlyUndo: contactsOnly === 'forbidden' || contactsOnly === 'not_found' ? 'refused' : contactsOnly,
        stillTaggedAfterRefusal: stillTagged,
        bothUndo: both,
        untaggedAfterUndo: !(await stateOf(first)).tags.includes('batched'),
      }).toEqual({
        startedWith: 'opportunities.bulk.start',
        doneAfterTwoBatches: 2,
        status: 'finished',
        settled: true,
        taggedMatchesDone: true,
        failedUntagged: true,
        failedSayWhy: true,
        entriesName: ['opportunities.bulk.start'],
        contactsOnlyUndo: 'refused',
        stillTaggedAfterRefusal: true,
        bothUndo: 'ok',
        untaggedAfterUndo: true,
      });
    } finally {
      await cancelOpenJobs();
    }
  });

  it("regression: a batched job whose starter loses the Opportunities edit right ends finished with Records beyond that batch left not started instead of failed", async () => {
    const ids = await deals(4);
    try {
      const id = await asRole(h, 'Sam', OPPORTUNITIES_ONLY, async () => {
        const started = ok<{ id: string }>(
          await rest(h, 'Sam').call('opportunities.bulk.start', { selection: { ids }, action: { type: 'tags.add', tags: ['cut-short'] }, batch: { size: 1, everyMinutes: 60 } }),
          'Sam starts a batched job',
        );
        await drain(h);
        return started.id;
      });
      await asRole(h, 'Sam', { rights: { contacts: STAFF_ACTIONS, opportunities: ['view'] } }, async () => {
        await dueNow(h, id);
        await drain(h);
      });
      const end = await jobOf(id);
      const failed = (end.results ?? []).filter((r) => r.outcome === 'failed');
      const tagged = await statesOf(ids);
      expect({
        status: end.status,
        done: end.done,
        failed: end.failed,
        notStarted: end.notStarted,
        failedSayWhy: failed.length === 3 && failed.every((r) => (r.reason ?? '').trim() !== ''),
        failedUntagged: failed.every((r) => !(tagged[ids.indexOf(r.recordId)]?.tags.includes('cut-short') ?? true)),
      }).toEqual({ status: 'finished', done: 1, failed: 3, notStarted: 0, failedSayWhy: true, failedUntagged: true });
    } finally {
      await cancelOpenJobs();
    }
  });

  it("a Connected assistant's batched job on a Grant listing only opportunities.* runs its later batches", async () => {
    const ids = await deals(3);
    try {
      const agent = h.assistant('Sam', { subAccount: 'Acme', tools: [...OPPORTUNITY_TOOLS] }).driver('mcp');
      const started = ok<{ id: string }>(
        await agent.call('opportunities.bulk.start', { selection: { ids }, action: { type: 'tags.add', tags: ['agent-batched'] }, batch: { size: 1, everyMinutes: 60 } }),
        'the assistant starts a batched job',
      );
      await drain(h);
      await dueNow(h, started.id);
      await drain(h);
      const j = await jobOf(started.id);
      expect({ done: j.done, failed: j.failed, tagged: (await statesOf(ids)).filter((s) => s.tags.includes('agent-batched')).length }).toEqual({ done: 2, failed: 0, tagged: 2 });
    } finally {
      await cancelOpenJobs();
    }
  });

  it("a Connected assistant's bulk delete of 21 Opportunities chosen by id through opportunities.bulk.start asks a person, and once approved deletes them", async () => {
    const ids = await deals(21);
    const agent = h.assistant('Sam', { subAccount: 'Acme', tools: [...OPPORTUNITY_TOOLS] }).driver('mcp');
    const input = { selection: { ids }, action: { type: 'delete' } };
    const asked = await agent.call('opportunities.bulk.start', input);
    const stillLive = (await statesOf(ids)).every((s) => !s.deleted);
    const approvalId = asked.ok ? '' : (asked.error.approval?.id ?? '');
    if (approvalId !== '') ok(await rest(h, ADMIN).call('approvals.decide', { id: approvalId, decision: 'approve' }), 'approving');
    const again = approvalId === '' ? asked : await agent.call('opportunities.bulk.start', input, { approvalId });
    await drain(h);
    expect({ asked: code(asked), stillLive, again: code(again), deleted: (await statesOf(ids)).filter((s) => s.deleted).length }).toEqual({ asked: 'approval_required', stillLive: true, again: 'ok', deleted: 21 });
  });

  async function filteredDelete(tool: 'opportunities.bulk.start' | 'records.bulk.start', make: () => Promise<string>): Promise<Record<string, unknown>> {
    const tag = `cull-${newId().slice(-6)}`;
    const first: string[] = [];
    for (let i = 0; i < 21; i++) first.push(await make());
    for (const id of first) ok(await rest(h).call('records.tags.add', { recordId: id, tags: [tag] }), 'tagging');
    const agent = h.assistant('Sam', { subAccount: 'Acme', tools: [tool] }).driver('mcp');
    const input = { ...(tool === 'records.bulk.start' ? { kind: 'contact' } : {}), selection: { filter: { field: 'tags', op: 'is', value: tag } }, action: { type: 'delete' } };
    const asked = await agent.call(tool, input);
    const approvalId = asked.ok ? '' : (asked.error.approval?.id ?? '');
    const request = approvalId === '' ? null : ok<{ selection: { count: number } | null }>(await rest(h, ADMIN).call('approvals.get', { id: approvalId }), 'the Admin reads the request');
    const late: string[] = [];
    for (let i = 0; i < 3; i++) late.push(await make());
    for (const id of late) ok(await rest(h).call('records.tags.add', { recordId: id, tags: [tag] }), 'tagging late');
    if (approvalId !== '') ok(await rest(h, ADMIN).call('approvals.decide', { id: approvalId, decision: 'approve' }), 'approving');
    const again = approvalId === '' ? asked : await agent.call(tool, input, { approvalId });
    await drain(h);
    return {
      asked: code(asked),
      shown: request?.selection?.count ?? null,
      again: code(again),
      total: again.ok ? (again.data as { total: number }).total : null,
      firstDeleted: (await statesOf(first)).filter((s) => s.deleted).length,
      lateLive: (await statesOf(late)).filter((s) => !s.deleted).length,
    };
  }

  it("control: a Connected assistant's bulk delete of 21 Contacts chosen by a filter through records.bulk.start names its 21 to the approver and deletes exactly those", async () => {
    expect(await filteredDelete('records.bulk.start', person)).toEqual({ asked: 'approval_required', shown: 21, again: 'ok', total: 21, firstDeleted: 21, lateLive: 3 });
  });

  it("a Connected assistant's bulk delete of 21 Opportunities chosen by a filter through opportunities.bulk.start asks a person", async () => {
    const result = await filteredDelete('opportunities.bulk.start', deal);
    expect({ asked: result['asked'], again: result['again'] }).toEqual({ asked: 'approval_required', again: 'ok' });
  });

  it("regression: an agent's filtered bulk delete through opportunities.bulk.start keeps no snapshot: the approver sees no Records and the approved call deletes Opportunities that matched only after it asked", async () => {
    expect(await filteredDelete('opportunities.bulk.start', deal)).toEqual({ asked: 'approval_required', shown: 21, again: 'ok', total: 21, firstDeleted: 21, lateLive: 3 });
  });
});

describe("another Sub-account's Opportunities and jobs", () => {
  it("none of the opportunities.* tools reaches Acme's Opportunity or job from Birch, on REST, the CLI and MCP, and nothing is written in Acme", async () => {
    const id = await deal();
    ok(await rest(h).call('opportunities.owner.set', { recordId: id, ownerId: KIM() }), 'Acme gives it to Kim');
    ok(await rest(h).call('opportunities.followers.add', { recordId: id, userIds: [KIM()] }), 'Kim follows it');
    ok(await rest(h).call('opportunities.tags.add', { recordId: id, tags: ['acme'] }), 'Acme tags it');
    const job = ok<{ id: string }>(await rest(h).call('opportunities.bulk.start', { selection: { ids: [id] }, action: { type: 'tags.add', tags: ['acme-job'] } }), "Acme's job");
    await drain(h);
    const before = await stateOf(id);
    const entries = await entriesIn('Acme');
    const birchUser = h.world.user('Birch Admin').id;
    const out: Record<string, string[]> = {};
    for (const d of driversOf('Birch Admin', undefined, 'Birch')) {
      const taken: string[] = [];
      for (const [tool, input] of [
        ['opportunities.tags.add', { recordId: id, tags: ['birch'] }],
        ['opportunities.tags.remove', { recordId: id, tags: ['acme'] }],
        ['opportunities.owner.set', { recordId: id, ownerId: birchUser }],
        ['opportunities.followers.add', { recordId: id, userIds: [birchUser] }],
        ['opportunities.followers.remove', { recordId: id, userIds: [KIM()] }],
        ['opportunities.bulk.start', { selection: { ids: [id] }, action: { type: 'delete' } }],
        ['opportunities.bulk.get', { id: job.id, results: true }],
      ] as const) {
        const outcome = await d.call(tool, input);
        if (code(outcome) !== 'not_found' && code(outcome) !== 'invalid_input') taken.push(`${tool}: ${said(outcome)}`);
      }
      const preview = await d.call('opportunities.bulk.preview', { selection: { ids: [id] }, withIds: true });
      if (preview.ok && (preview.data as { count: number }).count > 0) taken.push(`opportunities.bulk.preview: ${said(preview)}`);
      await drain(h);
      out[d.surface] = taken;
    }
    expect({ out, unchanged: JSON.stringify(await stateOf(id)) === JSON.stringify(before), entries: (await entriesIn('Acme')) - entries }).toEqual({ out: { rest: [], cli: [], mcp: [] }, unchanged: true, entries: 0 });
  });
});

async function entriesAbout(id: string): Promise<{ action: string; reason: string | null }[]> {
  const { rows } = await h.pools.admin.query<{ action: string; reason: string | null }>(
    `SELECT e.action, e.reason FROM activity_log e
      WHERE e.action <> 'opportunities.create' AND EXISTS (SELECT 1 FROM activity_log_lines l WHERE l.account_id = e.account_id AND l.entry_id = e.id AND l.record_id = $1)
      ORDER BY e.at, e.id`,
    [id],
  );
  return rows;
}

describe('the entries a wrapped call writes, and who may undo a records.* change of an Opportunity', () => {
  it('an opportunities.* call that runs records.* inside itself writes one entry naming the opportunities.* tool, its reason naming the inner one; a bulk job started through it names it on its start and on each batch', async () => {
    const owner = rest(h);
    const tagged = await deal();
    const owned = await deal();
    const moved = await deal();
    ok(await owner.call('opportunities.tags.add', { recordId: tagged, tags: ['named'] }), 'tagging');
    ok(await owner.call('opportunities.owner.set', { recordId: owned, ownerId: KIM() }), 'giving it to Kim');
    const job = ok<{ id: string }>(await owner.call('opportunities.bulk.start', { selection: { ids: [moved] }, action: { type: 'update', field: 'stageId', value: stage(p, 'Won') } }), 'a bulk move');
    await drain(h);
    const actions = (rows: { action: string }[]) => rows.map((r) => r.action);
    const tagEntries = await entriesAbout(tagged);
    const ownerEntries = await entriesAbout(owned);
    expect({
      tags: actions(tagEntries),
      tagsReasonNamesInner: tagEntries.every((r) => /records\.tags\.add/.test(r.reason ?? '')),
      owner: actions(ownerEntries),
      ownerReasonNamesInner: ownerEntries.every((r) => /records\.owner\.set/.test(r.reason ?? '')),
      batch: actions(await entriesAbout(moved)),
      start: actions(await entriesAbout(job.id)),
    }, JSON.stringify({ tagEntries, ownerEntries })).toEqual({
      tags: ['opportunities.tags.add'],
      tagsReasonNamesInner: true,
      owner: ['opportunities.owner.set'],
      ownerReasonNamesInner: true,
      batch: ['opportunities.bulk.start'],
      start: ['opportunities.bulk.start'],
    });
  });

  type RecordsChange = 'records.tags.add' | 'records.owner.set' | 'records.bulk.start stage' | 'records.bulk.start status' | 'records.bulk.start value' | 'records.bulk.start tags';

  async function undoRecordsChanges(changes: readonly RecordsChange[], approve: boolean): Promise<Record<string, unknown>> {
    const out: Record<string, unknown> = {};
    const make: Record<RecordsChange, (id: string) => Promise<string>> = {
      'records.tags.add': async (id) => {
        ok(await rest(h).call('records.tags.add', { recordId: id, tags: ['owners'] }), 'the Owner tags through records.*');
        return entryOf(h, 'records.tags.add', id);
      },
      'records.owner.set': async (id) => {
        ok(await rest(h).call('records.owner.set', { recordId: id, ownerId: KIM() }), 'the Owner owns through records.*');
        return entryOf(h, 'records.owner.set', id);
      },
      'records.bulk.start stage': async (id) => {
        ok(await rest(h).call('records.bulk.start', { kind: 'opportunity', selection: { ids: [id] }, action: { type: 'update', field: 'stageId', value: stage(p, 'Won') } }), 'the Owner moves through records.*');
        await drain(h);
        return entryOf(h, 'records.bulk.start', id);
      },
      'records.bulk.start status': async (id) => {
        ok(await rest(h).call('records.bulk.start', { kind: 'opportunity', selection: { ids: [id] }, action: { type: 'update', field: 'status', value: { status: 'won' } } }), 'the Owner wins through records.*');
        await drain(h);
        return entryOf(h, 'records.bulk.start', id);
      },
      'records.bulk.start value': async (id) => {
        ok(await rest(h).call('records.bulk.start', { kind: 'opportunity', selection: { ids: [id] }, action: { type: 'update', field: 'value', value: { amountMicros: 9_000_000 } } }), 'the Owner revalues through records.*');
        await drain(h);
        return entryOf(h, 'records.bulk.start', id);
      },
      'records.bulk.start tags': async (id) => {
        ok(await rest(h).call('records.bulk.start', { kind: 'opportunity', selection: { ids: [id] }, action: { type: 'tags.add', tags: ['owners-bulk'] } }), 'the Owner tags in bulk through records.*');
        await drain(h);
        return entryOf(h, 'records.bulk.start', id);
      },
    };
    for (const [label, spec] of [
      ['no Opportunities rights', CONTACTS_ONLY],
      ['Opportunities view', { rights: { contacts: STAFF_ACTIONS, opportunities: ['view'] } }],
    ] as const) {
      for (const index of [0, 1, 2]) {
        const made: [RecordsChange, string, string][] = [];
        for (const change of changes) {
          const id = await deal();
          made.push([change, id, await make[change](id)]);
        }
        const ids = made.map(([, id]) => id);
        const before = await statesOf(ids);
        const result = await asRole(h, 'Sam', spec, async () => {
          const d = driversOf('Sam')[index] as Driver;
          const codes: Record<string, string> = {};
          for (const [change, , entryId] of made) {
            const outcome = approve ? await undo(d, entryId) : await d.call('activity-log.undo', { entryId });
            codes[change] = refused(outcome) ? 'refused' : said(outcome);
          }
          return { surface: d.surface, codes };
        });
        out[`${label} ${result.surface}`] = { ...result.codes, unchanged: JSON.stringify(await statesOf(ids)) === JSON.stringify(before) };
      }
    }
    return out;
  }

  const everyCaller = (each: Record<string, unknown>) => Object.fromEntries(['no Opportunities rights', 'Opportunities view'].flatMap((label) => ['rest', 'cli', 'mcp'].map((s) => [`${label} ${s}`, each])));

  it('a Role with every Contacts right and Opportunities view or none cannot undo a records.tags.add, records.owner.set or bulk tags records.bulk.start entry made on an Opportunity, on REST, the CLI and MCP', async () => {
    expect(await undoRecordsChanges(['records.tags.add', 'records.owner.set', 'records.bulk.start tags'], true)).toEqual(
      everyCaller({ 'records.tags.add': 'refused', 'records.owner.set': 'refused', 'records.bulk.start tags': 'refused', unchanged: true }),
    );
  });

  it("regression: a Role with every Contacts right and Opportunities view or none undoes a records.bulk.start job entry that moved Opportunities' stage (or set their status or value), on REST, the CLI and MCP", async () => {
    expect(await undoRecordsChanges(['records.bulk.start stage', 'records.bulk.start status', 'records.bulk.start value'], true)).toEqual(
      everyCaller({ 'records.bulk.start stage': 'refused', 'records.bulk.start status': 'refused', 'records.bulk.start value': 'refused', unchanged: true }),
    );
  });
});

describe('opportunities.bulk.start against records.bulk.start on Opportunities, for an agent', () => {
  const direct = (input: Record<string, unknown>) => ({ kind: 'opportunity', ...input });

  async function replay(tool: 'opportunities.bulk.start' | 'records.bulk.start'): Promise<Record<string, unknown>> {
    const agent = h.assistant('Sam', { subAccount: 'Acme' }).driver('mcp');
    const ids = await deals(2);
    const wrap = (input: Record<string, unknown>) => (tool === 'records.bulk.start' ? direct(input) : input);
    const operationId = newId();
    const first = await agent.call(tool, wrap({ selection: { ids }, action: { type: 'tags.add', tags: ['replayed'] } }), { operationId });
    const second = await agent.call(tool, wrap({ selection: { ids }, action: { type: 'tags.add', tags: ['replayed'] } }), { operationId });
    const other = await agent.call(tool, wrap({ selection: { ids }, action: { type: 'tags.add', tags: ['other-input'] } }), { operationId });
    await drain(h);
    const jobs = await h.pools.admin.query<{ n: string }>('SELECT count(DISTINCT job_id) AS n FROM bulk_job_items WHERE record_id = ANY ($1::uuid[])', [ids]);
    const idOf = (o: Outcome) => (o.ok ? (o.data as { id: string }).id : said(o));
    return {
      first: code(first),
      sameJob: first.ok && idOf(first) === idOf(second),
      jobs: Number(jobs.rows[0]?.n ?? 0),
      otherInput: code(other),
      otherTagged: (await statesOf(ids)).some((s) => s.tags.includes('other-input')),
    };
  }

  async function askedDelete(tool: 'opportunities.bulk.start' | 'records.bulk.start'): Promise<Record<string, unknown>> {
    const agent = h.assistant('Sam', { subAccount: 'Acme' }).driver('mcp');
    const ids = await deals(21);
    const input = { selection: { ids }, action: { type: 'delete' } };
    const asked = await agent.call(tool, tool === 'records.bulk.start' ? direct(input) : input);
    const approval = asked.ok ? null : (asked.error.approval ?? null);
    const request = approval === null ? null : ok<{ amount: unknown; selection: { count: number } | null }>(await rest(h, ADMIN).call('approvals.get', { id: approval.id }), 'reading the request');
    if (approval !== null) ok(await rest(h, ADMIN).call('approvals.decide', { id: approval.id, decision: 'reject' }), 'declining');
    return { asked: code(asked), kind: (approval as { kind?: string } | null)?.kind ?? null, amount: request?.amount ?? null, shown: request?.selection?.count ?? null, live: (await statesOf(ids)).every((s) => !s.deleted) };
  }

  it('an operation id replayed answers the one job, and the same id with another input is refused, as for records.bulk.start', async () => {
    const wrapped = await replay('opportunities.bulk.start');
    const plain = await replay('records.bulk.start');
    expect({ wrapped, plain }).toEqual({ wrapped: plain, plain });
    expect(wrapped).toMatchObject({ first: 'ok', sameJob: true, jobs: 1, otherTagged: false });
    expect(wrapped['otherInput']).not.toBe('ok');
  });

  it('a bulk delete of 21 asks a person with the same kind, cost and Records as records.bulk.start, and a declined request deletes nothing', async () => {
    const wrapped = await askedDelete('opportunities.bulk.start');
    const plain = await askedDelete('records.bulk.start');
    expect({ wrapped, plain }).toEqual({ wrapped: plain, plain });
    expect(wrapped).toMatchObject({ asked: 'approval_required', shown: 21, live: true });
  });
});
