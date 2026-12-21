// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { randomUUID } from 'node:crypto';
import { newId, type TenantContext } from '@mados/shared';
import pg from 'pg';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import type { Harness, Outcome } from '../src/index.ts';
import { holdWrite, type HeldWrite } from '../src/hold.ts';
import { deadlocksAtStart, settledDeadlocks as deadlocksSettled } from './attack-deadlocks.ts';
import { entryOf } from './attack-records.ts';
import { withAutoLink } from './attack-companies.ts';
import { bootConversations, code, connectNumber, ok, phone, rest, said } from './attack-conversations.ts';

const LONG = 8 * 60_000;
const TAG = newId().slice(-5).toLowerCase();
const OWNER = 'Owner of Harbor';
const ADMIN = 'Acme Admin';
const MISSING = '0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b';

const tally = { calls: 0, refused: {} as Record<string, number>, natural: {} as Record<string, string> };

let h: Harness;
beforeAll(async () => {
  h = await bootConversations();
}, 10 * 60_000);
afterAll(async () => {
  if (h) tally.natural['deadlocks broken in the whole file'] = String(await deadlocks());
  console.log(`HOLDS-ORDER ${JSON.stringify(tally)}`);
  await h?.close();
});

const pause = (ms: number) => new Promise<void>((resolve) => setTimeout(resolve, ms));
type Send = () => Promise<Outcome>;
const as = (who: string) => rest(h, who);
const send = (who: string, tool: string, input: Record<string, unknown>): Send => () => as(who).call(tool, input);

const PATIENTS: readonly [string, string][] = [
  ['Rosa', 'Delgado'],
  ['Marcus', 'Bell'],
  ['Elena', 'Sokolova'],
  ['Priya', 'Natarajan'],
  ['Tom', 'Fischer'],
  ['Hannah', 'Okafor'],
  ['Luis', 'Moreno'],
  ['Grace', 'Whitfield'],
  ['Omar', 'Haddad'],
  ['Ingrid', 'Larsen'],
];
const FIRMS = ['Marlow Estates', 'Quayside Property', 'Northgate Lettings', 'Alder Finch Homes', 'Riverbank Holdings', 'Copperfield Residential'];

let met = 0;
let firms = 0;

interface Patient {
  id: string;
  email: string;
  phone: string;
}

async function patient(domain = 'baysidedental.example'): Promise<Patient> {
  const n = met++;
  const [firstName, lastName] = PATIENTS[n % PATIENTS.length] ?? ['Rosa', 'Delgado'];
  const email = `${firstName}.${lastName}.${TAG}${n}@${domain}`.toLowerCase();
  const number = phone();
  const made = ok<{ id: string }>(await as(OWNER).call('contacts.create', { firstName, lastName, email, phone: number }), `adding ${firstName} ${lastName}`);
  return { id: made.id, email, phone: number };
}

function landlordDomain(): string {
  const n = firms++;
  const name = (FIRMS[n % FIRMS.length] ?? 'Marlow Estates').toLowerCase().replace(/[^a-z]+/g, '');
  return `${name}-${TAG}${n}.example`;
}

async function company(domain?: string): Promise<string> {
  const n = firms++;
  const name = `${FIRMS[n % FIRMS.length] ?? 'Marlow Estates'} ${TAG}${n}`;
  return ok<{ id: string }>(await as(OWNER).call('companies.create', { name, ...(domain === undefined ? {} : { domain }) }), `adding the company ${name}`).id;
}

async function companyPreview(keepId: string, mergeId: string): Promise<string> {
  return ok<{ id: string }>(await as(OWNER).call('companies.merge.preview', { keepId, mergeId }), 'previewing the company merge').id;
}

const merge = (keepId: string, mergeId: string): Send => send(OWNER, 'contacts.merge.apply', { keepId, mergeId });
const trash = (id: string): Send => send(OWNER, 'contacts.delete', { id });

async function burst(sends: readonly Send[], after: readonly number[] = []): Promise<Outcome[]> {
  tally.calls += sends.length;
  const out = await Promise.all(sends.map((s, i) => ((after[i] ?? 0) > 0 ? pause(after[i] ?? 0).then(s) : s())));
  for (const o of out) {
    expect(code(o), said(o)).not.toBe('internal');
    expect(code(o), `a caller is told to try again: ${said(o)}`).not.toBe('operation_in_progress');
    if (!o.ok) tally.refused[o.error.code] = (tally.refused[o.error.code] ?? 0) + 1;
  }
  return out;
}

const OFFSETS: readonly (readonly [number, number])[] = [
  [0, 0],
  [0, 12],
  [12, 0],
  [0, 4],
  [4, 0],
  [0, 25],
];
const offsets = (round: number): readonly number[] => OFFSETS[round % OFFSETS.length] ?? [0, 0];

async function lockWaits(): Promise<number> {
  return Number(
    (
      await h.pools.admin.query<{ n: number }>(
        `SELECT count(*)::int AS n FROM pg_stat_activity WHERE datname = current_database() AND wait_event_type = 'Lock' AND wait_event IS DISTINCT FROM 'advisory'`,
      )
    ).rows[0]?.n ?? 0,
  );
}

async function advisoryWaits(): Promise<number> {
  return Number(
    (
      await h.pools.admin.query<{ n: number }>(
        `SELECT count(*)::int AS n FROM pg_locks l JOIN pg_database d ON d.oid = l.database WHERE d.datname = current_database() AND l.locktype = 'advisory' AND NOT l.granted AND l.objsubid = 1`,
      )
    ).rows[0]?.n ?? 0,
  );
}

async function reach(count: () => Promise<number>, n: number, ms = 20_000): Promise<boolean> {
  const until = Date.now() + ms;
  while (Date.now() < until) {
    if ((await count()) >= n) return true;
    await pause(20);
  }
  return false;
}

async function deadlocks(): Promise<number> {
  return deadlocksAtStart(h);
}

async function deadlocksSince(before: number): Promise<number> {
  return (await deadlocksSettled(h)) - before;
}

interface Met {
  first: Outcome;
  second: Outcome;
  waited: boolean;
}

async function parked(at: { table: string; match: Record<string, unknown> }, first: Send, second: Send): Promise<Met> {
  const held = await holdWrite(h, at.table, at.match);
  let one: Promise<Outcome>;
  let two: Promise<Outcome>;
  let waited = false;
  try {
    one = first();
    await held.reached('the first call');
    const answered = { yet: false };
    two = second();
    const done = () => {
      answered.yet = true;
    };
    void two.then(done, done);
    const until = Date.now() + 20_000;
    while (!answered.yet && Date.now() < until) {
      if ((await lockWaits()) > 0) {
        waited = !answered.yet;
        break;
      }
      await pause(20);
    }
  } finally {
    await held.release();
  }
  tally.calls += 2;
  const out = { first: await one, second: await two, waited };
  for (const o of [out.first, out.second]) expect(code(o), said(o)).not.toBe('internal');
  return out;
}

async function adminClient(): Promise<pg.Client> {
  const client = new pg.Client({ connectionString: h.database.admin, application_name: 'e2e-holds-order' });
  client.on('error', () => undefined);
  await client.connect();
  return client;
}

async function trashed(id: string): Promise<boolean> {
  return (await h.pools.admin.query<{ deleted_at: Date | null }>('SELECT deleted_at FROM records WHERE id = $1', [id])).rows[0]?.deleted_at != null;
}

type OnContact = 'tickets' | 'messages' | 'review_requests' | 'membership_members' | 'membership_links' | 'membership_entitlements' | 'review_feedback';

async function rowsOn(table: OnContact, contactId: string): Promise<number> {
  return Number((await h.pools.admin.query<{ n: number }>(`SELECT count(*)::int AS n FROM ${table} WHERE contact_id = $1`, [contactId])).rows[0]?.n ?? 0);
}

interface TicketRow {
  contactId: string;
  trashed: boolean;
}

async function ticketsOf(conversationId: string): Promise<TicketRow[]> {
  const { rows } = await h.pools.admin.query<{ contact_id: string; deleted_at: Date | null }>(
    'SELECT t.contact_id, r.deleted_at FROM tickets t JOIN records r ON r.sub_account_id = t.sub_account_id AND r.id = t.id WHERE t.conversation_id = $1 ORDER BY t.id',
    [conversationId],
  );
  return rows.map((r) => ({ contactId: r.contact_id, trashed: r.deleted_at !== null }));
}

async function conversationRow(id: string): Promise<{ contactId: string; trashed: boolean }> {
  const row = (await h.pools.admin.query<{ contact_id: string; deleted_at: Date | null }>('SELECT contact_id, deleted_at FROM conversations WHERE id = $1', [id])).rows[0];
  if (!row) throw new Error(`no conversation ${id}`);
  return { contactId: row.contact_id, trashed: row.deleted_at !== null };
}

async function callEntries(callId: string): Promise<string[]> {
  return (await h.pools.admin.query<{ contact_id: string }>("SELECT contact_id FROM messages WHERE call ->> 'callId' = $1 AND deleted_at IS NULL", [callId])).rows.map((r) => r.contact_id);
}

async function callIn(p: Patient): Promise<string> {
  const entry = ok<{ conversationId: string }>(
    await as(ADMIN).call('conversations.calls.add', { contactId: p.id, from: p.phone, to: '+12025550100', call: { callId: newId(), direction: 'inbound', result: 'answered' } }),
    'putting the call in the conversation',
  );
  return entry.conversationId;
}

const callAdd = (p: Patient, callId: string = newId()): Record<string, unknown> => ({
  contactId: p.id,
  from: p.phone,
  to: '+12025550100',
  call: { callId, direction: 'inbound', result: 'missed' },
});

const ticket = (conversationId: string, links: { kind: string; id: string }[] = []): Send => send(ADMIN, 'tickets.create', { conversationId, ...(links.length ? { links } : {}) });

