// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { appendAction, type JsonObject } from '@mados/outbox';
import { newId } from '@mados/shared';
import { ROLE_ACTIONS } from '@mados/tools';
import type pg from 'pg';
import { afterAll, beforeAll, beforeEach, describe, expect, it } from 'vitest';
import { acceptanceTemplate } from '../src/acceptance/index.ts';
import { boot, type Harness, type Outcome } from '../src/index.ts';
import { OWNER, asRole, ok, rest } from './attack-records.ts';
import { key, live, type Step } from './attack-workflows.ts';
import { ADMIN, allDay, book, freshDay, roomCalendar, userId } from './attack-calendars.ts';
import { ADDRESS, callsFor } from './attack-phone.ts';

let h: Harness;
beforeAll(async () => {
  h = await boot({ template: await acceptanceTemplate(), engine: true });
  await h.pools.admin.query("UPDATE accounts SET created_at = now() - interval '31 days' WHERE id = $1", [h.world.account('Harbor').id]);
  ok(await rest(h, OWNER, null).call('wallet.topups.create', { amount: { amountMicros: 500_000_000, currency: 'USD' } }), "topping up Harbor's Wallet");
}, 10 * 60_000);
afterAll(async () => {
  await h?.close();
});
let tests = 0;
beforeEach(() => {
  if (h) h.currentStep = `attack-workflows-triggers-2.${++tests}`;
});

const SLOW = 300_000;
const SAM = 'Sam';
const KIM = 'Kim';
const owner = () => rest(h, OWNER);
const sleep = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms));
const codeOf = (o: Outcome) => (o.ok ? 'ok' : o.error.code);
const usd = (n: number) => ({ amountMicros: n * 1_000_000, currency: 'USD' });

const MODULES = ['contacts', 'companies', 'opportunities', 'tasks', 'projects', 'custom-objects', 'notes', 'workflows', 'conversations', 'calendars', 'payments', 'phone', 'email', 'memberships', 'marketing', 'reputation'];
const every = (except: readonly string[] = []) => Object.fromEntries(MODULES.filter((m) => !except.includes(m)).map((m) => [m, ROLE_ACTIONS]));

interface Run {
  id: string;
  status: string;
  endReason: string | null;
  record: { kind: string; id: string } | null;
  currentStepId: string | null;
  waitingOn: { kind: string } | null;
  log: { stepId: string | null; outcome: string; reason: string | null }[];
  test?: boolean;
}

function def(triggers: { kind: string; options?: Record<string, unknown> }[], steps: Step[]): Record<string, unknown> {
  const linked = steps.map((s, i) => ('next' in s ? s : { ...s, next: steps[i + 1]?.id ?? null }));
  return { format: 1, triggers: triggers.map((t) => ({ id: key('t'), kind: t.kind, options: t.options ?? {}, filter: null, start: steps[0]?.id ?? null })), steps: linked, settings: {} };
}
const note = (body: string): Step => ({ id: key('note'), kind: 'note', body });
const tag = (name: string): Step => ({ id: key('tag'), kind: 'tags', action: 'add', tags: [name] });
const waitDays = (amount: number): Step => ({ id: key('wait'), kind: 'wait', for: { amount, unit: 'days' } });

async function listening(kind: string, options: Record<string, unknown>, steps: Step[], who = SAM): Promise<string> {
  return (await live(h, def([{ kind, options }], steps), rest(h, who))).id;
}

async function person(firstName: string, lastName: string, extra: Record<string, unknown> = {}, subAccount = 'Acme'): Promise<string> {
  const email = `${firstName}.${lastName}.${key('p')}@baysidedental.example`.toLowerCase();
  return ok<{ id: string }>(await rest(h, OWNER, subAccount).call('contacts.create', { firstName, lastName, email, ...extra }), `adding ${firstName} ${lastName}`).id;
}

async function settle(rounds = 3): Promise<void> {
  for (let i = 0; i < rounds; i++) {
    await h.engine?.settle();
    await sleep(150);
  }
}

async function runsOf(workflowId: string, recordId?: string): Promise<Run[]> {
  const out = ok<{ enrollments: Run[] }>(await owner().call('workflows.enrollments.list', { workflowId, ...(recordId === undefined ? {} : { recordId }), limit: 200 }), 'listing Enrollments');
  return out.enrollments.filter((e) => e.test !== true);
}

async function runOf(workflowId: string, recordId?: string, rounds = 30): Promise<Run | null> {
  for (let i = 0; i < rounds; i++) {
    await settle(1);
    const found = (await runsOf(workflowId, recordId))[0];
    if (found) return found;
  }
  return null;
}

async function enrolled(workflowId: string, recordId: string | undefined, what: string): Promise<Run> {
  const found = await runOf(workflowId, recordId);
  expect(found, `guard: ${what}`).toBeTruthy();
  return found as Run;
}

const read = async (id: string): Promise<Run> => ok<Run>(await owner().call('workflows.enrollments.get', { id }), 'reading the Enrollment');

async function rest_(id: string, until: (e: Run) => boolean = (e) => e.status !== 'active' || e.waitingOn !== null): Promise<Run> {
  for (let i = 0; i < 40; i++) {
    await settle(1);
    const e = await read(id);
    if (until(e)) return e;
  }
  return read(id);
}

async function held(workflowId: string, enrollmentId: string): Promise<string> {
  await rest_(enrollmentId);
  const { rows: e } = await h.pools.admin.query<{ row: string }>('SELECT row_to_json(e)::text AS row FROM workflow_enrollments e WHERE id = $1', [enrollmentId]);
  const { rows: n } = await h.pools.migrator.query<{ row: string }>("SELECT row_to_json(n)::text AS row FROM record_notes n WHERE created_by_kind = 'workflow' AND created_by_id = $1", [workflowId]);
  return [...e, ...n].map((r) => r.row).join(' ').toLowerCase();
}

