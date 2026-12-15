// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import AxeBuilder from '@axe-core/playwright';
import { newId } from '@mados/shared';
import { addDays, dateOf, instantAt, type LocalDate } from '@mados/shared/local-time';
import { fileURLToPath } from 'node:url';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import { acceptanceTemplate } from '../src/acceptance/index.ts';
import { boot, type Driver, type Harness } from '../src/index.ts';
import { OWNER, entryOf, ok, rest } from './attack-records.ts';
import { key, said } from './attack-workflows.ts';

const LONG = 8 * 60_000;
const MINUTE = 60_000;
const HOUR = 60 * MINUTE;
const DAY = 24 * HOUR;
const TAG = newId().slice(-5).toLowerCase();
const SHOTS = fileURLToPath(new URL('../.check/screens/', import.meta.url));

let h: Harness;
beforeAll(async () => {
  h = await boot({ template: await acceptanceTemplate(), engine: true });
}, 10 * 60_000);
afterAll(async () => {
  await h?.close();
});

const owner = (): Driver => rest(h, OWNER, 'Acme');

const PATIENTS: readonly [string, string][] = [
  ['Rosa', 'Delgado'],
  ['Marcus', 'Bell'],
  ['Elena', 'Sokolova'],
  ['Priya', 'Natarajan'],
  ['Tom', 'Fischer'],
  ['Hannah', 'Okafor'],
];
let met = 0;

async function patient(tag: string, more: Record<string, unknown> = {}): Promise<string> {
  const n = met++;
  const [firstName, lastName] = PATIENTS[n % PATIENTS.length] ?? ['Rosa', 'Delgado'];
  const email = `${firstName}.${lastName}.${TAG}${n}@baysidedental.example`.toLowerCase();
  const id = ok<{ id: string }>(await owner().call('contacts.create', { firstName, lastName, email, ...more }), `adding ${firstName} ${lastName}`).id;
  ok(await owner().call('records.tags.add', { recordId: id, tags: [tag] }), `tagging ${firstName}`);
  return id;
}

let lists = 0;
async function recallList(): Promise<{ tag: string; listId: string; patients: string[] }> {
  const tag = `winter-check-${TAG}-${++lists}`;
  const listId = ok<{ id: string }>(await owner().call('records.smart-lists.save', { name: `Winter check-up ${tag}`, kind: 'contact', filter: { field: 'tags', op: 'is', value: tag } }), 'saving the list').id;
  return { tag, listId, patients: [await patient(tag), await patient(tag)] };
}

interface Problem {
  stepId: string | null;
  triggerId: string | null;
  path: string;
  message: string;
}

let flows = 0;
async function onceDraft(listId: string, options: Record<string, unknown>, settings: Record<string, unknown> = {}): Promise<{ id: string; triggerId: string }> {
  const rest = { id: key('rest'), kind: 'wait', for: { amount: 30, unit: 'days' }, next: null };
  const note = { id: key('note'), kind: 'note', body: 'Winter check-up reminder sent', next: rest.id };
  const triggerId = key('t');
  const from = { format: 1, triggers: [{ id: triggerId, kind: 'schedule', options: { every: 'once', smartListId: listId, ...options }, filter: null, start: note.id }], steps: [note, rest], settings };
  const id = ok<{ id: string }>(await owner().call('workflows.create', { name: `Winter check-up ${TAG}-${++flows}`, type: 'marketing', from }), 'making the workflow').id;
  return { id, triggerId };
}

const publish = async (id: string): Promise<Problem[]> => ok<{ warnings: Problem[] }>(await owner().call('workflows.publish', { id }), 'publishing it').warnings;
const unpublish = async (id: string) => ok(await owner().call('workflows.unpublish', { id }), 'unpublishing it');

async function starts(workflowId: string, ids: readonly string[]): Promise<number[]> {
  const { rows } = await h.pools.admin.query<{ record_id: string }>('SELECT record_id::text FROM workflow_enrollments WHERE workflow_id = $1 AND NOT test AND deleted_at IS NULL', [workflowId]);
  return ids.map((id) => rows.filter((r) => r.record_id === id).length);
}

async function planned(workflowId: string): Promise<string | null> {
  const { rows } = await h.pools.admin.query<{ in_ms: string }>("SELECT (extract(epoch FROM run_at - now()) * 1000)::bigint::text AS in_ms FROM engine.scheduled_event WHERE key LIKE 'workflows.timed:' || $1 || ':%'", [workflowId]);
  const row = rows[0];
  if (rows.length > 1) return `${rows.length} planned`;
  return row ? new Date(Math.round((h.clock.now() + Number(row.in_ms)) / MINUTE) * MINUTE).toISOString() : null;
}