describe('tickets.create against a merge or a move to the trash of the conversation’s Contact', () => {
  it('fired at once, over rounds: the merge applies; the Ticket is on the kept Contact with the conversation; nothing on the merged Contact; no deadlock broken', async () => {
    const before = await deadlocks();
    const seen: string[] = [];
    for (let round = 0; round < 6; round++) {
      const keep = await patient();
      const merged = await patient();
      const conversation = await callIn(merged);
      const [a = 0, b = 0] = offsets(round);
      const [applied, opened] = (await burst([merge(keep.id, merged.id), ticket(conversation)], [a, b])) as [Outcome, Outcome];
      expect(code(applied), said(applied)).toBe('ok');
      expect(['ok', 'not_found'], said(opened)).toContain(code(opened));
      seen.push(code(opened));
      expect({ round, conversation: await conversationRow(conversation), tickets: (await ticketsOf(conversation)).map((t) => t.contactId), onMerged: await rowsOn('tickets', merged.id) }).toEqual({
        round,
        conversation: { contactId: keep.id, trashed: false },
        tickets: opened.ok ? [keep.id] : [],
        onMerged: 0,
      });
    }
    tally.natural['tickets.create against a merge'] = JSON.stringify(seen);
    expect({ deadlocks: await deadlocksSince(before) }).toEqual({ deadlocks: 0 });
  }, LONG);

  it('fired at once with a trash move, over rounds: the Ticket is refused (not_found), or left as when it opens just before the trash move', async () => {
    const first = await patient();
    const firstConversation = await callIn(first);
    ok(await ticket(firstConversation)(), 'opening a Ticket');
    ok(await trash(first.id)(), 'moving the Contact to the trash');
    const shape = async (conversation: string, contactId: string) => ({
      conversation: { trashed: (await conversationRow(conversation)).trashed },
      tickets: (await ticketsOf(conversation)).map((t) => ({ onTheContact: t.contactId === contactId, trashed: t.trashed })),
    });
    const after = await shape(firstConversation, first.id);
    tally.natural['a Ticket, then its Contact to the trash'] = JSON.stringify(after);
    const before = await deadlocks();
    const seen: string[] = [];
    for (let round = 0; round < 6; round++) {
      const p = await patient();
      const conversation = await callIn(p);
      const [a = 0, b = 0] = offsets(round);
      const [gone, made] = (await burst([trash(p.id), ticket(conversation)], [a, b])) as [Outcome, Outcome];
      expect(code(gone), said(gone)).toBe('ok');
      expect(['ok', 'not_found'], said(made)).toContain(code(made));
      seen.push(code(made));
      expect({ round, ...(await shape(conversation, p.id)) }).toEqual({ round, conversation: after.conversation, tickets: made.ok ? after.tickets : [] });
    }
    tally.natural['tickets.create against a trash move'] = JSON.stringify(seen);
    expect({ deadlocks: await deadlocksSince(before) }).toEqual({ deadlocks: 0 });
  }, LONG);

  it('fired at once with a link to the conversation’s own Contact, or to one of its Opportunities (the Contact locked, not held): on the kept Contact, no deadlock broken', async () => {
    const pipeline = ok<{ id: string; stages: { id: string }[] }>(
      await as(OWNER).call('pipelines.create', { name: `Treatment plans ${TAG}`, stages: [{ name: 'Consultation' }, { name: 'Plan agreed' }] }),
      'making the treatment pipeline',
    );
    const stageId = pipeline.stages[0]?.id ?? '';
    const before = await deadlocks();
    const seen: string[] = [];
    for (let round = 0; round < 6; round++) {
      const keep = await patient();
      const merged = await patient();
      const conversation = await callIn(merged);
      const plan = ok<{ id: string }>(
        await as(OWNER).call('opportunities.create', { name: `Implant plan ${TAG}${round}`, pipelineId: pipeline.id, stageId, contactId: merged.id }),
        'opening the treatment plan',
      ).id;
      const links = round % 2 === 0 ? [{ kind: 'contact', id: merged.id }] : [{ kind: 'opportunity', id: plan }];
      const [a = 0, b = 0] = offsets(round);
      const [applied, opened] = (await burst([merge(keep.id, merged.id), ticket(conversation, links)], [a, b])) as [Outcome, Outcome];
      expect(code(applied), said(applied)).toBe('ok');
      expect(['ok', 'not_found', 'invalid_input'], said(opened)).toContain(code(opened));
      seen.push(`${links[0]?.kind ?? ''}:${code(opened)}`);
      expect({ round, tickets: (await ticketsOf(conversation)).map((t) => t.contactId), onMerged: await rowsOn('tickets', merged.id) }).toEqual({
        round,
        tickets: opened.ok ? [keep.id] : [],
        onMerged: 0,
      });
    }
    tally.natural['tickets.create with a link against a merge'] = JSON.stringify(seen);
    expect({ deadlocks: await deadlocksSince(before) }).toEqual({ deadlocks: 0 });
  }, LONG);

  it('driven both ways: a merge waits for a Ticket parked at its insert and carries it; a Ticket that meets a merge under way waits, then opens on the kept Contact; a trash move under way refuses it', async () => {
    const before = await deadlocks();
    {
      const keep = await patient();
      const merged = await patient();
      const conversation = await callIn(merged);
      const met = await parked({ table: 'tickets', match: { conversation_id: conversation } }, ticket(conversation), merge(keep.id, merged.id));
      expect({ waited: met.waited, opened: code(met.first), merged: code(met.second) }, `${said(met.first)} / ${said(met.second)}`).toEqual({ waited: true, opened: 'ok', merged: 'ok' });
      expect((await ticketsOf(conversation)).map((t) => t.contactId)).toEqual([keep.id]);
    }
    {
      const keep = await patient();
      const merged = await patient();
      const conversation = await callIn(merged);
      const met = await parked({ table: 'records', match: { id: merged.id } }, merge(keep.id, merged.id), ticket(conversation));
      expect({ waited: met.waited, merged: code(met.first), opened: code(met.second) }, `${said(met.first)} / ${said(met.second)}`).toEqual({ waited: true, merged: 'ok', opened: 'ok' });
      expect((await ticketsOf(conversation)).map((t) => t.contactId)).toEqual([keep.id]);
    }
    {
      const p = await patient();
      const conversation = await callIn(p);
      const met = await parked({ table: 'records', match: { id: p.id } }, trash(p.id), ticket(conversation));
      expect({ waited: met.waited, trashed: code(met.first), opened: code(met.second) }, `${said(met.first)} / ${said(met.second)}`).toEqual({ waited: true, trashed: 'ok', opened: 'not_found' });
      expect(await ticketsOf(conversation)).toEqual([]);
    }
    expect({ deadlocks: await deadlocksSince(before) }).toEqual({ deadlocks: 0 });
  }, LONG);

  it('two tickets.create at once on one conversation (both hold the Contact), with a merge of the Contact, over rounds: one Ticket, on the kept Contact, no deadlock broken', async () => {
    const before = await deadlocks();
    for (let round = 0; round < 4; round++) {
      const keep = await patient();
      const p = await patient();
      const conversation = await callIn(p);
      const [a = 0, b = 0] = offsets(round);
      const out = await burst([ticket(conversation), ticket(conversation), merge(keep.id, p.id)], [a, b, 6]);
      expect(out.map(code), out.map(said).join(' / ')).toEqual(['ok', 'ok', 'ok']);
      expect({ round, tickets: (await ticketsOf(conversation)).map((t) => t.contactId) }).toEqual({ round, tickets: [keep.id] });
    }
    expect({ deadlocks: await deadlocksSince(before) }).toEqual({ deadlocks: 0 });
  }, LONG);

  it('regression: driven: a Ticket waiting on a merge of the conversation’s Contact, and a second merge of the kept Contact queued behind it: both merges apply, the Ticket opens on the last kept Contact, no deadlock broken', async () => {
    const first = await patient();
    const kept = await patient();
    const last = await patient();
    const conversation = await callIn(first);
    const before = await deadlocks();
    const held = await holdWrite(h, 'records', { id: first.id });
    let mergeOne: Promise<Outcome>;
    let opened: Promise<Outcome>;
    let mergeTwo: Promise<Outcome>;
    const seen = { queued: false };
    try {
      mergeOne = merge(kept.id, first.id)();
      await held.reached('the first merge');
      const base = await lockWaits();
      opened = ticket(conversation)();
      const ticketWaits = await reach(lockWaits, base + 1);
      mergeTwo = merge(last.id, kept.id)();
      seen.queued = ticketWaits && (await reach(lockWaits, base + 2));
    } finally {
      await held.release();
    }
    tally.calls += 3;
    const out = { mergeOne: code(await mergeOne), opened: code(await opened), mergeTwo: code(await mergeTwo) };
    const broken = await deadlocksSince(before);
    tally.natural['ticket between two merges'] = JSON.stringify({ ...out, deadlocks: broken });
    expect({ queued: seen.queued, ...out, tickets: (await ticketsOf(conversation)).map((t) => t.contactId), deadlocks: broken }).toEqual({
      queued: true,
      mergeOne: 'ok',
      opened: 'ok',
      mergeTwo: 'ok',
      tickets: [last.id],
      deadlocks: 0,
    });
  }, LONG);
});

async function asOutcome(result: ReturnType<Harness['runtime']['run']>): Promise<Outcome> {
  const r = await result;
  return r.ok ? { ok: true, data: r.data, operation: null } : { ok: false, status: 400, error: r.error };
}

const acmeSystem = (id: string): TenantContext => {
  const acme = h.world.subAccount('Acme');
  return { accountId: acme.accountId, subAccountId: acme.id, principal: { kind: 'system', id }, permissionVersion: 1 };
};

const feedbackAdd = (contactId: string, body: string): Send => () =>
  asOutcome(h.runtime.run('conversations.feedback.add', { contactId, body, rating: 2, externalId: `review-feedback:${newId()}` }, { tenant: acmeSystem('review-pages.feedback.deliver'), surface: 'workflow' }));

const logCall = (p: Patient): Send =>
  send(ADMIN, 'calls.log', { contactId: p.id, direction: 'outbound', at: new Date(Date.now() - 600_000).toISOString(), durationSeconds: 240, note: 'Talked through the whitening options' });