async function raise(type: string, data: JsonObject, record?: { kind: string; id: string }, who = OWNER): Promise<void> {
  const tenant = await h.tenant(who, 'Acme');
  await h.db.withTenantClient(tenant, (c: pg.PoolClient) =>
    appendAction(c, tenant, { action: 'attack.raise', actionClass: 'irreversible', lines: [], events: [{ type, schemaVersion: 1, data, ...(record === undefined ? {} : { recordKind: record.kind, recordId: record.id }) }] }, { tenantEntered: true }),
  );
}

describe("task.completed's title, as the workflow and its readers may see it", () => {
  async function taskDone(): Promise<{ marcus: string; title: string; publish: () => Promise<string>; complete: (extra?: Record<string, unknown>, by?: string) => Promise<string> }> {
    const title = `Send Marcus his whitening quote ${key('q')}`;
    const marcus = await person('Marcus', 'Whitfield');
    const publish = () => listening('task.completed', {}, [note('Task done: [{{trigger.title}}]'), tag(`task done ${key('m')}`)]);
    const complete = async (extra: Record<string, unknown> = {}, by = OWNER): Promise<string> => {
      const task = ok<{ id: string }>(await rest(h, by).call('tasks.create', { title, recordIds: [marcus], ...extra }), 'a Task about Marcus');
      ok(await rest(h, by).call('tasks.complete', { id: task.id }), 'completing it');
      return task.id;
    };
    return { marcus, title, publish, complete };
  }

  it("regression: a publisher whose Role has no view in Tasks is never handed the Task's title", async () => {
    const t = await taskDone();
    await asRole(h, SAM, { rights: every(['tasks', 'projects']) }, async () => {
      const wf = await t.publish();
      const taskId = await t.complete();
      expect(codeOf(await rest(h, SAM).call('tasks.get', { id: taskId })), 'guard: Sam may not read the Task').toBe('forbidden');
      const run = await runOf(wf, t.marcus);
      const text = run === null ? '' : await held(wf, run.id);
      expect(run === null || text.includes(taskId.toLowerCase()), `guard: a run, if any, is handed the Task's id: ${text.slice(0, 400)}`).toBe(true);
      expect(text.includes('whitening quote'), `the title reaches the workflow: ${text.slice(0, 900)}`).toBe(false);
    });
  }, SLOW);

  it("a Task in a private Project Sam is not in: Sam's workflow is handed its id, never its title", async () => {
    const t = await taskDone();
    const wf = await t.publish();
    const project = ok<{ id: string }>(await owner().call('projects.create', { name: `Kim's crown cases ${key('p')}`, ownerId: userId(h, KIM), memberIds: [userId(h, KIM)], private: true }), 'a private Project of Kim');
    const taskId = await t.complete({ projectId: project.id, assigneeIds: [userId(h, KIM)] });
    expect(codeOf(await rest(h, SAM).call('tasks.get', { id: taskId })), 'guard: Sam may not see the Task').toBe('not_found');
    const run = await enrolled(wf, t.marcus, 'Marcus enrolled by the completed Task');
    const text = await held(wf, run.id);
    expect(text.includes(taskId.toLowerCase()), `guard: the Task's id is handed: ${text.slice(0, 400)}`).toBe(true);
    expect(text.includes('whitening quote'), `the title reaches the workflow: ${text.slice(0, 900)}`).toBe(false);
  }, SLOW);

  it('a Role hiding the title field: the workflow is handed the id, never the title', async () => {
    const t = await taskDone();
    await asRole(h, SAM, { rights: every(), hiddenFields: ['title'] }, async () => {
      const wf = await t.publish();
      const taskId = await t.complete();
      const run = await enrolled(wf, t.marcus, 'Marcus enrolled by the completed Task');
      const text = await held(wf, run.id);
      expect(text.includes(taskId.toLowerCase()), `guard: the Task's id is handed: ${text.slice(0, 400)}`).toBe(true);
      expect(text.includes('whitening quote'), `the title reaches the workflow: ${text.slice(0, 900)}`).toBe(false);
    });
  }, SLOW);

  it('regression: a User whose Role hides the title field reads a Task without it', async () => {
    const t = await taskDone();
    const taskId = await t.complete();
    await asRole(h, SAM, { rights: every(), hiddenFields: ['title'] }, async () => {
      const seen = await rest(h, SAM).call('tasks.get', { id: taskId });
      expect({ ok: seen.ok, title: JSON.stringify(seen).includes('whitening quote') }, `Sam reads the Task: ${JSON.stringify(seen).slice(0, 300)}`).toEqual({ ok: true, title: false });
    });
  }, SLOW);

  it("regression: a reader who sees Marcus but not the Task reads the run's log without its title", async () => {
    const title = `Refer Marcus to the periodontist ${key('q')}`;
    const marcus = await person('Marcus', 'Whitfield', { ownerId: userId(h, KIM) });
    const wf = await listening('task.completed', {}, [tag(`task done ${key('m')}`)]);
    const task = ok<{ id: string }>(await owner().call('tasks.create', { title, recordIds: [marcus], assigneeIds: [userId(h, SAM)] }), 'a Task about Marcus for Sam');
    ok(await owner().call('tasks.complete', { id: task.id }), 'completing it');
    const run = await enrolled(wf, marcus, 'Marcus enrolled by the completed Task');
    const stored = await held(wf, run.id);
    expect(stored.includes('periodontist'), `guard: Sam's workflow is handed the title: ${stored.slice(0, 500)}`).toBe(true);
    await asRole(h, KIM, { rights: every(), onlyAssigned: true }, async () => {
      const kim = rest(h, KIM);
      expect(codeOf(await kim.call('contacts.get', { id: marcus })), 'guard: Kim sees Marcus, her own Contact').toBe('ok');
      expect(codeOf(await kim.call('tasks.get', { id: task.id })), 'guard: Kim may not see the Task').toBe('not_found');
      const reads = {
        enrollment: JSON.stringify(await kim.call('workflows.enrollments.get', { id: run.id })),
        logs: JSON.stringify(await kim.call('workflows.logs.list', { workflowId: wf })),
        export: JSON.stringify(await kim.call('workflows.logs.export', { workflowId: wf })),
      };
      expect(reads.enrollment.includes(run.id), `guard: Kim reads the run: ${reads.enrollment.slice(0, 300)}`).toBe(true);
      expect(
        Object.fromEntries(Object.entries(reads).map(([k, v]) => [k, v.toLowerCase().includes('periodontist')])),
        `the title shows where Kim reads the run: ${reads.enrollment.slice(0, 900)}`,
      ).toEqual({ enrollment: false, logs: false, export: false });
    });
  }, SLOW);
});