async function until(at: number): Promise<void> {
  const gap = at - h.clock.now();
  if (gap > 0) await h.clock.advance(gap);
  await h.engine?.settle();
}

function timeIn(at: number, zone: string): string {
  const parts = new Intl.DateTimeFormat('en-GB', { timeZone: zone, hour: '2-digit', minute: '2-digit', hourCycle: 'h23' }).formatToParts(new Date(at));
  return `${parts.find((p) => p.type === 'hour')?.value ?? '00'}:${parts.find((p) => p.type === 'minute')?.value ?? '00'}`;
}

function nextAt(time: string, zone: string, after: number): number {
  const today = dateOf(after, zone);
  return [today, addDays(today, 1), addDays(today, 2)].map((d) => instantAt(d, time, zone)).find((at) => at > after) ?? Number.NaN;
}

async function withAcmeZone<T>(zone: string, fn: () => Promise<T>): Promise<T> {
  const before = ok<{ value: unknown }>(await owner().call('settings.get', { key: 'general.time-zone' }), "reading Acme's time zone").value;
  ok(await owner().call('settings.general.set', { key: 'general.time-zone', value: zone }), `putting Acme on ${zone}`);
  try {
    return await fn();
  } finally {
    ok(await owner().call('settings.general.set', { key: 'general.time-zone', value: typeof before === 'string' ? before : 'UTC' }), "putting Acme's zone back");
    await h.engine?.settle();
  }
}

async function asSavedBeforeTheDay(workflowId: string, number: number): Promise<void> {
  await h.pools.admin.query(
    `UPDATE workflow_versions SET definition = jsonb_set(definition, '{triggers,0,options}', (definition #> '{triggers,0,options}') - 'date')
      WHERE workflow_id = $1 AND number = $2`,
    [workflowId, number],
  );
}

async function storedDay(workflowId: string, number: number): Promise<string | null> {
  const { rows } = await h.pools.admin.query<{ day: string | null }>("SELECT definition #>> '{triggers,0,options,date}' AS day FROM workflow_versions WHERE workflow_id = $1 AND number = $2", [workflowId, number]);
  return rows[0]?.day ?? null;
}

async function onceOnly(workflowId: string, tag: string, patients: readonly string[], start: number) {
  const late = await patient(tag);
  await until(start + DAY + 5_000);
  return { starts: await starts(workflowId, [...patients, late]), planned: await planned(workflowId) };
}
const ONCE = { starts: [1, 1, 0], planned: null };