describe('call and feedback entries against a merge or a move to the trash of the Contact', () => {
  it('fired at once, over rounds: conversations.calls.add, calls.log and conversations.feedback.add land on the kept Contact or are refused; nothing on the merged Contact; no deadlock broken', async () => {
    const alone = await patient();
    ok(await logCall(alone)(), 'logging a call by hand');
    ok(await feedbackAdd(alone.id, `Thank you for fitting me in today (${TAG}).`)(), 'the practice’s feedback job');
    expect(await rowsOn('messages', alone.id)).toBe(2);
    const before = await deadlocks();
    const seen: string[] = [];
    for (let round = 0; round < 6; round++) {
      const keep = await patient();
      const merged = await patient();
      const callId = newId();
      const [a = 0, b = 0] = offsets(round);
      const words = `The hygienist was lovely but the wait was long (${TAG}-${round}).`;
      const out = await burst([merge(keep.id, merged.id), send(ADMIN, 'conversations.calls.add', callAdd(merged, callId)), logCall(merged), feedbackAdd(merged.id, words)], [a, b, b, b]);
      const [applied, called, logged, fed] = out as [Outcome, Outcome, Outcome, Outcome];
      expect(code(applied), said(applied)).toBe('ok');
      for (const o of [called, logged, fed]) expect(['ok', 'not_found'], said(o)).toContain(code(o));
      seen.push([called, logged, fed].map(code).join('/'));
      expect({ round, call: await callEntries(callId), onMerged: await rowsOn('messages', merged.id) }).toEqual({ round, call: called.ok ? [keep.id] : [], onMerged: 0 });
    }
    tally.natural['entries against a merge'] = JSON.stringify(seen);
    expect({ deadlocks: await deadlocksSince(before) }).toEqual({ deadlocks: 0 });
  }, LONG);

  it('driven both ways: a merge or a trash move waits for a call entry parked at its insert; an entry meeting a merge or a trash move under way waits, then is refused (not_found)', async () => {
    const before = await deadlocks();
    for (const gone of ['merge', 'trash'] as const) {
      {
        const keep = await patient();
        const p = await patient();
        const callId = newId();
        const met = await parked({ table: 'messages', match: { contact_id: p.id, kind: 'call' } }, send(ADMIN, 'conversations.calls.add', callAdd(p, callId)), gone === 'merge' ? merge(keep.id, p.id) : trash(p.id));
        expect({ gone, waited: met.waited, added: code(met.first), other: code(met.second) }, `${said(met.first)} / ${said(met.second)}`).toEqual({ gone, waited: true, added: 'ok', other: 'ok' });
        expect(await callEntries(callId)).toEqual([gone === 'merge' ? keep.id : p.id]);
      }
      {
        const keep = await patient();
        const p = await patient();
        const met = await parked({ table: 'records', match: { id: p.id } }, gone === 'merge' ? merge(keep.id, p.id) : trash(p.id), logCall(p));
        expect({ gone, waited: met.waited, other: code(met.first), logged: code(met.second) }, `${said(met.first)} / ${said(met.second)}`).toEqual({ gone, waited: true, other: 'ok', logged: 'not_found' });
        expect(await rowsOn('messages', p.id)).toBe(0);
      }
      {
        const keep = await patient();
        const p = await patient();
        const met = await parked({ table: 'messages', match: { contact_id: p.id, kind: 'call' } }, logCall(p), gone === 'merge' ? merge(keep.id, p.id) : trash(p.id));
        expect({ gone, waited: met.waited, logged: code(met.first), other: code(met.second) }, `${said(met.first)} / ${said(met.second)}`).toEqual({ gone, waited: true, logged: 'ok', other: 'ok' });
        const entries = (await h.pools.admin.query<{ contact_id: string }>("SELECT contact_id FROM messages WHERE kind = 'call' AND contact_id = ANY ($1::uuid[]) AND deleted_at IS NULL", [[keep.id, p.id]])).rows.map((r) => r.contact_id);
        expect(entries).toEqual([gone === 'merge' ? keep.id : p.id]);
        if (gone === 'merge' && met.first.ok) {
          const callObj = (await h.pools.admin.query<{ contact: string | null }>("SELECT data ->> 'contactId' AS contact FROM phone.objects WHERE id = $1", [(met.first.data as { id: string }).id])).rows[0]?.contact;
          tally.natural['phone call object after a merge'] = callObj === keep.id ? 'kept Contact' : callObj === p.id ? 'merged-away Contact' : String(callObj);
        }
      }
      {
        const keep = await patient();
        const p = await patient();
        const met = await parked({ table: 'records', match: { id: p.id } }, gone === 'merge' ? merge(keep.id, p.id) : trash(p.id), feedbackAdd(p.id, `Please call me back about my filling (${TAG}).`));
        expect({ gone, waited: met.waited, other: code(met.first), fed: code(met.second) }, `${said(met.first)} / ${said(met.second)}`).toEqual({ gone, waited: true, other: 'ok', fed: 'not_found' });
        expect(await rowsOn('messages', p.id)).toBe(0);
      }
    }
    expect({ deadlocks: await deadlocksSince(before) }).toEqual({ deadlocks: 0 });
  }, LONG);
});

describe('a call logged by hand, then its Contact merged (no race)', () => {
  it('regression: calls.list includes a merged Contact’s calls on the kept Contact', async () => {
    const keep = await patient();
    const merged = await patient();
    const other = await patient();
    const otherCall = ok<{ id: string }>(await logCall(other)(), 'logging an unrelated call');
    const logged = ok<{ id: string }>(await logCall(merged)(), 'logging a call by hand');
    ok(await merge(keep.id, merged.id)(), 'merging the patient into their other record');
    const listed = ok<{ calls: { id: string }[] }>(await as(ADMIN).call('calls.list', { contactId: keep.id }), "listing the kept patient's calls");
    const owner = (await h.pools.admin.query<{ contact: string | null }>("SELECT data ->> 'contactId' AS contact FROM phone.objects WHERE id = $1", [logged.id])).rows[0]?.contact ?? null;
    tally.natural['calls.list after a merge'] = JSON.stringify({ listed: listed.calls.length, onKept: owner === keep.id, onMerged: owner === merged.id });
    expect({ listed: listed.calls.some((c) => c.id === logged.id), onKept: owner === keep.id }).toEqual({ listed: true, onKept: true });
    const mergeEntry = await entryOf(h, 'contacts.merge.apply', keep.id);
    const notes = 'Follow up next week';
    ok(await as(ADMIN).call('calls.update', { id: logged.id, notes }), 'editing the call after the merge');
    const check = async (patientId: string, id: string, expected?: string) => {
      const reply = ok<{ calls: { id: string; notes: string | null }[] }>(await as(ADMIN).call('calls.list', { contactId: patientId }), 'reading the patient’s calls');
      expect(reply.calls.map((call) => call.id)).toEqual([id]);
      if (expected !== undefined) expect(reply.calls[0]?.notes).toBe(expected);
    };
    const undone = ok<{ entryId: string; conflicts: unknown[] }>(await as(OWNER).call('activity-log.undo', { entryId: mergeEntry }), 'undoing the Contact merge');
    expect(undone.conflicts).toEqual([]);
    await check(merged.id, logged.id, notes);
    await check(other.id, otherCall.id);
    const redone = ok<{ conflicts: unknown[] }>(await as(OWNER).call('activity-log.undo', { entryId: undone.entryId }), 'redoing the Contact merge');
    expect(redone.conflicts).toEqual([]);
    await check(keep.id, logged.id, notes);
    await check(other.id, otherCall.id);
  }, LONG);
});

let reviewsReady = false;
let pageSlug = '';
async function readyToAsk(): Promise<void> {
  if (reviewsReady) return;
  await connectNumber(h, 'Acme');
  const made = h.fakes.marketing.reviews.profile({ reviews: [] });
  ok(await as(ADMIN).call('review-sources.connect', { site: 'fake-reviews', code: made.code }), 'connecting the practice’s review site');
  ok(await as(ADMIN).call('review-requests.settings.update', { sms: { enabled: true }, email: { enabled: true } }), 'review requests on by text and email');
  ok(await as(ADMIN).call('review-pages.update', { feedback: true }), 'the review page takes feedback');
  pageSlug = ok<{ slug: string }>(await as(ADMIN).call('review-pages.get', {}), 'the review page').slug;
  reviewsReady = true;
}

const ask = (p: Patient, extra: Record<string, unknown> = {}): Send => send(ADMIN, 'review-requests.send', { contactId: p.id, channels: ['sms', 'email'], ...extra });