describe("a merge that moved a run, undone", () => {
  async function lastMerge(): Promise<string> {
    const { rows } = await h.pools.migrator.query<{ id: string }>("SELECT id FROM activity_log WHERE action = 'contacts.merge.apply' AND undo_of IS NULL ORDER BY at DESC, id DESC LIMIT 1");
    expect(rows[0], 'guard: the merge is logged').toBeTruthy();
    return rows[0]?.id as string;
  }
  async function merge(keepId: string, mergeId: string): Promise<string> {
    const preview = ok<{ id: string }>(await owner().call('contacts.merge.preview', { keepId, mergeId }), 'previewing the merge');
    ok(await owner().call('contacts.merge.apply', { previewId: preview.id }), 'merging');
    await settle();
    return lastMerge();
  }
  const undo = (entryId: string) => owner().call('activity-log.undo', { entryId });
  const live_ = async (id: string) => codeOf(await owner().call('contacts.get', { id })) === 'ok';
  async function notesOn(workflowId: string): Promise<Record<string, number>> {
    const { rows } = await h.pools.migrator.query<{ record_id: string; n: string }>(
      "SELECT l.record_id::text, count(*)::text AS n FROM record_notes n JOIN record_note_records l ON l.account_id = n.account_id AND l.note_id = n.id WHERE n.created_by_kind = 'workflow' AND n.created_by_id = $1 GROUP BY l.record_id",
      [workflowId],
    );
    return Object.fromEntries(rows.map((r) => [r.record_id, Number(r.n)]));
  }
  async function days(n: number): Promise<void> {
    for (let i = 0; i < n * 4; i++) {
      await h.clock.advance(6 * 60 * 60_000);
      await settle(1);
    }
  }
  async function enrol(workflowId: string, recordId: string): Promise<string> {
    const id = ok<{ enrollments: { id: string }[] }>(await owner().call('workflows.enrol', { workflowId, recordIds: [recordId] }), 'enrolling').enrollments[0]?.id as string;
    await rest_(id);
    return id;
  }

  it('regression: undoing the merge after the moved run finished: Ana comes back, the run stays finished, on a Contact that is not in the trash, and nothing runs again', async () => {
    const after = note('Cleaning reminder sent');
    const wf = (await live(h, def([], [waitDays(2), after]))).id;
    const ana = await person('Ana', 'Ruiz');
    const lena = await person('Lena', 'Okafor');
    const run = await enrol(wf, ana);
    const entry = await merge(lena, ana);
    const own = ok<{ id: string }>(await owner().call('records.notes.create', { recordIds: [lena], body: 'Lena asked for a morning slot' }), "a person's Note on Lena after the merge").id;
    await days(3);
    const done = await read(run);
    expect({ status: done.status, on: done.record?.id, notes: await notesOn(wf) }, 'guard: the run finished on Lena').toEqual({ status: 'finished', on: lena, notes: { [lena]: 1 } });
    const undone = await undo(entry);
    expect(undone.ok, `the merge is undone: ${JSON.stringify(undone).slice(0, 400)}`).toBe(true);
    await days(1);
    const back = await read(run);
    const names = { [ana]: 'ana', [lena]: 'lena' };
    const notes = Object.fromEntries(Object.entries(await notesOn(wf)).map(([k, v]) => [names[k] ?? k, v]));
    const { rows } = await h.pools.migrator.query<{ record_id: string }>('SELECT record_id::text FROM record_note_records WHERE note_id = $1', [own]);
    const personNote = rows.map((r) => names[r.record_id] ?? r.record_id);
    const seen = JSON.stringify({ ana: await live_(ana), status: back.status, on: names[back.record?.id ?? ''] ?? back.record?.id, onLive: await live_(back.record?.id ?? ''), personNote, notes });
    expect(seen, "the finished run after the undo, and the Notes written on Lena after the merge").toBe(
      JSON.stringify({ ana: true, status: 'finished', on: names[back.record?.id ?? ''] ?? back.record?.id, onLive: true, personNote: ['lena'], notes: { lena: 1 } }),
    );
  }, 600_000);

  it("a person's move undone after the run went on: refused as edited since, the run left where it stands and nothing run twice", async () => {
    const w1 = waitDays(2);
    const skipped = note('Skipped by the move');
    const w2 = waitDays(1);
    const target = note('Moved past the first wait');
    const w3 = waitDays(4);
    const wf = (await live(h, def([], [w1, skipped, w2, target, w3]))).id;
    const sofia = await person('Sofia', 'Lindqvist');
    const run = await enrol(wf, sofia);
    ok(await owner().call('workflows.enrollments.move', { id: run, stepId: w2.id }), 'moving her on by hand');
    const { rows } = await h.pools.migrator.query<{ id: string }>("SELECT id FROM activity_log WHERE action = 'workflows.enrollments.move' AND undo_of IS NULL ORDER BY at DESC, id DESC LIMIT 1");
    expect(rows[0], 'guard: the move is logged').toBeTruthy();
    await days(2);
    const on = await read(run);
    expect({ at: on.currentStepId, notes: (await notesOn(wf))[sofia] }, 'guard: past the move, the step after it ran and she waits four days').toEqual({ at: w3.id, notes: 1 });
    const undone = await undo(rows[0]?.id as string);
    await days(1);
    const after = await read(run);
    expect(
      { refused: undone.ok ? 'ok' : undone.error.code, status: after.status, at: after.currentStepId, notes: (await notesOn(wf))[sofia] },
      `undo ${JSON.stringify(undone).slice(0, 300)}; log ${JSON.stringify(after.log.map((l) => [l.stepId, l.outcome]))}`,
    ).toEqual({ refused: 'invalid_input', status: 'active', at: w3.id, notes: 1 });
  }, 600_000);
});