describe('a schedule set to run once, on its day', () => {
  it("runs on its day at its time in the workflow's zone (Pacific/Auckland, a day ahead of UTC's date then): nobody at the first 09:00 after the publish nor until its day's, each patient on the list once at its day's 09:00, and nobody again", async () => {
    const zone = 'Pacific/Auckland';
    const { tag, listId, patients } = await recallList();
    const now = h.clock.now();
    const day = addDays(dateOf(now, zone), 2);
    const start = instantAt(day, '09:00', zone);
    const first = nextAt('09:00', zone, now + MINUTE);
    const wf = await onceDraft(listId, { date: day, at: '09:00' }, { timeZone: zone });
    const warnings = await publish(wf.id);
    const plannedAt = await planned(wf.id);
    await until(first + 5_000);
    const atFirst = await starts(wf.id, patients);
    await until(start - 5_000);
    const justBefore = await starts(wf.id, patients);
    await until(start + 5_000);
    const atStart = await starts(wf.id, patients);
    const after = await onceOnly(wf.id, tag, patients, start);
    await unpublish(wf.id);
    expect({ warnings, plannedAt, atFirst, justBefore, atStart, after }).toEqual({ warnings: [], plannedAt: new Date(start).toISOString(), atFirst: [0, 0], justBefore: [0, 0], atStart: [1, 1], after: ONCE });
    expect({ utcDay: dateOf(start, 'UTC') === day, firstBefore: first < start - HOUR }, "guard: the start's UTC date is not its day, and the first 09:00 came well before it").toEqual({ utcDay: false, firstBefore: true });
  }, LONG);

  it("regression: in the Sub-account's zone when the workflow keeps none (Acme on America/Los_Angeles): nobody at its day's 09:00 UTC, each patient once at its day's 09:00 there", async () => {
    const zone = 'America/Los_Angeles';
    const { tag, listId, patients } = await recallList();
    const seen = await withAcmeZone(zone, async () => {
      const now = h.clock.now();
      const day = addDays(dateOf(now, zone), 1);
      const start = instantAt(day, '09:00', zone);
      const wf = await onceDraft(listId, { date: day, at: '09:00' });
      const warnings = await publish(wf.id);
      const plannedAt = await planned(wf.id);
      await until(instantAt(day, '09:00', 'UTC') + 5_000);
      const atUtc = await starts(wf.id, patients);
      await until(start + 5_000);
      const atStart = await starts(wf.id, patients);
      const after = await onceOnly(wf.id, tag, patients, start);
      await unpublish(wf.id);
      return { warnings, plannedAt: plannedAt === new Date(start).toISOString(), atUtc, atStart, after };
    });
    expect(seen).toEqual({ warnings: [], plannedAt: true, atUtc: [0, 0], atStart: [1, 1], after: ONCE });
  }, LONG);
  for (const zone of ['America/Los_Angeles', 'Asia/Tokyo'] as const) {
    it(`regression: a daily schedule in the Sub-account's zone (Acme on ${zone}, the workflow keeping none): its first start runs at 09:00 there, each patient once, and the next is planned at 09:00 there the day after`, async () => {
      const { listId, patients } = await recallList();
      const seen = await withAcmeZone(zone, async () => {
        const start = nextAt('09:00', zone, h.clock.now() + MINUTE);
        const wf = await onceDraft(listId, { every: 'daily', at: '09:00' });
        await publish(wf.id);
        await until(start - 5_000);
        const justBefore = await starts(wf.id, patients);
        await until(start + 5_000);
        const out = { justBefore, atStart: await starts(wf.id, patients), next: await planned(wf.id), expectedNext: new Date(instantAt(addDays(dateOf(start, zone), 1), '09:00', zone)).toISOString() };
        await unpublish(wf.id);
        return out;
      });
      expect(seen).toEqual({ justBefore: [0, 0], atStart: [1, 1], next: seen.expectedNext, expectedNext: seen.expectedNext });
    }, LONG);
  }

  it("regression: a daily schedule held by a scheduled pause in the Sub-account's zone (Acme on Asia/Tokyo, the workflow keeping none): resumed at the pause's end, its next start is planned at 09:00 there, and runs then, each patient once", async () => {
    const zone = 'Asia/Tokyo';
    const { listId, patients } = await recallList();
    const seen = await withAcmeZone(zone, async () => {
      await until(nextAt('09:15', zone, h.clock.now()));
      const start = nextAt('09:00', zone, h.clock.now());
      const wf = await onceDraft(listId, { every: 'daily', at: '09:00' });
      await publish(wf.id);
      const now = h.clock.now();
      const from = new Date(Math.ceil((now + 5 * MINUTE) / MINUTE) * MINUTE);
      const to = new Date(from.getTime() + 2 * HOUR);
      ok(await owner().call('workflows.scheduled-pauses.update', { pauses: [{ name: `Staff training ${TAG}`, from: from.toISOString(), to: to.toISOString(), workflowIds: [wf.id] }] }), 'pausing it for staff training');
      await until(from.getTime() + MINUTE);
      const during = ok<{ status: string }>(await owner().call('workflows.get', { id: wf.id }), 'reading it').status;
      await until(to.getTime() + MINUTE);
      const resumed = ok<{ status: string }>(await owner().call('workflows.get', { id: wf.id }), 'reading it').status;
      const plannedAt = await planned(wf.id);
      await until(start - 5_000);
      const justBefore = await starts(wf.id, patients);
      await until(start + 5_000);
      const atStart = await starts(wf.id, patients);
      ok(await owner().call('workflows.scheduled-pauses.update', { pauses: [] }), 'clearing the pauses');
      await unpublish(wf.id);
      return { during, resumed, plannedAt, justBefore, atStart, start: new Date(start).toISOString() };
    });
    expect(seen).toEqual({ during: 'paused', resumed: 'published', plannedAt: seen.start, justBefore: [0, 0], atStart: [1, 1], start: seen.start });
  }, LONG);

  async function birthdays(time: 'sub-account' | 'contact') {
    const zone = 'Pacific/Auckland';
    const tag = `birthday-${TAG}-${time}`;
    return withAcmeZone(zone, async () => {
      const day = addDays(dateOf(h.clock.now(), zone), 1);
      const birthday = `1990-${day.slice(5)}`;
      const start = instantAt(day, '09:00', zone);
      const before = await patient(tag);
      ok(await owner().call('contacts.update', { id: before, dateOfBirth: birthday }), 'saving her birthday');
      const rest = { id: key('rest'), kind: 'wait', for: { amount: 30, unit: 'days' }, next: null };
      const note = { id: key('note'), kind: 'note', body: 'Happy birthday from the practice', next: rest.id };
      const from = { format: 1, triggers: [{ id: key('t'), kind: 'record.date', options: { field: 'dateOfBirth', offsetDays: 0, at: '09:00', yearly: true }, filter: null, start: note.id }], steps: [note, rest], settings: { timeZone: time } };
      const wf = ok<{ id: string }>(await owner().call('workflows.create', { name: `Birthday ${TAG} ${time}`, type: 'marketing', from }), 'making the workflow').id;
      await publish(wf);
      const after = await patient(tag);
      ok(await owner().call('contacts.update', { id: after, dateOfBirth: birthday }), 'saving her birthday after the publish');
      await h.engine?.settle();
      const zones = await Promise.all([before, after].map(async (id) => ok<{ timeZone: string | null }>(await owner().call('contacts.get', { id }), 'reading her').timeZone ?? null));
      await until(start - 5_000);
      const justBefore = await starts(wf, [before, after]);
      await until(start + 5_000);
      const atStart = await starts(wf, [before, after]);
      await unpublish(wf);
      return { utcDay: dateOf(start, 'UTC') === day, zones, justBefore, atStart };
    });
  }
  const ON_HER_DAY = { utcDay: false, zones: [null, null], justBefore: [0, 0], atStart: [1, 1] };

  it("regression: a birthday on the Sub-account's time (Acme on Pacific/Auckland): each patient starts on her birthday there at 09:00, whether her birthday was saved before the publish or after it, and not before", async () => {
    expect(await birthdays('sub-account')).toEqual(ON_HER_DAY);
  }, LONG);

  it("regression: a birthday on the Contact's time (the default), its patients keeping no zone of their own (Acme on Pacific/Auckland): each starts on her birthday at 09:00 in the Sub-account's zone", async () => {
    expect(await birthdays('contact')).toEqual(ON_HER_DAY);
  }, LONG);

  const tokyoMobile = () => `+8190${String(Math.floor(Math.random() * 1e8)).padStart(8, '0')}`;

  async function plannedFor(workflowId: string, ids: readonly string[]): Promise<(string | null)[]> {
    const { rows } = await h.pools.admin.query<{ key: string; in_ms: string }>(
      "SELECT key, (extract(epoch FROM run_at - now()) * 1000)::bigint::text AS in_ms FROM engine.scheduled_event WHERE key LIKE 'workflows.timed:' || $1 || ':%'",
      [workflowId],
    );
    return ids.map((id) => {
      const row = rows.find((r) => r.key.endsWith(`:${id}`));
      return row ? new Date(Math.round((h.clock.now() + Number(row.in_ms)) / MINUTE) * MINUTE).toISOString() : null;
    });
  }

  async function birthdayFlow(name: string): Promise<string> {
    const rest = { id: key('rest'), kind: 'wait', for: { amount: 30, unit: 'days' }, next: null };
    const note = { id: key('note'), kind: 'note', body: 'Happy birthday from the practice', next: rest.id };
    const from = { format: 1, triggers: [{ id: key('t'), kind: 'record.date', options: { field: 'dateOfBirth', offsetDays: 0, at: '09:00', yearly: true }, filter: null, start: note.id }], steps: [note, rest], settings: { timeZone: 'contact' } };
    const wf = ok<{ id: string }>(await owner().call('workflows.create', { name: `Birthday ${TAG} ${name}`, type: 'marketing', from }), 'making the workflow').id;
    expect(await publish(wf)).toEqual([]);
    return wf;
  }

  const zonesOf = async (ids: readonly string[]) => Promise.all(ids.map(async (id) => ok<{ timeZone: string | null }>(await owner().call('contacts.get', { id }), 'reading her').timeZone ?? null));

  it("a birthday on the Contact's time, its patients keeping no zone of their own but a Tokyo mobile (+81 90 …), Acme on Pacific/Auckland: each starts on her birthday at 09:00 in Tokyo, whether her birthday was saved before the publish or after it; nobody at 09:00 in Auckland that day, nor before 09:00 in Tokyo", async () => {
    const tag = `birthday-${TAG}-tokyo`;
    const seen = await withAcmeZone('Pacific/Auckland', async () => {
      const day = addDays(dateOf(h.clock.now(), 'Pacific/Auckland'), 1);
      const birthday = `1988-${day.slice(5)}`;
      const start = instantAt(day, '09:00', 'Asia/Tokyo');
      const auckland = instantAt(day, '09:00', 'Pacific/Auckland');
      const before = await patient(tag, { phone: tokyoMobile() });
      ok(await owner().call('contacts.update', { id: before, dateOfBirth: birthday }), 'saving her birthday');
      const wf = await birthdayFlow('tokyo');
      const after = await patient(tag, { phone: tokyoMobile() });
      ok(await owner().call('contacts.update', { id: after, dateOfBirth: birthday }), 'saving her birthday after the publish');
      await h.engine?.settle();
      const zones = await zonesOf([before, after]);
      const plannedAt = await plannedFor(wf, [before, after]);
      await until(auckland + 5_000);
      const atAuckland = await starts(wf, [before, after]);
      await until(start - 5_000);
      const justBefore = await starts(wf, [before, after]);
      await until(start + 5_000);
      const atStart = await starts(wf, [before, after]);
      await unpublish(wf);
      return { zones, plannedAt, atAuckland, justBefore, atStart, start: new Date(start).toISOString(), guard: { tokyoAfterAuckland: start - auckland >= 2 * HOUR, beforeUtc: start < instantAt(day, '09:00', 'UTC') } };
    });
    expect(seen).toEqual({ zones: [null, null], plannedAt: [seen.start, seen.start], atAuckland: [0, 0], justBefore: [0, 0], atStart: [1, 1], start: seen.start, guard: { tokyoAfterAuckland: true, beforeUtc: true } });
  }, LONG);

  it("a birthday on the Contact's time, planned while Acme is on Pacific/Auckland, then Acme moved to America/Los_Angeles: a patient keeping no zone and no phone is planned again at 09:00 on her birthday in Los Angeles and starts then, nobody at 09:00 in Auckland nor at 09:00 UTC that day; a patient with a Tokyo mobile keeps her 09:00 in Tokyo", async () => {
    const tag = `birthday-${TAG}-moved`;
    const seen = await withAcmeZone('Pacific/Auckland', async () => {
      const day = addDays(dateOf(h.clock.now(), 'Pacific/Auckland'), 1);
      const birthday = `1992-${day.slice(5)}`;
      const at = (zone: string) => instantAt(day, '09:00', zone);
      const plain = await patient(tag);
      const mobile = await patient(tag, { phone: tokyoMobile() });
      for (const id of [plain, mobile]) ok(await owner().call('contacts.update', { id, dateOfBirth: birthday }), 'saving her birthday');
      const wf = await birthdayFlow('moved');
      const plannedFirst = await plannedFor(wf, [plain, mobile]);
      ok(await owner().call('settings.general.set', { key: 'general.time-zone', value: 'America/Los_Angeles' }), 'moving Acme to Los Angeles');
      await h.engine?.settle();
      const plannedAfter = await plannedFor(wf, [plain, mobile]);
      await until(at('Pacific/Auckland') + 5_000);
      const atAuckland = await starts(wf, [plain, mobile]);
      await until(at('Asia/Tokyo') + 5_000);
      const atTokyo = await starts(wf, [plain, mobile]);
      await until(at('UTC') + 5_000);
      const atUtc = await starts(wf, [plain, mobile]);
      await until(at('America/Los_Angeles') - 5_000);
      const justBefore = await starts(wf, [plain, mobile]);
      await until(at('America/Los_Angeles') + 5_000);
      const atStart = await starts(wf, [plain, mobile]);
      const zones = await zonesOf([plain, mobile]);
      await unpublish(wf);
      const iso = (zone: string) => new Date(at(zone)).toISOString();
      return { zones, plannedFirst, plannedAfter, atAuckland, atTokyo, atUtc, justBefore, atStart, expected: { first: [iso('Pacific/Auckland'), iso('Asia/Tokyo')], after: [iso('America/Los_Angeles'), iso('Asia/Tokyo')] } };
    });
    expect(seen).toEqual({
      zones: [null, null],
      plannedFirst: seen.expected.first,
      plannedAfter: seen.expected.after,
      atAuckland: [0, 0],
      atTokyo: [0, 1],
      atUtc: [0, 1],
      justBefore: [0, 1],
      atStart: [1, 1],
      expected: seen.expected,
    });
  }, LONG);
});