describe('review-requests.send on several Channels against a merge or a move to the trash of the Contact', () => {
  it('fired at once, over rounds: the requests land on the kept Contact (moved by the merge) or are refused; nothing on the merged Contact; no deadlock broken', async () => {
    await readyToAsk();
    const before = await deadlocks();
    const seen: string[] = [];
    for (let round = 0; round < 6; round++) {
      const keep = await patient();
      const merged = await patient();
      const [a = 0, b = 0] = offsets(round);
      const [applied, asked] = (await burst([merge(keep.id, merged.id), ask(merged)], [a, b])) as [Outcome, Outcome];
      expect(code(applied), said(applied)).toBe('ok');
      expect(['ok', 'not_found'], said(asked)).toContain(code(asked));
      seen.push(code(asked));
      expect({ round, onKept: await rowsOn('review_requests', keep.id), onMerged: await rowsOn('review_requests', merged.id), messagesOnMerged: await rowsOn('messages', merged.id) }).toEqual({
        round,
        onKept: asked.ok ? 2 : 0,
        onMerged: 0,
        messagesOnMerged: 0,
      });
    }
    tally.natural['review requests against a merge'] = JSON.stringify(seen);
    expect({ deadlocks: await deadlocksSince(before) }).toEqual({ deadlocks: 0 });
  }, LONG);

  it('fired at once with a trash move, and two requests at once for one patient (both hold the Contact): all answered, no deadlock broken', async () => {
    await readyToAsk();
    const before = await deadlocks();
    for (let round = 0; round < 4; round++) {
      const p = await patient();
      const [a = 0, b = 0] = offsets(round);
      const [gone, asked] = (await burst([trash(p.id), ask(p)], [a, b])) as [Outcome, Outcome];
      expect(code(gone), said(gone)).toBe('ok');
      expect(['ok', 'not_found'], said(asked)).toContain(code(asked));
      expect(await rowsOn('review_requests', p.id)).toBe(asked.ok ? 2 : 0);
      const twice = await patient();
      const both = await burst([ask(twice, { override: true }), send(ADMIN, 'review-requests.send', { contactId: twice.id, channels: ['email', 'sms'], override: true })], [a, b]);
      expect(both.map(code), both.map(said).join(' / ')).toEqual(['ok', 'ok']);
    }
    expect({ deadlocks: await deadlocksSince(before) }).toEqual({ deadlocks: 0 });
  }, LONG);

  it('driven both ways: a merge waits for requests parked at their insert and moves them; requests meeting a merge under way wait, then are refused (not_found)', async () => {
    await readyToAsk();
    const before = await deadlocks();
    {
      const keep = await patient();
      const merged = await patient();
      const met = await parked({ table: 'review_requests', match: { contact_id: merged.id } }, ask(merged), merge(keep.id, merged.id));
      expect({ waited: met.waited, asked: code(met.first), merged: code(met.second) }, `${said(met.first)} / ${said(met.second)}`).toEqual({ waited: true, asked: 'ok', merged: 'ok' });
      expect({ onKept: await rowsOn('review_requests', keep.id), onMerged: await rowsOn('review_requests', merged.id) }).toEqual({ onKept: 2, onMerged: 0 });
    }
    {
      const keep = await patient();
      const merged = await patient();
      const met = await parked({ table: 'records', match: { id: merged.id } }, merge(keep.id, merged.id), ask(merged));
      expect({ waited: met.waited, merged: code(met.first), asked: code(met.second) }, `${said(met.first)} / ${said(met.second)}`).toEqual({ waited: true, merged: 'ok', asked: 'not_found' });
      expect(await rowsOn('review_requests', merged.id)).toBe(0);
    }
    expect({ deadlocks: await deadlocksSince(before) }).toEqual({ deadlocks: 0 });
  }, LONG);

  it('regression: feedback sent from the review page, then the patient’s Contact merged before the job delivers it: the words reach the kept Contact’s conversation', async () => {
    await readyToAsk();
    const keep = await patient();
    const merged = await patient();
    ok(await ask(merged)(), 'asking the patient for a review');
    const slug = (await h.pools.admin.query<{ slug: string }>("SELECT slug FROM review_requests WHERE contact_id = $1 AND channel = 'sms'", [merged.id])).rows[0]?.slug ?? '';
    const words = `The new receptionist was very kind, but parking was hard (${TAG}).`;
    ok(await h.anonymous('Harbor Digital', 'Acme').driver('rest').call('review-pages.feedback', { page: pageSlug, request: slug, body: words, rating: 3 }), 'the patient sending feedback');
    const feedbackId = (await h.pools.admin.query<{ id: string }>('SELECT id FROM review_feedback WHERE contact_id = $1', [merged.id])).rows[0]?.id ?? '';
    ok(await merge(keep.id, merged.id)(), 'merging the patient into their other record');
    const delivered = await asOutcome(
      h.runtime.run(
        'review-pages.feedback.deliver',
        { eventId: newId(), type: 'reputation.review-page.feedback-sent', recordKind: 'review-feedback', recordId: feedbackId },
        { tenant: acmeSystem('review-pages.feedback.deliver'), surface: 'workflow' },
      ),
    );
    const onKept = (await h.pools.admin.query<{ n: number }>("SELECT count(*)::int AS n FROM messages WHERE contact_id = $1 AND kind = 'feedback' AND body = $2", [keep.id, words])).rows[0]?.n ?? 0;
    const row = (await h.pools.admin.query<{ contact_id: string; status: string; body: string }>('SELECT contact_id, status, body FROM review_feedback WHERE id = $1', [feedbackId])).rows[0];
    tally.natural['feedback merged before delivery'] = JSON.stringify({ delivered: said(delivered).slice(0, 200), onKept, onMerged: row?.contact_id === merged.id, status: row?.status, wordsKept: row?.body === words });
    expect({ feedback: feedbackId !== '', delivered: delivered.ok ? (delivered.data as { status: string }).status : delivered.error.code, onKept }).toEqual({ feedback: true, delivered: 'delivered', onKept: 1 });
  }, LONG);
});

let portalReady = false;
let aftercare = '';
async function openPortal(): Promise<void> {
  if (portalReady) return;
  ok(await as(ADMIN).call('memberships.portal.update', { enabled: true, parts: { courses: true } }), 'opening the patient portal');
  ok(await as(ADMIN).call('memberships.portal.publish', {}), 'publishing the patient portal');
  const course = ok<{ id: string }>(
    await as(ADMIN).call('memberships.courses.create', { name: `Brushing at home ${TAG}`, modules: [{ name: 'Start here', lessons: [{ name: 'Two minutes twice a day', kind: 'text', body: 'How to brush well.' }] }] }),
    'the aftercare course',
  ).id;
  ok(await as(ADMIN).call('memberships.courses.publish', { id: course }), 'publishing the course');
  aftercare = ok<{ id: string }>(await as(ADMIN).call('memberships.offers.create', { name: `Aftercare ${TAG}`, items: [{ kind: 'course', id: course }] }), 'the aftercare Offer').id;
  ok(await as(ADMIN).call('memberships.offers.publish', { id: aftercare }), 'publishing the Offer');
  portalReady = true;
}

async function patients(n: number): Promise<Patient[]> {
  const out: Patient[] = [];
  while (out.length < n) out.push(...(await Promise.all(Array.from({ length: Math.min(20, n - out.length) }, () => patient()))));
  return out;
}

const invite = (many: readonly Patient[], offerIds: readonly string[] = []): Send =>
  send(ADMIN, 'memberships.members.invite', { contactIds: many.map((p) => p.id), ...(offerIds.length ? { offerIds: [...offerIds] } : {}) });

describe('members.invite of many patients against a merge or a move to the trash of one of them', () => {
  it('fired at once: the invite of 200 makes every Member, or is refused (not_found) when the merge went first; no Member, sign-in link or entitlement on the merged-away Contact; no deadlock broken', async () => {
    await openPortal();
    const before = await deadlocks();
    const seen: string[] = [];
    for (let round = 0; round < 3; round++) {
      const many = await patients(200);
      const target = many[100 + round] as Patient;
      const keep = await patient();
      const [a = 0, b = 0] = offsets(round);
      const [invited, applied] = (await burst([invite(many, [aftercare]), merge(keep.id, target.id)], [a, b])) as [Outcome, Outcome];
      seen.push(`${code(invited)}/${code(applied)}`);
      expect([['ok', 'invalid_input'], ['not_found', 'ok']], `${said(invited)} / ${said(applied)}`).toContainEqual([code(invited), code(applied)]);
      const gone = await trashed(target.id);
      expect({ round, gone, members: await rowsOn('membership_members', target.id), links: await rowsOn('membership_links', target.id), entitlements: await rowsOn('membership_entitlements', target.id) }).toEqual(
        gone ? { round, gone, members: 0, links: 0, entitlements: 0 } : { round, gone, members: 1, links: 1, entitlements: 1 },
      );
    }
    tally.natural['invite of 200 against a merge'] = JSON.stringify(seen);
    expect({ deadlocks: await deadlocksSince(before) }).toEqual({ deadlocks: 0 });
  }, LONG);

  it('driven: a trash move under way makes an invite of 200 wait, then refuse (not_found), with no Member made; an invite parked at its Members makes a trash move wait; two invites at once over the same patients', async () => {
    await openPortal();
    const before = await deadlocks();
    {
      const many = await patients(200);
      const target = many[150] as Patient;
      const met = await parked({ table: 'records', match: { id: target.id } }, trash(target.id), invite(many));
      expect({ waited: met.waited, trashed: code(met.first), invited: code(met.second) }, `${said(met.first)} / ${said(met.second)}`).toEqual({ waited: true, trashed: 'ok', invited: 'not_found' });
      const made = (await h.pools.admin.query<{ n: number }>('SELECT count(*)::int AS n FROM membership_members WHERE contact_id = ANY ($1::uuid[])', [many.map((p) => p.id)])).rows[0]?.n;
      expect(made).toBe(0);
    }
    {
      const many = await patients(30);
      const target = many[20] as Patient;
      const met = await parked({ table: 'membership_members', match: { contact_id: target.id } }, invite(many), trash(target.id));
      expect({ waited: met.waited, invited: code(met.first), trashed: code(met.second) }, `${said(met.first)} / ${said(met.second)}`).toEqual({ waited: true, invited: 'ok', trashed: 'ok' });
    }
    {
      const many = await patients(40);
      const out = await burst([invite(many.slice(0, 30)), invite(many.slice(10), [aftercare])]);
      expect(out.map(code), out.map(said).join(' / ')).toEqual(['ok', 'ok']);
    }
    expect({ deadlocks: await deadlocksSince(before) }).toEqual({ deadlocks: 0 });
  }, LONG);
});

const link = (contactIds: readonly string[], extra: Record<string, unknown> = {}): Send => send(ADMIN, 'companies.contacts.link', { contactIds: [...contactIds], ...extra });

async function linkedCompanies(contactId: string): Promise<{ id: string; trashed: boolean }[]> {
  const { rows } = await h.pools.admin.query<{ id: string; deleted_at: Date | null }>(
    `SELECT r.id, r.deleted_at FROM record_links l JOIN records r ON r.sub_account_id = l.sub_account_id AND r.id = CASE WHEN l.from_id = $1 THEN l.to_id ELSE l.from_id END
      WHERE (l.from_id = $1 OR l.to_id = $1) AND l.deleted_at IS NULL AND r.kind = 'company' ORDER BY r.id`,
    [contactId],
  );
  return rows.map((r) => ({ id: r.id, trashed: r.deleted_at !== null }));
}

async function companiesWithDomain(domain: string): Promise<string[]> {
  return (await h.pools.admin.query<{ id: string }>('SELECT c.id FROM companies c JOIN records r ON r.id = c.id AND r.deleted_at IS NULL WHERE c.domain = $1 ORDER BY c.id', [domain])).rows.map((r) => r.id);
}