describe("appointment.booked's itemKind", () => {
  async function byKind(): Promise<Record<'any' | 'appointment' | 'service' | 'rental', string>> {
    const out = {} as Record<'any' | 'appointment' | 'service' | 'rental', string>;
    for (const kind of ['any', 'appointment', 'service', 'rental'] as const) {
      out[kind] = await listening('appointment.booked', kind === 'any' ? {} : { itemKind: kind }, [note(`Booked [{{trigger.itemKind}}] for ${kind}`), tag(`booked ${key('m')}`)]);
    }
    return out;
  }
  async function took(wfs: Record<string, string>, contactId: string): Promise<string[]> {
    const any = await enrolled(wfs['any'] as string, contactId, 'the workflow with no item kind enrols the booker');
    await held(wfs['any'] as string, any.id);
    await settle(4);
    const out: string[] = [];
    for (const [kind, id] of Object.entries(wfs)) if (kind !== 'any' && (await runsOf(id, contactId)).length > 0) out.push(kind);
    return out;
  }
  const at = (day: string, time: string) => `${day}T${time}:00.000Z`;

  it('a plain booking is an appointment; a service menu Calendar booked alone and a visit are services; a rental is a rental, also on the menu', async () => {
    const wfs = await byKind();
    const day = freshDay(1);
    const plain = (await roomCalendar(h, { hours: allDay('UTC') }, 'UTC')).cal;
    const cleaning = (await roomCalendar(h, { name: `Bayside Dental cleaning ${key('c')}`, hours: allDay('UTC') }, 'UTC')).cal;
    const xray = (await roomCalendar(h, { name: `Bayside Dental x-ray ${key('c')}`, hours: allDay('UTC') }, 'UTC')).cal;
    const chair = (await roomCalendar(h, { name: `Spare treatment chair ${key('c')}`, preset: 'rental', rental: { perHour: usd(30), perDay: null, addOns: [] }, hours: allDay('UTC') }, 'UTC')).cal;
    const admin = rest(h, ADMIN);
    const services = [
      { calendarId: cleaning.id, price: usd(80), addOns: [] },
      { calendarId: xray.id, price: usd(40), addOns: [] },
    ];
    const withRental = await admin.call('calendars.menus.update', { categories: [{ name: 'Dental care', services: [...services, { calendarId: chair.id, price: usd(30), addOns: [] }] }] });
    if (!withRental.ok) ok(await admin.call('calendars.menus.update', { categories: [{ name: 'Dental care', services }] }), 'setting the service menu');
    const rosa = await person('Rosa', 'Delgado');
    const elena = await person('Elena', 'Sokolova');
    const priya = await person('Priya', 'Raman');
    const tomasz = await person('Tomasz', 'Nowak');
    await book(admin, { calendarId: plain.id, contactId: rosa, start: at(day, '09:00') }, 'Rosa booked on a plain Calendar');
    await book(admin, { calendarId: cleaning.id, contactId: elena, start: at(day, '10:00') }, "Elena booked on the menu's cleaning alone");
    await book(admin, { calendarId: cleaning.id, contactId: priya, start: at(day, '12:00'), services: [{ calendarId: cleaning.id, addOnIds: [] }, { calendarId: xray.id, addOnIds: [] }] }, 'Priya books a visit');
    await book(admin, { calendarId: chair.id, contactId: tomasz, start: at(day, '13:00'), end: at(day, '15:00') }, 'Tomasz rents the chair');
    const seen = { rosa: await took(wfs, rosa), elena: await took(wfs, elena), priya: await took(wfs, priya), tomasz: await took(wfs, tomasz) };
    expect(seen, `which workflows each booking started (the chair ${withRental.ok ? 'is' : 'is not'} on the menu)`).toEqual({ rosa: ['appointment'], elena: ['service'], priya: ['service'], tomasz: ['rental'] });
  }, 600_000);

  it("Birch's bookings, of every kind, enrol nobody in Acme's workflows", async () => {
    const wfs = await byKind();
    const day = freshDay(2);
    const birchAdmin = rest(h, 'Birch Admin', 'Birch');
    const room = ok<{ id: string }>(await birchAdmin.call('calendars.resources.create', { name: `Birch room ${key('r')}`, timeZone: 'UTC', hours: allDay('UTC') }), 'a Birch room').id;
    const cal = ok<{ id: string }>(
      await birchAdmin.call('calendars.create', { name: `Birch cleaning ${key('c')}`, timeZone: 'UTC', durationMinutes: 30, slotIntervalMinutes: 30, noticeMinutes: 0, windowDays: 1500, resources: { pick: 'all', resourceIds: [room] }, hours: allDay('UTC') }),
      'a Birch Calendar',
    ).id;
    const zyg = await person('Zygmunt', 'Nowak', {}, 'Birch');
    ok(await birchAdmin.call('calendars.bookings.create', { calendarId: cal, contactId: zyg, start: at(day, '09:00') }), 'a Birch booking');
    await settle(6);
    const counts: Record<string, number> = {};
    for (const [kind, id] of Object.entries(wfs)) counts[kind] = (await runsOf(id)).length;
    expect(counts, "Acme's workflows after Birch's booking").toEqual({ any: 0, appointment: 0, service: 0, rental: 0 });
  }, SLOW);
});