describe("a once schedule's day", () => {
  it('none: the draft saves, workflows.validate names options.date as a problem, and the publish is refused naming it; the workflow stays a draft with nothing planned', async () => {
    const { listId } = await recallList();
    const wf = await onceDraft(listId, { at: '09:00' });
    const path = `definition.triggers.${wf.triggerId}.options.date`;
    const validated = ok<{ problems: Problem[]; warnings: Problem[] }>(await owner().call('workflows.validate', { id: wf.id }), 'validating it');
    const refused = await owner().call('workflows.publish', { id: wf.id });
    const after = ok<{ status: string; liveVersion: number | null }>(await owner().call('workflows.get', { id: wf.id }), 'reading it');
    expect({
      problems: validated.problems.filter((p) => p.path === path).map((p) => p.message),
      refused: refused.ok ? 'published' : { code: refused.error.code, field: (refused.error.fields ?? []).filter((f) => f.path === `triggers.${wf.triggerId}.options.date`).map((f) => f.message) },
      status: after.status,
      liveVersion: after.liveVersion,
      planned: await planned(wf.id),
    }, said(refused)).toEqual({
      problems: ['Choose the day this schedule runs once.'],
      refused: { code: 'invalid_input', field: ['Choose the day this schedule runs once.'] },
      status: 'draft',
      liveVersion: null,
      planned: null,
    });
  }, LONG);

  it('not a date (01/12/2026, 2026-02-30, 2026-12-1, a number): refused as the workflow is saved, by workflows.create and by workflows.update alike, naming options.date', async () => {
    const { listId } = await recallList();
    const good = await onceDraft(listId, { date: dateOf(h.clock.now() + 10 * DAY, 'UTC'), at: '09:00' });
    const saved = ok<{ draft: { triggers: Record<string, unknown>[]; steps: unknown[]; settings: unknown } }>(await owner().call('workflows.get', { id: good.id }), 'reading it').draft;
    const seen: Record<string, string[]> = {};
    for (const date of ['01/12/2026', '2026-02-30', '2026-12-1', 20261201] as const) {
      const made = await owner().call('workflows.create', { name: `Winter check-up ${TAG} bad day`, type: 'marketing', from: { format: 1, triggers: [{ id: key('t'), kind: 'schedule', options: { every: 'once', date, at: '09:00', smartListId: listId }, filter: null, start: null }], steps: [], settings: {} } });
      const triggers = saved.triggers.map((t) => ({ ...t, options: { ...(t['options'] as Record<string, unknown>), date } }));
      const updated = await owner().call('workflows.update', { id: good.id, definition: { ...saved, triggers } });
      seen[String(date)] = [made, updated].map((out) => (out.ok ? 'saved' : `${out.error.code}: ${(out.error.fields ?? []).filter((f) => /options\.date$/.test(f.path)).map((f) => f.message).join(' | ')}`));
    }
    const refusal = 'invalid_input: The day it runs is a date, written 2026-12-01.';
    expect(seen).toEqual(Object.fromEntries(['01/12/2026', '2026-02-30', '2026-12-1', '20261201'].map((d) => [d, [refusal, refusal]])));
  }, LONG);

  it("passed (yesterday at 09:00, and today an hour ago, in the workflow's zone): it goes live with a warning naming the day, the time and the zone at options.date, plans nothing, and starts nobody", async () => {
    const zone = 'UTC';
    const seen: unknown[] = [];
    const now = h.clock.now();
    const anHourAgo = Math.floor((now - HOUR) / MINUTE) * MINUTE;
    for (const [day, at] of [
      [addDays(dateOf(now, zone), -1), '09:00'],
      [dateOf(anHourAgo, zone), timeIn(anHourAgo, zone)],
    ] as const) {
      const { listId, patients } = await recallList();
      const wf = await onceDraft(listId, { date: day, at }, { timeZone: zone });
      const warnings = await publish(wf.id);
      const status = ok<{ status: string }>(await owner().call('workflows.get', { id: wf.id }), 'reading it').status;
      const plannedNow = await planned(wf.id);
      await until(h.clock.now() + DAY + MINUTE);
      seen.push({ warnings: warnings.map((w) => ({ path: w.path, message: w.message })), status, planned: plannedNow, starts: await starts(wf.id, patients) });
      await unpublish(wf.id);
      expect(seen.at(-1)).toEqual({
        warnings: [{ path: `definition.triggers.${wf.triggerId}.options.date`, message: `This schedule runs once on ${day} at ${at} (${zone}), which has passed, so it starts no one. Choose a day still to come.` }],
        status: 'published',
        planned: null,
        starts: [0, 0],
      });
    }
  }, LONG);
});