async function linkStoppedAtDomain(contact: string, domain: string, linkCall: Send, meanwhile: () => Promise<void>, then: Send): Promise<{ link: Outcome; other: Outcome; queued: boolean; deadlocks: number }> {
  const before = await deadlocks();
  const admin = await adminClient();
  const acme = h.world.subAccount('Acme').id;
  let linked: Promise<Outcome>;
  let other: Promise<Outcome>;
  const seen = { queued: false, domainHeld: false };
  try {
    await admin.query('BEGIN');
    await admin.query('SELECT id FROM records WHERE id = $1 FOR UPDATE', [contact]);
    const base = await lockWaits();
    linked = linkCall();
    const stopped = await reach(lockWaits, base + 1);
    await meanwhile();
    await admin.query(`SELECT pg_advisory_lock(hashtextextended('companies.domain:' || $1 || ':' || $2, 0))`, [acme, domain]);
    seen.domainHeld = true;
    await admin.query('COMMIT');
    const atDomain = await reach(advisoryWaits, 1);
    const rowBase = await lockWaits();
    other = then();
    seen.queued = stopped && atDomain && (await reach(lockWaits, rowBase + 1, 10_000));
  } finally {
    await admin.query('ROLLBACK').catch(() => undefined);
    if (seen.domainHeld) await admin.query(`SELECT pg_advisory_unlock(hashtextextended('companies.domain:' || $1 || ':' || $2, 0))`, [acme, domain]).catch(() => undefined);
    await admin.end().catch(() => undefined);
  }
  tally.calls += 2;
  return { link: await linked, other: await other, queued: seen.queued, deadlocks: await deadlocksSince(before) };
}

describe('companies.contacts.link against Company merges, moves to the trash and other links', () => {
  it('fired at once: two links on one new domain make one Company and link both landlords; a link by companyId against a merge or a trash move of that Company never leaves a link to a Company in the trash; no deadlock broken', async () => {
    const before = await deadlocks();
    const seen: string[] = [];
    for (let round = 0; round < 6; round++) {
      const domain = landlordDomain();
      const [x, y] = [await patient(domain), await patient(domain)];
      const [a = 0, b = 0] = offsets(round);
      const both = await burst([link([x.id]), link([y.id])], [a, b]);
      expect(both.map(code), both.map(said).join(' / ')).toEqual(['ok', 'ok']);
      const made = await companiesWithDomain(domain);
      expect({ round, companies: made.length, x: (await linkedCompanies(x.id)).map((c) => c.id), y: (await linkedCompanies(y.id)).map((c) => c.id) }).toEqual({ round, companies: 1, x: made, y: made });

      const keepCo = await company();
      const mergedCo = await company();
      const tenant = await patient();
      const previewId = await companyPreview(keepCo, mergedCo);
      const [merged, linked] = (await burst([send(OWNER, 'companies.merge.apply', { previewId }), link([tenant.id], { companyId: mergedCo })], [a, b])) as [Outcome, Outcome];
      expect(['ok', 'invalid_input'], said(merged)).toContain(code(merged));
      expect(['ok', 'not_found'], said(linked)).toContain(code(linked));
      const gone = await company();
      const other = await patient();
      const [deleted, linkedGone] = (await burst([send(OWNER, 'companies.delete', { id: gone }), link([other.id], { companyId: gone })], [a, b])) as [Outcome, Outcome];
      expect(code(deleted), said(deleted)).toBe('ok');
      expect(['ok', 'not_found'], said(linkedGone)).toContain(code(linkedGone));
      seen.push(`${code(merged)}:${code(linked)}/${code(linkedGone)}`);
      const onTenant = await linkedCompanies(tenant.id);
      expect({ round, tenant: onTenant.filter((c) => c.trashed), mergedLinks: merged.ok && linked.ok ? onTenant.map((c) => c.id) : null }).toEqual({
        round,
        tenant: [],
        mergedLinks: merged.ok && linked.ok ? [keepCo] : null,
      });
      expect({ round, linkedGone: (await linkedCompanies(other.id)).length }).toEqual({ round, linkedGone: linkedGone.ok ? 1 : 0 });
    }
    tally.natural['links against company merges and deletes'] = JSON.stringify(seen);
    expect({ deadlocks: await deadlocksSince(before) }).toEqual({ deadlocks: 0 });
  }, LONG);

  it('driven: a Company merge that gives the kept Company the merged one’s domain, under way as a landlord is linked by domain: the landlord ends on the kept Company, no deadlock broken', async () => {
    const domain = landlordDomain();
    const mergedCo = await company(domain);
    const keepCo = await company();
    const who = await patient(domain);
    const before = await deadlocks();
    const previewId = await companyPreview(keepCo, mergedCo);
    const met = await parked({ table: 'records', match: { id: mergedCo } }, send(OWNER, 'companies.merge.apply', { previewId }), link([who.id]));
    expect({ waited: met.waited, merged: code(met.first), linked: code(met.second) }, `${said(met.first)} / ${said(met.second)}`).toEqual({ waited: true, merged: 'ok', linked: 'ok' });
    expect({ domainHolders: await companiesWithDomain(domain), linked: await linkedCompanies(who.id) }).toEqual({ domainHolders: [keepCo], linked: [{ id: keepCo, trashed: false }] });
    expect({ deadlocks: await deadlocksSince(before) }).toEqual({ deadlocks: 0 });
  }, LONG);

  it('regression: driven: a link by domain stopped at its domain lock after a Company took the domain, and a link by hand of the same landlord to that Company: both link, no deadlock broken', async () => {
    const domain = landlordDomain();
    const who = await patient(domain);
    const holder = await company();
    const met = await linkStoppedAtDomain(
      who.id,
      domain,
      link([who.id]),
      async () => {
        ok(await as(OWNER).call('companies.update', { id: holder, domain }), 'the company taking the domain');
      },
      link([who.id], { companyId: holder }),
    );
    tally.natural['late lock against a link by hand'] = JSON.stringify({ queued: met.queued, link: said(met.link).slice(0, 200), other: said(met.other).slice(0, 200), deadlocks: met.deadlocks });
    expect({ queued: met.queued, link: code(met.link), byHand: code(met.other), deadlocks: met.deadlocks }, `${said(met.link)} / ${said(met.other)}`).toEqual({ queued: true, link: 'ok', byHand: 'ok', deadlocks: 0 });
  }, LONG);

  it('regression: driven: a link by domain stopped at its domain lock after a Company took the domain, and a merge of that Company into another, which takes the domain: both apply, no deadlock broken', async () => {
    const domain = landlordDomain();
    const who = await patient(domain);
    const mergedCo = await company();
    const keepCo = await company();
    let previewId = '';
    const met = await linkStoppedAtDomain(
      who.id,
      domain,
      link([who.id]),
      async () => {
        ok(await as(OWNER).call('companies.update', { id: mergedCo, domain }), 'the company taking the domain');
        previewId = await companyPreview(keepCo, mergedCo);
      },
      () => as(OWNER).call('companies.merge.apply', { previewId }),
    );
    tally.natural['late lock against a company merge'] = JSON.stringify({ queued: met.queued, link: said(met.link).slice(0, 200), other: said(met.other).slice(0, 200), deadlocks: met.deadlocks });
    expect({ link: code(met.link), merged: code(met.other), deadlocks: met.deadlocks }, `${said(met.link)} / ${said(met.other)}`).toEqual({ link: 'ok', merged: 'ok', deadlocks: 0 });
  }, LONG);
});

describe('refusals in a changed order', () => {
  it('members.invite refuses a draft Offer before it looks at the Contacts; companies.contacts.link refuses companyId with a domain, and a webmail domain, before it looks at the Contacts; with nothing else wrong an unseen Contact is not found', async () => {
    await openPortal();
    const draft = ok<{ id: string }>(await as(ADMIN).call('memberships.offers.create', { name: `Whitening club ${TAG}`, items: [] }), 'a draft Offer').id;
    const pathOf = (o: Outcome) => (o.ok ? null : (o.error.fields?.[0]?.path ?? null));
    const invited = await as(ADMIN).call('memberships.members.invite', { contactIds: [MISSING], offerIds: [draft] });
    expect({ code: code(invited), path: pathOf(invited) }).toEqual({ code: 'invalid_input', path: 'offerIds' });
    const holder = await company();
    const both = await link([MISSING], { companyId: holder, domain: 'marlowestates.example' })();
    expect({ code: code(both), path: pathOf(both) }).toEqual({ code: 'invalid_input', path: 'companyId' });
    const webmail = await link([MISSING], { domain: 'gmail.com' })();
    expect({ code: code(webmail), path: pathOf(webmail) }).toEqual({ code: 'invalid_input', path: 'domain' });
    expect(code(await as(ADMIN).call('memberships.members.invite', { contactIds: [MISSING], offerIds: [aftercare] }))).toBe('not_found');
    expect(code(await link([MISSING], { companyId: holder })())).toBe('not_found');
  }, LONG);
});

const HOLD_LOCK_CLASS = 70420;

async function waitFor<T>(read: () => Promise<T>, done: (value: T) => boolean, ms = 20_000): Promise<T | null> {
  const end = Date.now() + ms;
  for (;;) {
    const value = await read();
    if (done(value)) return value;
    if (Date.now() > end) return null;
    await pause(25);
  }
}

async function parkedPids(): Promise<number[]> {
  const { rows } = await h.pools.admin.query<{ pid: number }>(
    `SELECT l.pid FROM pg_locks l JOIN pg_database d ON d.oid = l.database WHERE d.datname = current_database() AND l.locktype = 'advisory' AND l.classid = $1 AND l.objsubid = 2 AND NOT l.granted`,
    [HOLD_LOCK_CLASS],
  );
  return rows.map((r) => r.pid);
}

async function parkedPid(ms = 20_000): Promise<number | null> {
  return (await waitFor(parkedPids, (pids) => pids.length === 1, ms))?.[0] ?? null;
}

async function blockedBy(pid: number): Promise<number[]> {
  const { rows } = await h.pools.admin.query<{ pid: number }>('SELECT pid FROM pg_stat_activity WHERE datname = current_database() AND $1 = ANY (pg_blocking_pids(pid))', [pid]);
  return rows.map((r) => r.pid);
}