describe("offer.granted's courseId", () => {
  async function course(name: string): Promise<string> {
    const made = ok<{ id: string }>(await owner().call('memberships.courses.create', { name: `${name} ${key('c')}`, modules: [{ name: 'Start here', lessons: [{ name: 'Welcome', kind: 'text', body: 'What to expect at your first visit.' }] }] }), `the course ${name}`);
    ok(await owner().call('memberships.courses.publish', { id: made.id }), `publishing ${name}`);
    return made.id;
  }
  async function offer(name: string, courseIds: string[]): Promise<string> {
    const made = ok<{ id: string }>(await owner().call('memberships.offers.create', { name: `${name} ${key('o')}`, items: courseIds.map((id) => ({ kind: 'course', id })) }), `the Offer ${name}`);
    ok(await owner().call('memberships.offers.publish', { id: made.id }), `publishing ${name}`);
    return made.id;
  }

  it('an Offer opening two courses starts the workflow of each, not that of a course it does not open; a grant naming no courses starts only the Offer workflow', async () => {
    const aftercare = await course('Implant aftercare');
    const brushing = await course('Brushing for braces');
    const whitening = await course('Whitening at home');
    const plan = await offer('Patient club', [aftercare, brushing]);
    const wfs = {
      offer: await listening('offer.granted', { offerId: plan }, [note('Offer [{{trigger.courseIds}}]')]),
      aftercare: await listening('offer.granted', { courseId: aftercare }, [note('Aftercare [{{trigger.offerId}}]')]),
      brushing: await listening('offer.granted', { courseId: brushing }, [note('Brushing [{{trigger.offerId}}]')]),
      whitening: await listening('offer.granted', { courseId: whitening }, [note('Whitening [{{trigger.offerId}}]')]),
    };
    const rosa = await person('Rosa', 'Delgado');
    ok(await owner().call('memberships.entitlements.grant', { offerId: plan, contactIds: [rosa] }), 'granting Rosa the Patient club');
    const first = await enrolled(wfs.offer, rosa, "Rosa enrolled in the Offer's workflow");
    const text = await held(wfs.offer, first.id);
    expect(text.includes(aftercare) && text.includes(brushing), `guard: the grant hands both courses: ${text.slice(0, 600)}`).toBe(true);
    await settle(4);
    const rosaIn: Record<string, number> = {};
    for (const [name, id] of Object.entries(wfs)) rosaIn[name] = (await runsOf(id, rosa)).length;
    expect(rosaIn, "Rosa's grant").toEqual({ offer: 1, aftercare: 1, brushing: 1, whitening: 0 });
    const marcus = await person('Marcus', 'Whitfield');
    await raise('memberships.entitlement.granted', { contactId: marcus, offerId: plan, entitlementId: newId(), source: 'staff' }, { kind: 'contact', id: marcus });
    await enrolled(wfs.offer, marcus, "Marcus's old grant enrols him in the Offer's workflow");
    await settle(4);
    const marcusIn: Record<string, number> = {};
    for (const [name, id] of Object.entries(wfs)) marcusIn[name] = (await runsOf(id, marcus)).length;
    expect(marcusIn, "Marcus's grant naming no courses").toEqual({ offer: 1, aftercare: 0, brushing: 0, whitening: 0 });
  }, 600_000);
});