describe('a version saved before a once schedule named its day', () => {
  it('live as it was published (no day): it keeps running, each patient on the list once the first time its clock reaches its time, and nobody again', async () => {
    const zone = 'Asia/Tokyo';
    const { tag, listId, patients } = await recallList();
    const start = Math.ceil((h.clock.now() + 10 * MINUTE) / MINUTE) * MINUTE;
    const wf = await onceDraft(listId, { date: dateOf(start, zone), at: timeIn(start, zone) }, { timeZone: zone });
    expect(await publish(wf.id)).toEqual([]);
    await asSavedBeforeTheDay(wf.id, 1);
    const day = await storedDay(wf.id, 1);
    await until(start - 5_000);
    const justBefore = await starts(wf.id, patients);
    await until(start + 5_000);
    const atStart = await starts(wf.id, patients);
    const after = await onceOnly(wf.id, tag, patients, start);
    await unpublish(wf.id);
    expect({ day, justBefore, atStart, after }).toEqual({ day: null, justBefore: [0, 0], atStart: [1, 1], after: ONCE });
  }, LONG);

  it("rolled back to (no day) after its time passed today: workflows.rollback puts it live with a warning naming the day it runs (tomorrow, in the workflow's zone) at options.date; it starts each patient once then, nobody on the day the newer version named, and a new publish of it with no day is still refused", async () => {
    const zone = 'Pacific/Auckland';
    const { tag, listId, patients } = await recallList();
    const now = h.clock.now();
    const at = timeIn(Math.floor((now - 30 * MINUTE) / MINUTE) * MINUTE, zone);
    const today = dateOf(now, zone);
    const wf = await onceDraft(listId, { date: addDays(today, 3), at }, { timeZone: zone });
    expect(await publish(wf.id), 'version 1, with its day').toEqual([]);
    await asSavedBeforeTheDay(wf.id, 1);
    const newerDay = addDays(today, 5);
    const draft = ok<{ draft: { triggers: Record<string, unknown>[] } & Record<string, unknown> }>(await owner().call('workflows.get', { id: wf.id }), 'reading it').draft;
    const dated = (date: LocalDate | null) => ({ ...draft, triggers: draft.triggers.map((t) => ({ ...t, options: { ...(t['options'] as Record<string, unknown>), ...(date === null ? { date: null } : { date }) } })) });
    ok(await owner().call('workflows.update', { id: wf.id, definition: dated(newerDay) }), 'naming the newer day');
    expect(await publish(wf.id), 'version 2, with its day').toEqual([]);
    const rolled = await owner().call('workflows.rollback', { workflowId: wf.id, number: 1 });
    const start = nextAt(at, zone, h.clock.now());
    const live = ok<{ liveVersion: number | null; status: string; draft: { triggers: { options: Record<string, unknown> }[] } }>(await owner().call('workflows.get', { id: wf.id }), 'reading it');
    const plannedAt = await planned(wf.id);
    await until(start - 5_000);
    const justBefore = await starts(wf.id, patients);
    await until(start + 5_000);
    const atStart = await starts(wf.id, patients);
    const after = await onceOnly(wf.id, tag, patients, start);
    await until(instantAt(newerDay, at, zone) + 5_000);
    const onNewerDay = await starts(wf.id, patients);
    const draftDay = live.draft.triggers[0]?.options['date'] ?? null;
    ok(await owner().call('workflows.update', { id: wf.id, definition: dated(null) }), 'taking the day out of the draft');
    const republished = await owner().call('workflows.publish', { id: wf.id });
    await unpublish(wf.id);
    const path = `definition.triggers.${(draft.triggers[0]?.['id'] as string | undefined) ?? ''}.options.date`;
    expect(
      {
        rolled: rolled.ok ? { warnings: (rolled.data as { warnings: Problem[] }).warnings.map((w) => ({ path: w.path, message: w.message })) } : said(rolled),
        live: { status: live.status, liveVersion: live.liveVersion, stored: await storedDay(wf.id, live.liveVersion ?? 0) },
        plannedAt,
        justBefore,
        atStart,
        after,
        onNewerDay,
        draftDay,
        republished: republished.ok ? 'published' : `${republished.error.code}: ${(republished.error.fields ?? []).filter((f) => `definition.${f.path}` === path).map((f) => f.message).join(' | ')}`,
      },
      said(rolled),
    ).toEqual({
      rolled: { warnings: [{ path, message: `This schedule runs once and names no day, as it did when this version was published: it runs on ${dateOf(start, zone)} at ${at} (${zone}). A new publish of it needs a day.` }] },
      live: { status: 'published', liveVersion: 3, stored: null },
      plannedAt: new Date(start).toISOString(),
      justBefore: [0, 0],
      atStart: [1, 1],
      after: ONCE,
      onNewerDay: [1, 1],
      draftDay: newerDay,
      republished: 'invalid_input: Choose the day this schedule runs once.',
    });
    expect(dateOf(start, zone), 'guard: its time had passed today, so it runs tomorrow').toBe(addDays(today, 1));
  }, LONG);
});