async function keepsWaiting(pid: number | null, n: number, ms = 10_000): Promise<boolean> {
  return pid !== null && (await waitFor(() => blockedBy(pid), (pids) => pids.length >= n, ms)) !== null;
}

async function sentOnce(who: string, tool: string, input: Record<string, unknown>, operationId: string): Promise<Outcome> {
  const session = h.as(who, { subAccount: 'Acme' });
  const client = h.client.createToolClient({
    baseUrl: `https://${session.host}`,
    fetch: h.fetch,
    headers: async () => {
      const token = await session.token('rest');
      return token === null ? {} : { authorization: `Bearer ${token}` };
    },
    subAccountId: session.subAccountId,
    retries: 0,
  });
  tally.calls += 1;
  try {
    const result = await client.callByName(tool, input, { operationId });
    return { ok: true, data: result.data, operation: result.operation };
  } catch (error) {
    if (error instanceof h.client.ToolCallError) return { ok: false, status: error.status, error: error.error };
    throw error;
  }
}

function inFlight(call: Promise<Outcome>): { call: Promise<Outcome>; answered: () => boolean } {
  let done = false;
  const mark = () => {
    done = true;
  };
  void call.then(mark, mark);
  return { call, answered: () => done };
}

const idOf = (o: Outcome): string | null => (o.ok ? ((o.data as { id?: string }).id ?? null) : null);
const busyOf = (o: Outcome): string | null => (o.ok ? null : o.error.message);

function landlordsFile(emails: readonly string[]): Record<string, unknown> {
  const csv = ['first,email', ...emails.map((e, i) => `Landlord ${i + 1},${e}`)].join('\n');
  return { fileName: 'landlords.csv', contentBase64: Buffer.from(csv).toString('base64'), mapping: { first: 'firstName', email: 'email' }, mode: 'add', tags: [] };
}

async function contactsByEmail(emails: readonly string[]): Promise<Map<string, string[]>> {
  const { rows } = await h.pools.admin.query<{ id: string; email: string }>(
    'SELECT c.id, c.email FROM contacts c JOIN records r ON r.id = c.id AND r.deleted_at IS NULL WHERE c.email = ANY ($1::text[]) ORDER BY c.id',
    [emails.map((e) => e.toLowerCase())],
  );
  const out = new Map<string, string[]>();
  for (const r of rows) out.set(r.email, [...(out.get(r.email) ?? []), r.id]);
  return out;
}

async function companiesEverWithDomain(domain: string): Promise<number> {
  return Number((await h.pools.admin.query<{ n: number }>('SELECT count(*)::int AS n FROM companies WHERE domain = $1', [domain])).rows[0]?.n ?? 0);
}

async function wronglyLinked(emails: readonly string[]): Promise<{ email: string; contacts: number; linked: { id: string; trashed: boolean }[]; holders: string[] }[]> {
  const byEmail = await contactsByEmail(emails);
  const wrong: { email: string; contacts: number; linked: { id: string; trashed: boolean }[]; holders: string[] }[] = [];
  for (const email of emails.map((e) => e.toLowerCase())) {
    const ids = byEmail.get(email) ?? [];
    const holders = await companiesWithDomain(email.split('@')[1] ?? '');
    const linked = ids.length === 1 ? await linkedCompanies(ids[0] ?? '') : [];
    const right = ids.length === 1 && holders.length === 1 && linked.length === 1 && linked[0]?.id === holders[0] && linked[0]?.trashed === false;
    if (!right) wrong.push({ email, contacts: ids.length, linked, holders });
  }
  return wrong;
}

async function wronglyLinkedMany(emails: readonly string[]): Promise<{ email: string; contacts: number; linked: string[]; holders: string[] }[]> {
  const lower = emails.map((e) => e.toLowerCase());
  const { rows } = await h.pools.admin.query<{ email: string; companies: string[] }>(
    `WITH c AS (
       SELECT c.id, c.email, r.sub_account_id FROM contacts c JOIN records r ON r.id = c.id AND r.deleted_at IS NULL WHERE c.email = ANY ($1::text[])
     ), ends AS (
       SELECT l.sub_account_id, l.from_id AS contact_id, l.to_id AS other FROM record_links l JOIN c ON c.sub_account_id = l.sub_account_id AND c.id = l.from_id WHERE l.deleted_at IS NULL
       UNION ALL
       SELECT l.sub_account_id, l.to_id, l.from_id FROM record_links l JOIN c ON c.sub_account_id = l.sub_account_id AND c.id = l.to_id WHERE l.deleted_at IS NULL
     )
     SELECT c.email, coalesce(array_agg(o.id::text ORDER BY o.id) FILTER (WHERE o.id IS NOT NULL), '{}'::text[]) AS companies
       FROM c LEFT JOIN ends e ON e.contact_id = c.id
       LEFT JOIN records o ON o.sub_account_id = e.sub_account_id AND o.id = e.other AND o.kind = 'company'
      GROUP BY c.email, c.id`,
    [lower],
  );
  const byEmail = new Map<string, string[][]>();
  for (const r of rows) byEmail.set(r.email, [...(byEmail.get(r.email) ?? []), r.companies]);
  const holders = new Map<string, string[]>();
  for (const domain of new Set(lower.map((e) => e.split('@')[1] ?? ''))) holders.set(domain, await companiesWithDomain(domain));
  const wrong: { email: string; contacts: number; linked: string[]; holders: string[] }[] = [];
  for (const email of lower) {
    const found = byEmail.get(email) ?? [];
    const held = holders.get(email.split('@')[1] ?? '') ?? [];
    const linked = found.length === 1 ? (found[0] ?? []) : [];
    const right = found.length === 1 && held.length === 1 && linked.length === 1 && linked[0] === held[0];
    if (!right) wrong.push({ email, contacts: found.length, linked, holders: held });
  }
  return wrong;
}

interface TicketLadder {
  waited: boolean[];
  answer: Outcome;
  merges: string[];
  conversation: string;
  chain: string[];
  deadlocks: number;
}

async function ticketLadder(moves: number, operationId: string): Promise<TicketLadder> {
  const made = await patients(moves + 1);
  const chain = made.map((p) => p.id).sort().reverse();
  const at = (i: number): string => chain[i] ?? '';
  const conversation = await callIn(made.find((p) => p.id === at(0)) ?? made[0] ?? (await patient()));
  const holds: HeldWrite[] = [];
  for (const id of chain.slice(1)) holds.push(await holdWrite(h, 'conversations', { id: conversation, contact_id: id }));
  const before = await deadlocks();
  const merges: Promise<Outcome>[] = [];
  const waited: boolean[] = [];
  let opened: ReturnType<typeof inFlight>;
  try {
    merges.push(merge(at(1), at(0))());
    await holds[0]?.reached('the first merge');
    const first = await parkedPid();
    opened = inFlight(sentOnce(ADMIN, 'tickets.create', { conversationId: conversation }, operationId));
    await keepsWaiting(first, 1);
    const base = await lockWaits();
    for (let i = 2; i <= moves; i++) {
      merges.push(merge(at(i), at(i - 1))());
      await reach(lockWaits, base + i - 1);
    }
    for (let i = 1; i <= moves; i++) {
      const pid = i === 1 ? first : await parkedPid();
      const seen = !opened.answered() && (await keepsWaiting(pid, i < moves ? 2 : 1));
      waited.push(seen && !opened.answered());
      await holds[i - 1]?.release();
      if (i < moves) await holds[i]?.reached(`merge ${i + 1}`);
    }
  } finally {
    for (const held of holds) await held.release();
  }
  const answer = await opened.call;
  tally.calls += merges.length;
  const outcomes = await Promise.all(merges);
  return { waited, answer, merges: outcomes.map(code), conversation, chain, deadlocks: await deadlocksSince(before) };
}

interface DomainLadder {
  waited: boolean[];
  gate: boolean;
  answer: Outcome;
  movers: string[];
  companies: string[];
  domain: string;
  email: string;
  deadlocks: number;
}

async function domainLadder(moves: number, operationId: string): Promise<DomainLadder> {
  const domain = landlordDomain();
  const companies: string[] = [];
  for (let i = 0; i < moves; i++) companies.push(await company());
  const co = (k: number): string => companies[k - 1] ?? '';
  const email = `landlord.${TAG}${met++}@${domain}`;
  const clearings: HeldWrite[] = [];
  for (const id of companies.slice(0, moves - 1)) clearings.push(await holdWrite(h, 'companies', { id, domain: null }));
  const admin = await adminClient();
  const adminPid = Number((await admin.query<{ pid: number }>('SELECT pg_backend_pid() AS pid')).rows[0]?.pid ?? 0);
  const key = [h.world.subAccount('Acme').id, domain];
  const lockOf = `hashtextextended('companies.domain:' || $1 || ':' || $2, 0)`;
  let gated = false;
  let gate = true;
  const close = async (): Promise<void> => {
    const got = await waitFor(async () => (await admin.query<{ got: boolean }>(`SELECT pg_try_advisory_lock(${lockOf}) AS got`, key)).rows[0]?.got === true, (g) => g, 10_000);
    gated = got === true;
    gate = gate && gated;
  };
  const open = async (): Promise<void> => {
    if (!gated) return;
    gated = false;
    await admin.query(`SELECT pg_advisory_unlock(${lockOf})`, key);
  };
  const movers: Promise<Outcome>[] = [];
  const waited: boolean[] = [];
  let created = inFlight(Promise.resolve<Outcome>({ ok: false, status: 0, error: { code: 'internal', message: 'never sent' } }));
  const before = await deadlocks();
  try {
    await withAutoLink(h, async () => {
      await close();
      for (let k = 1; k <= moves && gate; k++) {
        movers.push(as(OWNER).call('companies.update', { id: co(k), domain }));
        const giving = (await waitFor(() => blockedBy(adminPid), (pids) => pids.length >= 1))?.[0] ?? null;
        if (k < moves) {
          movers.push(as(OWNER).call('companies.update', { id: co(k), domain: null }));
          await keepsWaiting(giving, 1);
        }
        if (k === 1) created = inFlight(sentOnce(OWNER, 'contacts.create', { firstName: 'Ingrid', lastName: 'Larsen', email }, operationId));
        else await clearings[k - 2]?.release();
        waited.push(!created.answered() && (await keepsWaiting(adminPid, 2)) && !created.answered());
        await open();
        if (k === moves) break;
        await clearings[k - 1]?.reached(`the clearing of Company ${k}`);
        waited.push(!created.answered() && (await keepsWaiting(await parkedPid(), 1)) && !created.answered());
        await close();
      }
      for (const held of clearings) await held.release();
      await open();
      await created.call;
    });
  } finally {
    for (const held of clearings) await held.release();
    await open().catch(() => undefined);
    await admin.end().catch(() => undefined);
  }
  tally.calls += movers.length;
  const outcomes = await Promise.all(movers);
  return { waited, gate, answer: await created.call, movers: outcomes.map(code), companies, domain, email, deadlocks: await deadlocksSince(before) };
}