describe('phone-menu.reached', () => {
  let numbers = 0;
  const stamp = String(Date.now()).slice(-3);
  async function number(subAccount = 'Acme'): Promise<{ id: string; number: string }> {
    const n = `+1415555${stamp}${++numbers}`.slice(0, 12);
    return ok<{ id: string; number: string }>(await rest(h, OWNER, subAccount).call('phone-numbers.buy', { number: n, emergencyAddress: ADDRESS }), `buying ${n}`);
  }
  async function menu(numberId: string, name: string, extra: Record<string, unknown> = {}, subAccount = 'Acme'): Promise<string> {
    const d = rest(h, OWNER, subAccount);
    const made = ok<{ id: string }>(
      await d.call('ivr.create', { numberId, name, menu: { greeting: { text: 'Thanks for calling Bayside Dental. Press 1 for appointments.' }, options: [{ key: '1', target: { kind: 'voicemail' } }], holdMusic: true, retries: 1, noInput: { kind: 'voicemail' }, ...extra } }),
      `the menu ${name}`,
    );
    ok(await d.call('ivr.publish', { id: made.id }), `publishing ${name}`);
    return made.id;
  }
  let callers = 0;
  async function caller(first: string, last: string): Promise<{ id: string; phone: string }> {
    const phone = `+1617555${String(1000 + (Number(stamp) * 7 + ++callers) % 9000).padStart(4, '0')}`;
    return { id: await person(first, last, { phone }), phone };
  }
  const ring = async (from: string, to: string) => (await h.fakes.voice.ring({ from, to })).externalId;
  function closed() {
    const days = ['sun', 'mon', 'tue', 'wed', 'thu', 'fri', 'sat'] as const;
    const day = days[(new Date(h.clock.now()).getUTCDay() + 3) % 7] ?? 'mon';
    return { timeZone: 'UTC', weekly: [{ day, windows: [{ opens: '03:00', closes: '03:01' }] }], exceptions: [] };
  }
  const reached = (numberId: string, steps: Step[] = [waitDays(1), tag(`menu reached ${key('m')}`)]) => listening('phone-menu.reached', { channelAccountId: numberId }, steps);

  it('a call a menu takes enrols the caller with its ids, never the number; a blocked caller and one out of hours with no menu set start nothing', async () => {
    const line = await number();
    const front = await menu(line.id, 'Front desk');
    const wf = await reached(line.id);
    const rosa = await caller('Rosa', 'Delgado');
    await ring(rosa.phone, line.number);
    const run = await enrolled(wf, rosa.id, 'Rosa enrolled by her call reaching the menu');
    const text = await held(wf, run.id);
    expect({ menu: text.includes(front), number: text.includes(rosa.phone.slice(-7)) }, `what the call hands: ${text.slice(0, 600)}`).toEqual({ menu: true, number: false });
    const ben = await caller('Ben', 'Okafor');
    ok(await rest(h, ADMIN).call('phone-blocks.create', { number: ben.phone }), "blocking Ben's number");
    const blocked = await ring(ben.phone, line.number);
    expect((await callsFor(h, blocked)).map((c) => c.data['status']), 'guard: his call is rejected').toEqual(['rejected']);
    ok(await rest(h, ADMIN).call('phone-numbers.update', { id: line.id, routing: { hours: closed(), outsideHours: { kind: 'voicemail' } } }), 'the number closed, voicemail out of hours');
    const lena = await caller('Lena', 'Fischer');
    await ring(lena.phone, line.number);
    await settle(8);
    expect({ ben: (await runsOf(wf, ben.id)).length, lena: (await runsOf(wf, lena.id)).length }, 'a blocked call and one out of hours to voicemail').toEqual({ ben: 0, lena: 0 });
  }, SLOW);

  it("out of hours, the number's after-hours menu takes the call: the run is handed that menu's id", async () => {
    const line = await number();
    const day = await menu(line.id, 'Daytime');
    const night = await menu(line.id, 'After hours');
    const wf = await reached(line.id);
    ok(await rest(h, ADMIN).call('phone-numbers.update', { id: line.id, routing: { hours: closed(), outsideHours: { kind: 'menu', ivrId: night } } }), 'the number closed, its after-hours menu out of hours');
    const rosa = await caller('Rosa', 'Delgado');
    await ring(rosa.phone, line.number);
    const run = await enrolled(wf, rosa.id, 'Rosa enrolled by her call out of hours');
    const text = await held(wf, run.id);
    expect({ night: text.includes(night), day: text.includes(day) }, `the menu handed: ${text.slice(0, 600)}`).toEqual({ night: true, day: false });
  }, SLOW);

  it("regression: a menu outside its own hours, set to voicemail then, takes no call and starts nothing", async () => {
    const line = await number();
    await menu(line.id, 'Weekday menu', { hours: closed(), outsideHours: { kind: 'voicemail' } });
    const wf = await reached(line.id);
    const rosa = await caller('Rosa', 'Delgado');
    const carrierId = await ring(rosa.phone, line.number);
    await settle(8);
    const heard = h.fakes.voice.calls.find((c) => c.id === carrierId)?.heard ?? [];
    expect((await runsOf(wf, rosa.id)).length, `a call outside the menu's hours starts a run (the caller heard ${JSON.stringify(heard)})`).toBe(0);
  }, SLOW);

  it("the run ends with its call, and another call's end leaves it running", async () => {
    const line = await number();
    await menu(line.id, 'Front desk');
    const wf = await reached(line.id);
    const rosa = await caller('Rosa', 'Delgado');
    const first = await ring(rosa.phone, line.number);
    const run = await enrolled(wf, rosa.id, 'Rosa enrolled by her first call');
    await rest_(run.id);
    const second = await ring(rosa.phone, line.number);
    await settle(3);
    await h.fakes.voice.hangup(second);
    await settle(6);
    const during = await read(run.id);
    expect({ status: during.status, runs: (await runsOf(wf, rosa.id)).length }, 'guard: her second call ended, the first goes on').toEqual({ status: 'active', runs: 1 });
    await h.fakes.voice.hangup(first);
    const after = await rest_(run.id, (e) => e.status !== 'active');
    expect({ status: after.status, endReason: after.endReason }, 'her first call ends: so does its run').toEqual({ status: 'ended', endReason: 'call ended' });
  }, SLOW);

  it("another Sub-account's number named in a trigger is refused; a workflow on another Sub-account's menu is refused or starts nothing here", async () => {
    const birchLine = await number('Birch');
    const birchMenu = await menu(birchLine.id, 'Birch front desk', {}, 'Birch');
    const attempt = async (name: string, options: Record<string, unknown>): Promise<{ said: string; id: string | null }> => {
      const made = await rest(h, SAM).call('workflows.create', { name: `${name} ${key('w')}`, type: 'marketing', from: def([{ kind: 'phone-menu.reached', options }], [tag('reached')]) });
      if (!made.ok) return { said: made.error.code, id: null };
      const id = (made.data as { id: string }).id;
      const published = await rest(h, SAM).call('workflows.publish', { id });
      return { said: codeOf(published), id: published.ok ? id : null };
    };
    const byNumber = await attempt('Calls to the Birch line', { channelAccountId: birchLine.id });
    const byMenu = await attempt('Calls to the Birch menu', { ivrId: birchMenu });
    const line = await number();
    await menu(line.id, 'Front desk');
    const any = await reached(line.id);
    const rosa = await caller('Rosa', 'Delgado');
    await ring(rosa.phone, line.number);
    await enrolled(any, rosa.id, "guard: Acme's call reaches Acme's menu");
    await settle(4);
    const menuRuns = byMenu.id === null ? byMenu.said : (await runsOf(byMenu.id)).length;
    expect({ number: ['not_found', 'invalid_input'].includes(byNumber.said), menu: menuRuns }, `on Birch's number: ${byNumber.said}; on Birch's menu: ${byMenu.said}`).toEqual({ number: true, menu: byMenu.id === null ? byMenu.said : 0 });
  }, SLOW);
});