describe('a dated once schedule brought back by an undo', () => {
  it("regression: unpublished and the unpublish undone, Acme on Asia/Tokyo and the workflow keeping no zone: it is planned at its day's 09:00 in Tokyo again, and starts each patient once then", async () => {
    const zone = 'Asia/Tokyo';
    const { tag, listId, patients } = await recallList();
    const seen = await withAcmeZone(zone, async () => {
      const day = addDays(dateOf(h.clock.now(), zone), 1);
      const start = instantAt(day, '09:00', zone);
      const wf = await onceDraft(listId, { date: day, at: '09:00' });
      expect(await publish(wf.id)).toEqual([]);
      const publishedAt = await planned(wf.id);
      await unpublish(wf.id);
      const undone = await owner().call('activity-log.undo', { entryId: await entryOf(h, 'workflows.unpublish', wf.id) });
      await h.engine?.settle();
      const status = ok<{ status: string }>(await owner().call('workflows.get', { id: wf.id }), 'reading it').status;
      const plannedAt = await planned(wf.id);
      await until(start + 5_000);
      const atStart = await starts(wf.id, patients);
      await until(instantAt(day, '09:00', 'UTC') + 5_000);
      const atUtc = await starts(wf.id, patients);
      const after = await onceOnly(wf.id, tag, patients, start);
      await unpublish(wf.id);
      return { undone: undone.ok ? 'ok' : said(undone), status, publishedAt: publishedAt === new Date(start).toISOString(), plannedAt, atStart, atUtc, after, start: new Date(start).toISOString() };
    });
    expect(seen).toEqual({ undone: 'ok', status: 'published', publishedAt: true, plannedAt: seen.start, atStart: [1, 1], atUtc: [1, 1], after: ONCE, start: seen.start });
  }, LONG);
});