async function underCompanyMerge(domain: string, call: () => Promise<Outcome>): Promise<{ waited: boolean; merged: Outcome; answer: Outcome; keepCo: string; mergedCo: string; deadlocks: number }> {
  const mergedCo = await company(domain);
  const keepCo = await company();
  const previewId = await companyPreview(keepCo, mergedCo);
  const before = await deadlocks();
  const held = await holdWrite(h, 'records', { id: mergedCo });
  let merged: Promise<Outcome>;
  let answer: Promise<Outcome>;
  let waited: boolean;
  try {
    merged = as(OWNER).call('companies.merge.apply', { previewId });
    await held.reached('the company merge');
    const pid = await parkedPid();
    answer = call();
    waited = await keepsWaiting(pid, 1, 20_000);
  } finally {
    await held.release();
  }
  tally.calls += 1;
  return { waited, merged: await merged, answer: await answer, keepCo, mergedCo, deadlocks: await deadlocksSince(before) };
}

describe('takeAgain end to end: nested in contacts.create and an import, many writes at once against merges, and its give-way after four moved runs', () => {
  it('driven: contacts.create of a landlord, linking automatically, meets a Company merge under way that gives the kept Company the domain: the nested link lets go and takes the kept Company, answered ok at once (no operation_in_progress), linked to the kept Company alone; no deadlock broken', async () => {
    const domain = landlordDomain();
    const email = `landlord.${TAG}${met++}@${domain}`;
    const met1 = await withAutoLink(h, () => underCompanyMerge(domain, () => sentOnce(OWNER, 'contacts.create', { firstName: 'Omar', lastName: 'Haddad', email }, randomUUID())));
    const id = idOf(met1.answer) ?? '';
    tally.natural['contacts.create under a company merge'] = JSON.stringify({ waited: met1.waited, merged: code(met1.merged), created: said(met1.answer).slice(0, 160), deadlocks: met1.deadlocks });
    expect(
      { waited: met1.waited, merged: code(met1.merged), created: code(met1.answer), linked: id ? await linkedCompanies(id) : null, holders: await companiesWithDomain(domain), deadlocks: met1.deadlocks },
      `${said(met1.merged)} / ${said(met1.answer)}`,
    ).toEqual({ waited: true, merged: 'ok', created: 'ok', linked: [{ id: met1.keepCo, trashed: false }], holders: [met1.keepCo], deadlocks: 0 });
  }, LONG);

  it('driven: an import of 20 landlords at one domain, linking automatically, meets a Company merge under way that gives the kept Company the domain: answered ok at once, every landlord linked to the kept Company alone; no deadlock broken', async () => {
    const domain = landlordDomain();
    const emails = Array.from({ length: 20 }, (_, i) => `tenant${i}.${TAG}${met++}@${domain}`);
    const met1 = await withAutoLink(h, () => underCompanyMerge(domain, () => sentOnce(OWNER, 'contacts.import.start', landlordsFile(emails), randomUUID())));
    tally.natural['import under a company merge'] = JSON.stringify({ waited: met1.waited, merged: code(met1.merged), imported: said(met1.answer).slice(0, 160), deadlocks: met1.deadlocks });
    expect(
      { waited: met1.waited, merged: code(met1.merged), imported: code(met1.answer), added: met1.answer.ok ? (met1.answer.data as { added?: number }).added : null, wrong: await wronglyLinked(emails), holders: await companiesWithDomain(domain), deadlocks: met1.deadlocks },
      `${said(met1.merged)} / ${said(met1.answer)}`,
    ).toEqual({ waited: true, merged: 'ok', imported: 'ok', added: 20, wrong: [], holders: [met1.keepCo], deadlocks: 0 });
  }, LONG);

  it('driven: a Ticket whose conversation three merges in a chain move while it waits: its take runs four times and the Ticket opens on the last kept Contact, answered ok at once; no deadlock broken', async () => {
    const run = await ticketLadder(3, randomUUID());
    const last = run.chain[3] ?? '';
    tally.natural['ticket ladder of 3'] = JSON.stringify({ waited: run.waited, answer: said(run.answer).slice(0, 160), merges: run.merges, deadlocks: run.deadlocks });
    expect(
      {
        waited: run.waited,
        answer: code(run.answer),
        merges: run.merges,
        tickets: await ticketsOf(run.conversation),
        conversation: await conversationRow(run.conversation),
        mergedAway: await Promise.all(run.chain.slice(0, 3).map(trashed)),
        deadlocks: run.deadlocks,
      },
      said(run.answer),
    ).toEqual({
      waited: [true, true, true],
      answer: 'ok',
      merges: ['ok', 'ok', 'ok'],
      tickets: [{ contactId: last, trashed: false }],
      conversation: { contactId: last, trashed: false },
      mergedAway: [true, true, true],
      deadlocks: 0,
    });
  }, LONG);

  it('driven: a Ticket whose conversation four merges in a chain move while it waits: after four runs that each found it moved it gives way (operation_in_progress), with no Ticket; sent again with the same operation id it opens once, on the last kept Contact, and a third time answers that Ticket again; no deadlock broken', async () => {
    const operationId = randomUUID();
    const run = await ticketLadder(4, operationId);
    const last = run.chain[4] ?? '';
    const afterGiveWay = await ticketsOf(run.conversation);
    const again = await sentOnce(ADMIN, 'tickets.create', { conversationId: run.conversation }, operationId);
    const third = await sentOnce(ADMIN, 'tickets.create', { conversationId: run.conversation }, operationId);
    tally.natural['ticket ladder of 4'] = JSON.stringify({ waited: run.waited, answer: said(run.answer).slice(0, 200), again: said(again).slice(0, 120), deadlocks: run.deadlocks });
    expect(
      {
        waited: run.waited,
        answer: code(run.answer),
        busy: /being merged/.test(busyOf(run.answer) ?? ''),
        merges: run.merges,
        afterGiveWay,
        again: code(again),
        tickets: await ticketsOf(run.conversation),
        third: { code: code(third), sameTicket: idOf(third) !== null && idOf(third) === idOf(again), replayed: third.ok ? third.operation?.replayed : null },
        deadlocks: run.deadlocks,
      },
      `${said(run.answer)} / ${said(again)} / ${said(third)}`,
    ).toEqual({
      waited: [true, true, true, true],
      answer: 'operation_in_progress',
      busy: true,
      merges: ['ok', 'ok', 'ok', 'ok'],
      afterGiveWay: [],
      again: 'ok',
      tickets: [{ contactId: last, trashed: false }],
      third: { code: 'ok', sameTicket: true, replayed: true },
      deadlocks: 0,
    });
  }, LONG);

  it('driven: contacts.create of a landlord whose domain three Companies take one after another while its nested link runs: the link runs four times and links the third, answered ok at once; no deadlock broken', async () => {
    const run = await domainLadder(3, randomUUID());
    const id = idOf(run.answer) ?? '';
    const third = run.companies[2] ?? '';
    tally.natural['domain ladder of 3'] = JSON.stringify({ waited: run.waited, gate: run.gate, answer: said(run.answer).slice(0, 160), movers: run.movers, deadlocks: run.deadlocks });
    expect(
      {
        waited: run.waited,
        gate: run.gate,
        answer: code(run.answer),
        movers: run.movers,
        holders: await companiesWithDomain(run.domain),
        linked: id ? await linkedCompanies(id) : null,
        contacts: (await contactsByEmail([run.email])).get(run.email)?.length ?? 0,
        deadlocks: run.deadlocks,
      },
      said(run.answer),
    ).toEqual({ waited: [true, true, true, true, true], gate: true, answer: 'ok', movers: ['ok', 'ok', 'ok', 'ok', 'ok'], holders: [third], linked: [{ id: third, trashed: false }], contacts: 1, deadlocks: 0 });
  }, LONG);

  it('driven: contacts.create of a landlord whose domain four Companies take one after another while its nested link runs: after four moved runs it gives way (operation_in_progress), with no Contact, Company or link made; sent again with the same operation id it adds the landlord once, linked to the fourth, and a third time answers that Contact again; no deadlock broken', async () => {
    const operationId = randomUUID();
    const run = await domainLadder(4, operationId);
    const fourth = run.companies[3] ?? '';
    const afterGiveWay = { contacts: (await contactsByEmail([run.email])).get(run.email)?.length ?? 0, companiesWithTheDomain: await companiesEverWithDomain(run.domain) };
    const [again, third] = await withAutoLink(h, async () => {
      const second = await sentOnce(OWNER, 'contacts.create', { firstName: 'Ingrid', lastName: 'Larsen', email: run.email }, operationId);
      return [second, await sentOnce(OWNER, 'contacts.create', { firstName: 'Ingrid', lastName: 'Larsen', email: run.email }, operationId)] as const;
    });
    const id = idOf(again) ?? '';
    tally.natural['domain ladder of 4'] = JSON.stringify({ waited: run.waited, gate: run.gate, answer: said(run.answer).slice(0, 200), again: said(again).slice(0, 120), deadlocks: run.deadlocks });
    expect(
      {
        waited: run.waited,
        gate: run.gate,
        answer: code(run.answer),
        busy: /being changed/.test(busyOf(run.answer) ?? ''),
        movers: run.movers,
        afterGiveWay,
        again: code(again),
        linked: id ? await linkedCompanies(id) : null,
        holders: await companiesWithDomain(run.domain),
        contacts: (await contactsByEmail([run.email])).get(run.email)?.length ?? 0,
        third: { code: code(third), sameContact: idOf(third) !== null && idOf(third) === id, replayed: third.ok ? third.operation?.replayed : null },
        deadlocks: run.deadlocks,
      },
      `${said(run.answer)} / ${said(again)} / ${said(third)}`,
    ).toEqual({
      waited: [true, true, true, true, true, true, true],
      gate: true,
      answer: 'operation_in_progress',
      busy: true,
      movers: ['ok', 'ok', 'ok', 'ok', 'ok', 'ok', 'ok'],
      afterGiveWay: { contacts: 0, companiesWithTheDomain: 1 },
      again: 'ok',
      linked: [{ id: fourth, trashed: false }],
      holders: [fourth],
      contacts: 1,
      third: { code: 'ok', sameContact: true, replayed: true },
      deadlocks: 0,
    });
  }, LONG);

  it('fired at once, over rounds: three patients’ conversations merged into one kept patient while a Ticket opens on each (sent once): the conversations fold into one on the kept patient and every Ticket opened lands there, answered ok at once (or not_found on a conversation already folded), nothing on a merged-away one; no deadlock broken', async () => {
    const before = await deadlocks();
    const once = (conversationId: string): Send => () => sentOnce(ADMIN, 'tickets.create', { conversationId }, randomUUID());
    for (let round = 0; round < 4; round++) {
      const keepFirst = round % 2 === 0;
      const early = keepFirst ? await patient() : null;
      const others = [await patient(), await patient(), await patient()];
      const keep = early ?? (await patient());
      const conversations: string[] = [];
      for (const p of others) conversations.push(await callIn(p));
      const [a = 0, b = 0] = offsets(round);
      const out = await burst([...others.map((p) => merge(keep.id, p.id)), ...conversations.map(once)], [a, a, a, b, b, b]);
      const folded = await Promise.all(conversations.map(async (c) => (await conversationRow(c)).trashed));
      const opens = out.slice(3);
      const opened = new Set(opens.map(idOf).filter((id) => id !== null));
      const onMerged = (await Promise.all(others.map((p) => rowsOn('tickets', p.id)))).reduce((x, y) => x + y, 0);
      expect({
        round,
        merged: out.slice(0, 3).map(code),
        opens: opens.map((o, i) => (code(o) === 'ok' || (code(o) === 'not_found' && folded[i]) ? 'as allowed' : said(o))),
        kept: folded.filter((f) => !f).length,
        tickets: await ticketsOf(conversations[folded.indexOf(false)] ?? ''),
        onMerged,
      }).toEqual({
        round,
        merged: ['ok', 'ok', 'ok'],
        opens: ['as allowed', 'as allowed', 'as allowed'],
        kept: 1,
        tickets: [...opened].map(() => ({ contactId: keep.id, trashed: false })),
        onMerged: 0,
      });
    }
    expect({ deadlocks: await deadlocksSince(before) }).toEqual({ deadlocks: 0 });
  }, LONG);

  it('fired at once, over rounds: an import of 30 landlords on three domains and a contacts.create on each (sent once), linking automatically, against merges of the three Companies holding those domains into Companies that take them: answered ok at once, every landlord ends linked to the live Company holding its domain, that one alone; no deadlock broken', async () => {
    const before = await deadlocks();
    const seen: string[] = [];
    const once = (tool: string, input: Record<string, unknown>): Send => () => sentOnce(OWNER, tool, input, randomUUID());
    for (let round = 0; round < 3; round++) {
      const domains = [landlordDomain(), landlordDomain(), landlordDomain()];
      const previews: string[] = [];
      for (const d of domains) {
        const mergedCo = await company(d);
        previews.push(await companyPreview(await company(), mergedCo));
      }
      const imported = domains.flatMap((d, i) => Array.from({ length: 10 }, (_, j) => `tenant${j}.${TAG}r${round}d${i}@${d}`));
      const added = domains.map((d, i) => `owner.${TAG}r${round}d${i}@${d}`);
      const [a = 0, b = 0] = offsets(round);
      const out = await withAutoLink(h, () =>
        burst(
          [
            once('contacts.import.start', landlordsFile(imported)),
            ...added.map((email) => once('contacts.create', { firstName: 'Grace', lastName: 'Whitfield', email })),
            ...previews.map((previewId) => send(OWNER, 'companies.merge.apply', { previewId })),
          ],
          [b, b, b, b, a, a, a],
        ),
      );
      seen.push(out.map(code).join('/'));
      expect(out.slice(0, 4).map(code), out.map(said).join(' / ')).toEqual(['ok', 'ok', 'ok', 'ok']);
      for (const o of out.slice(4)) expect(['ok', 'invalid_input'], said(o)).toContain(code(o));
      expect({ round, wrong: await wronglyLinked([...imported, ...added]) }).toEqual({ round, wrong: [] });
    }
    tally.natural['import and adds against company merges'] = JSON.stringify(seen);
    expect({ deadlocks: await deadlocksSince(before) }).toEqual({ deadlocks: 0 });
  }, LONG);

  it('regression: driven: an import of 1,005 landlords (1,000 at one domain, then 5 at another whose Company has the lower id: two link batches) and a link of two landlords, one at each domain, sent while the first batch links: both answered, no deadlock broken', async () => {
    const [first = '', second = ''] = [landlordDomain(), landlordDomain()];
    const holders = [await company(first), await company(second)];
    const [low = '', high = ''] = [...holders].sort();
    const [highDomain, lowDomain] = holders[0] === high ? [first, second] : [second, first];
    const pair = [await patient(highDomain), await patient(lowDomain)];
    const emails = [...Array.from({ length: 1000 }, (_, i) => `tenant${i}.${TAG}${met}@${highDomain}`), ...Array.from({ length: 5 }, (_, i) => `tenant${i}.${TAG}${met}@${lowDomain}`)];
    met++;
    const before = await deadlocks();
    const holds = [await holdWrite(h, 'record_links', { to_id: high }), await holdWrite(h, 'record_links', { from_id: high })];
    const out = await withAutoLink(h, async () => {
      let imported: Promise<Outcome>;
      let linked: Promise<Outcome>;
      let waited: boolean;
      try {
        imported = as(OWNER).call('contacts.import.start', landlordsFile(emails));
        const importing = await parkedPid(120_000);
        linked = link(pair.map((p) => p.id))();
        waited = await keepsWaiting(importing, 1, 20_000);
      } finally {
        for (const held of holds) await held.release();
      }
      return { waited, imported: await imported, linked: await linked };
    });
    tally.calls += 2;
    const broken = await deadlocksSince(before);
    tally.natural['two link batches against a link of two'] = JSON.stringify({ waited: out.waited, imported: said(out.imported).slice(0, 120), linked: said(out.linked).slice(0, 120), low, deadlocks: broken });
    expect({ waited: out.waited, imported: code(out.imported), linked: code(out.linked), deadlocks: broken }, `${said(out.imported)} / ${said(out.linked)}`).toEqual({ waited: true, imported: 'ok', linked: 'ok', deadlocks: 0 });
  }, LONG);

  it('driven: an import of 10,005 landlords over two 10,000-row stretches (9,999 rows at one domain, then 6 at another whose Company has the lower id) and a link of two landlords, one at each domain, sent while the import links: both answered, every landlord linked once to its domain’s Company, no deadlock broken', async () => {
    const [first = '', second = ''] = [landlordDomain(), landlordDomain()];
    const holders = [await company(first), await company(second)];
    const [low = '', high = ''] = [...holders].sort();
    const [highDomain, lowDomain] = holders[0] === high ? [first, second] : [second, first];
    const pair = [await patient(highDomain), await patient(lowDomain)];
    const n = met++;
    const emails = [...Array.from({ length: 9_999 }, (_, i) => `tenant${i}.${TAG}${n}@${highDomain}`), ...Array.from({ length: 6 }, (_, i) => `tenant${i}.${TAG}${n}@${lowDomain}`)];
    const before = await deadlocks();
    const holds = [await holdWrite(h, 'record_links', { to_id: high }), await holdWrite(h, 'record_links', { from_id: high })];
    const out = await withAutoLink(h, async () => {
      let importing: ReturnType<typeof inFlight>;
      let linked: Promise<Outcome> | null = null;
      let parkedAt: number | null;
      let waited = false;
      try {
        importing = inFlight(as(OWNER).call('contacts.import.start', landlordsFile(emails)));
        const seen = await waitFor(async () => ({ pids: await parkedPids(), done: importing.answered() }), (s) => s.pids.length === 1 || s.done, 6 * 60_000);
        parkedAt = seen?.pids[0] ?? null;
        if (parkedAt !== null) {
          linked = link(pair.map((p) => p.id))();
          waited = await keepsWaiting(parkedAt, 1, 20_000);
        }
      } finally {
        for (const held of holds) await held.release();
      }
      return { parked: parkedAt !== null, waited, imported: await importing.call, linked: linked === null ? null : await linked };
    });
    tally.calls += 2;
    const broken = await deadlocksSince(before);
    const wrong = await wronglyLinkedMany([...emails, ...pair.map((p) => p.email)]);
    const linkedSaid = out.linked === null ? 'never sent' : said(out.linked).slice(0, 160);
    tally.natural['two import stretches against a link of two'] = JSON.stringify({ parked: out.parked, waited: out.waited, imported: said(out.imported).slice(0, 120), linked: linkedSaid, wrong: wrong.length, deadlocks: broken });
    expect(
      {
        parked: out.parked,
        waited: out.waited,
        imported: code(out.imported),
        added: out.imported.ok ? (out.imported.data as { added?: number }).added : null,
        linked: out.linked === null ? null : code(out.linked),
        holders: [await companiesWithDomain(highDomain), await companiesWithDomain(lowDomain)],
        wrong: wrong.length,
        deadlocks: broken,
      },
      `${said(out.imported).slice(0, 300)} / ${linkedSaid} / ${JSON.stringify(wrong.slice(0, 3))}`,
    ).toEqual({ parked: true, waited: true, imported: 'ok', added: 10_005, linked: 'ok', holders: [[high], [low]], wrong: 0, deadlocks: 0 });
  }, 2 * LONG);
});