describe('trigger facts a publisher may not see', () => {
  it("regression: a form answer for a field the publisher's Role hides is not handed", async () => {
    const field = ok<{ key: string }>(await owner().call('custom-fields.create', { kind: 'contact', name: `Insurance member number ${key('f')}`, type: 'text' }), 'the field').key;
    const value = `BX-${key('v')}`;
    const rosa = await person('Rosa', 'Delgado', { fields: { [field]: value } });
    await asRole(h, SAM, { rights: every(), hiddenFields: [field] }, async () => {
      const wf = await listening('form.submitted', {}, [note(`Form in: [{{trigger.answers.${field}}}]`)]);
      const seen = JSON.stringify(await rest(h, SAM).call('contacts.get', { id: rosa }));
      expect(seen.includes(value), "guard: Sam's Role hides the field on Rosa").toBe(false);
      await raise('sites.form.submitted', { formId: newId(), kind: 'form', contactId: rosa, submissionId: newId(), answers: { firstName: 'Rosa', [field]: value }, page: 'https://baysidedental.example/new-patient' }, { kind: 'contact', id: rosa });
      const run = await enrolled(wf, rosa, 'Rosa enrolled by her form');
      const text = await held(wf, run.id);
      expect(text.includes('new-patient'), `guard: the form's page is handed: ${text.slice(0, 400)}`).toBe(true);
      expect(text.includes(value.toLowerCase()), `the hidden field's answer reaches the workflow: ${text.slice(0, 900)}`).toBe(false);
    });
  }, SLOW);

  it("regression: a call's transcript is not handed to a publisher whose Role may not read calls", async () => {
    const rosa = await person('Rosa', 'Delgado');
    await asRole(h, SAM, { rights: every(['conversations', 'phone']) }, async () => {
      const wf = await listening('call.transcript-ready', {}, [note('Call notes: [{{trigger.transcript}}]')]);
      expect(codeOf(await rest(h, SAM).call('conversations.list', {})), 'guard: Sam may not read conversations or calls').toBe('forbidden');
      const callId = newId();
      await raise('calls.transcript-ready', { callId, contactId: rosa, transcript: 'My member number is BX 4471 and the pain is on the lower left molar.' }, { kind: 'call', id: callId });
      const run = await enrolled(wf, rosa, 'Rosa enrolled by her transcript');
      const text = await held(wf, run.id);
      expect(text.includes(callId), `guard: the call's id is handed: ${text.slice(0, 400)}`).toBe(true);
      expect(text.includes('lower left molar'), `the transcript reaches the workflow: ${text.slice(0, 900)}`).toBe(false);
    });
  }, SLOW);

  it("regression: a cancel's reason is not handed to a publisher whose Role may not see Calendars", async () => {
    const cal = (await roomCalendar(h, { hours: allDay('UTC') }, 'UTC')).cal;
    const rosa = await person('Rosa', 'Delgado');
    const booking = await book(rest(h, ADMIN), { calendarId: cal.id, contactId: rosa, start: `${freshDay(3)}T09:00:00.000Z` }, 'Rosa booked');
    await asRole(h, SAM, { rights: every(['calendars']) }, async () => {
      const wf = await listening('appointment.cancelled', {}, [note('Cancelled: [{{trigger.reason}}]')]);
      expect(codeOf(await rest(h, SAM).call('calendars.bookings.get', { id: booking.id })), 'guard: Sam may not read bookings').toBe('forbidden');
      ok(await rest(h, ADMIN).call('calendars.bookings.cancel', { id: booking.id, reason: 'Rosa is having chemotherapy that week' }), 'cancelling with a reason');
      const run = await enrolled(wf, rosa, 'Rosa enrolled by the cancel');
      const text = await held(wf, run.id);
      expect(text.includes(booking.id), `guard: the booking's id is handed: ${text.slice(0, 400)}`).toBe(true);
      expect(text.includes('chemotherapy'), `the reason reaches the workflow: ${text.slice(0, 900)}`).toBe(false);
    });
  }, SLOW);

  it("regression: a document's decline reason is not handed to a publisher whose Role may not see Payments", async () => {
    const rosa = await person('Rosa', 'Delgado');
    await asRole(h, SAM, { rights: every(['payments']) }, async () => {
      const wf = await listening('document.declined', {}, [note('Declined: [{{trigger.reason}}]')]);
      expect(codeOf(await rest(h, SAM).call('payments.documents.list', {})), 'guard: Sam may not read documents').toBe('forbidden');
      const documentId = newId();
      await raise('payments.document.declined', { documentId, contactId: rosa, templateId: null, title: 'Treatment plan and estimate', reason: 'I cannot afford the crown after my divorce' }, { kind: 'contact', id: rosa });
      const run = await enrolled(wf, rosa, 'Rosa enrolled by her decline');
      const text = await held(wf, run.id);
      expect(text.includes(documentId), `guard: the document's id is handed: ${text.slice(0, 400)}`).toBe(true);
      expect(text.includes('divorce'), `the reason reaches the workflow: ${text.slice(0, 900)}`).toBe(false);
    });
  }, SLOW);

  it("a review from no known Contact hands its ids and rating, never the review's words", async () => {
    const wf = await listening('review.received', {}, [waitDays(1)]);
    const reviewId = newId();
    await raise('reputation.review.received', {
      reviewId,
      rating: 2,
      site: 'google',
      sourceId: null,
      contactId: null,
      notify: { userIds: [], kind: 'record.changed', title: 'New 2-star review on Google', body: 'The hygienist was rough and nobody called me back about the bleeding.', recordId: reviewId },
    });
    const run = await enrolled(wf, undefined, 'the review starts a run without a Record');
    const text = await held(wf, run.id);
    expect(text.includes(reviewId), `guard: the review's id is handed: ${text.slice(0, 400)}`).toBe(true);
    expect(text.includes('bleeding'), `the review's words reach the workflow: ${text.slice(0, 900)}`).toBe(false);
  }, SLOW);

  it("regression: a new Contact's source is not handed to a publisher whose Role hides the source field", async () => {
    await asRole(h, SAM, { rights: every(), hiddenFields: ['source'] }, async () => {
      const wf = await listening('contact.created', {}, [note('New patient from [{{trigger.source}}]')]);
      const rosa = await person('Rosa', 'Delgado', { source: 'Harborview Orthodontics referral' });
      const seen = JSON.stringify(await rest(h, SAM).call('contacts.get', { id: rosa }));
      expect(seen.includes('Harborview'), "guard: Sam's Role hides Rosa's source").toBe(false);
      const run = await enrolled(wf, rosa, 'Rosa enrolled as a new Contact');
      const text = await held(wf, run.id);
      expect(text.includes(rosa), `guard: the run is Rosa's: ${text.slice(0, 300)}`).toBe(true);
      expect(text.includes('harborview'), `the source reaches the workflow: ${text.slice(0, 900)}`).toBe(false);
    });
  }, SLOW);
});