describe("the schedule trigger's panel", () => {
  for (const theme of ['light', 'dark'] as const) {
    it(`asks the Date only while Repeat is Once, labelled "Date *", and saves the day picked into the draft; nothing in the panel fails axe's colour contrast or label rules (${theme})`, async () => {
      const { listId } = await recallList();
      const triggerId = 'trigger-1';
      const note = { id: 'note-1', kind: 'note', body: 'Winter check-up reminder sent', next: null };
      const from = { format: 1, triggers: [{ id: triggerId, kind: 'schedule', options: { every: 'daily', at: '09:00', smartListId: listId }, filter: null, start: note.id }], steps: [note], settings: {} };
      const wf = ok<{ id: string }>(await owner().call('workflows.create', { name: `Winter check-up ${TAG} panel ${theme}`, type: 'marketing', from }), 'making the workflow').id;
      const day = addDays(dateOf(h.clock.now(), 'UTC'), 12);
      const browser = await h.browser();
      const page = await browser.page({ as: OWNER, subAccount: 'Acme' });
      try {
        await page.addInitScript({ content: `localStorage.setItem('madops.preferences', JSON.stringify({ theme: '${theme}' }))` });
        await page.setViewportSize({ width: 1440, height: 900 });
        await page.goto(browser.path('Acme', `automation/workflows/${wf}`));
        await page.getByTestId(`trigger-${triggerId}`).click({ timeout: 30_000 });
        const panel = page.getByTestId('trigger-panel');
        await panel.waitFor({ timeout: 30_000 });
        const dateField = page.getByTestId('trigger-option-date');
        const whileDaily = await dateField.count();
        await panel.getByRole('combobox', { name: 'Repeat' }).click();
        await page.getByRole('option', { name: 'Once', exact: true }).click();
        await dateField.waitFor({ timeout: 15_000 });
        const id = (await dateField.getAttribute('id')) ?? '';
        const label = (await page.locator(`label[for="${id}"]`).innerText()).trim();
        const required = (await dateField.getAttribute('required')) !== null;
        await dateField.fill(day);
        let savedDay: unknown = null;
        for (let i = 0; i < 40 && savedDay !== day; i++) {
          await page.waitForTimeout(250);
          const draft = ok<{ draft: { triggers: { options: Record<string, unknown> }[] } }>(await owner().call('workflows.get', { id: wf }), 'reading the draft').draft;
          savedDay = draft.triggers[0]?.options['date'] ?? null;
        }
        const darkPage = ((await page.locator('html').getAttribute('class')) ?? '').split(/\s+/).includes('dark');
        await page.screenshot({ path: `${SHOTS}workflows-schedule-once-date-${theme}.png` }).catch(() => undefined);
        const axe = await new AxeBuilder({ page }).include('[data-testid="trigger-panel"]').withRules(['color-contrast', 'label']).analyze();
        expect({
          whileDaily,
          label,
          required,
          savedDay,
          dark: darkPage,
          axe: axe.violations.flatMap((v) => v.nodes.map((n) => `${v.id}: ${n.target.join(' ')}`)),
        }).toEqual({ whileDaily: 0, label: 'Date *', required: true, savedDay: day, dark: theme === 'dark', axe: [] });
      } finally {
        await page.context().close().catch(() => undefined);
      }
    }, LONG);
  }
});