describe("a notice's words reach no trigger", () => {
  it('{{trigger.notify}} and {{trigger.attention}} read nothing on any trigger an event with them starts', async () => {
    const rosa = await person('Rosa', 'Delgado');
    const words = { notify: { userIds: [], kind: 'message.new', title: 'Rosa wrote in', body: 'Is the whitening offer still on for my sister?' }, attention: { title: 'Card declined', body: 'Update the card ending 4242 before Friday' } };
    const on = { kind: 'contact', id: rosa };
    const cases: [string, string, JsonObject, boolean][] = [
      ['message.received', 'conversations.message.received', { contactId: rosa, channel: 'sms', body: 'Hello', messageId: newId() }, true],
      ['message.failed', 'conversations.message.status', { contactId: rosa, status: 'failed', channel: 'sms', messageId: newId(), errorCode: 'unreachable' }, true],
      ['invoice.paid', 'payments.invoice.paid', { contactId: rosa, invoiceId: newId() }, true],
      ['refund.made', 'payments.refund.made', { contactId: rosa, refundId: newId() }, true],
      ['order.placed', 'payments.order.placed', { contactId: rosa, orderId: newId() }, true],
      ['order.fulfilled', 'payments.order.fulfilled', { contactId: rosa, orderId: newId() }, true],
      ['subscription.payment-failed', 'payments.subscription.payment-failed', { contactId: rosa, subscriptionId: newId(), reason: 'card_declined' }, true],
      ['document.viewed', 'payments.document.viewed', { contactId: rosa, documentId: newId() }, true],
      ['appointment.cancelled', 'calendars.booking.cancelled', { contactId: rosa, bookingId: newId(), calendarId: newId() }, true],
      ['call.transcript-ready', 'calls.transcript-ready', { contactId: rosa, callId: newId(), transcript: 'Hello' }, true],
      ['call.ended', 'calls.ended', { contactId: rosa, callId: newId(), status: 'completed', talkSeconds: 40 }, true],
      ['form.submitted', 'sites.form.submitted', { contactId: rosa, formId: newId(), kind: 'form', answers: { firstName: 'Rosa' } }, true],
      ['cart.added', 'sites.cart.added', { contactId: rosa, productId: newId(), url: 'https://baysidedental.example/shop/brush' }, true],
      ['review.received', 'reputation.review.received', { contactId: rosa, reviewId: newId(), rating: 5, site: 'google' }, true],
      ['video-testimonial.received', 'reputation.video-testimonial.received', { contactId: rosa, testimonialId: newId() }, true],
      ['portal.file-uploaded', 'memberships.portal.file-uploaded', { contactId: rosa, fileId: newId(), name: 'x-ray.pdf' }, true],
      ['group.post-created', 'memberships.post.created', { contactId: rosa, communityId: newId(), postId: newId() }, true],
      ['social-post.published', 'marketing.social-post.published', { postId: newId(), status: 'published' }, false],
    ];
    const results: Record<string, string> = {};
    for (const [kind, type, data, withRecord] of cases) {
      const wf = await listening(kind, {}, withRecord ? [note('Notice [{{trigger.notify}}] attention [{{trigger.attention}}] body [{{trigger.notify.body}}]')] : [waitDays(1)], OWNER);
      await raise(type, { ...data, ...words }, withRecord ? on : undefined);
      const run = await runOf(wf, withRecord ? rosa : undefined, 20);
      if (run === null) {
        results[kind] = 'not started';
        continue;
      }
      const text = await held(wf, run.id);
      results[kind] = text.includes('whitening offer') || text.includes('ending 4242') ? `handed: ${text.slice(0, 300)}` : 'clean';
    }
    const started = Object.values(results).filter((r) => r !== 'not started').length;
    expect(started, `guard: most events started their workflow: ${JSON.stringify(results)}`).toBeGreaterThanOrEqual(12);
    expect(Object.entries(results).filter(([, r]) => r.startsWith('handed')), 'triggers handed a notice\'s words').toEqual([]);
  }, 900_000);
});
