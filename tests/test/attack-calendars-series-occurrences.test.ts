// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import { acceptanceTemplate } from '../src/acceptance/index.ts';
import type { HarnessBrowser } from '../src/browser.ts';
import { boot, type Driver, type Harness } from '../src/index.ts';
import { ADMIN, BRAND, allDay, instant, roomCalendar, said, unique, userId } from './attack-calendars.ts';
import { fund } from './attack-email.ts';
import { OWNER, code, ok, rest } from './attack-records.ts';
import { key, type Step } from './attack-workflows.ts';

let h: Harness;
let browserMade: Promise<HarnessBrowser> | null = null;
beforeAll(async () => {
  h = await boot({ template: await acceptanceTemplate(), engine: true });
  await fund(h);
  ok(await rest(h, ADMIN).call('calendars.schedules.set', { userId: userId(h, 'Sam'), hours: allDay('UTC') }), "setting Sam's hours");
}, 10 * 60_000);
afterAll(async () => {
  await h?.close();
});

const MINUTE = 60_000;
const HOUR = 60 * MINUTE;
const DAY = 24 * HOUR;
const admin = (): Driver => rest(h, ADMIN);
const cli = (): Driver => h.as(ADMIN, { subAccount: 'Acme' }).driver('cli');
const mcp = (): Driver => h.assistant(ADMIN, { subAccount: 'Acme' }).driver('mcp');
const sleep = (ms: number) => new Promise((r) => setTimeout(r, ms));
const iso = (at: number) => new Date(at).toISOString();
const dateOf = (at: number) => iso(at).slice(0, 10);
const host = () => h.world.brands.find((brand) => brand.name === BRAND)?.host ?? '';
const browser = () => (browserMade ??= h.browser());

interface Occ {
  originalDate: string;
  state: string;
  start: string;
  end: string;
  status: string;
}

interface Reminder {
  offsetMinutes: number;
  dueAt: string;
  status: string;
  detail: string | null;
}

interface Full {
  id: string;
  status: string;
  start: string;
  end: string;
  series: { id: string; originalDate: string | null; index?: number; count?: number } | null;
  occurrences: Occ[];
  reminders: Reminder[];
  payment: unknown;
  selfService: { token: string; link: string } | null;
}

interface Item {
  id: string;
  start: string;
  status: string;
  occurrenceDate?: string | null;
  series: { id: string; originalDate: string | null } | null;
}

interface Listed {
  bookings: Item[];
  cursor: string | null;
}

async function person(firstName: string, lastName: string): Promise<string> {
  return ok<{ id: string }>(await rest(h, OWNER).call('contacts.create', { firstName, lastName, email: `${firstName}.${lastName}.${key('o')}@example.com`.toLowerCase() }), `adding ${firstName} ${lastName}`).id;
}

async function chair(name: string, zone = 'UTC', options: Record<string, unknown> = {}): Promise<string> {
  return (await roomCalendar(h, { name: unique(name), timeZone: zone, durationMinutes: 60, slotIntervalMinutes: 60, ...options }, zone)).cal.id;
}

async function series(calendarId: string, contactId: string, first: number, count: number, options: { rule?: string; zone?: string; d?: Driver } = {}): Promise<Full> {
  const zone = options.zone ?? 'UTC';
  const startsOn = new Intl.DateTimeFormat('en-CA', { timeZone: zone, year: 'numeric', month: '2-digit', day: '2-digit' }).format(new Date(first));
  return ok<Full>(
    await (options.d ?? admin()).call('calendars.bookings.create', { calendarId, contactId, start: iso(first), durationMinutes: 60, recurrence: { rule: options.rule ?? 'FREQ=WEEKLY', timeZone: zone, startsOn, count } }),
    'booking the series',
  );
}

async function get(id: string, d: Driver = admin()): Promise<Full> {
  return ok<Full>(await d.call('calendars.bookings.get', { id }), `reading booking ${id}`);
}

const shape = (b: Full) => b.occurrences.map((o) => ({ date: o.originalDate, start: o.start, state: o.state, status: o.status }));

const hourAhead = (hours: number) => Math.ceil(h.clock.now() / HOUR) * HOUR + hours * HOUR;

async function settle(rounds = 4): Promise<void> {
  for (let i = 0; i < rounds; i++) {
    await h.engine?.settle();
    await h.dispatch?.settle();
    await sleep(150);
  }
}

async function until<T>(read: () => Promise<T>, done: (value: T) => boolean, tries = 40): Promise<T> {
  let last = await read();
  for (let i = 0; i < tries && !done(last); i++) {
    await settle(1);
    last = await read();
  }
  return last;
}

async function messagesTo(contactId: string): Promise<string[]> {
  const { rows } = await h.pools.admin.query<{ body: string }>('SELECT body FROM messages WHERE contact_id = $1 ORDER BY created_at, id', [contactId]);
  return rows.map((r) => r.body);
}

async function newMessages(contactId: string, since: number, atLeast = 1): Promise<string[]> {
  await until(() => messagesTo(contactId), (m) => m.length >= since + atLeast);
  await settle(6);
  return (await messagesTo(contactId)).slice(since);
}

function spokenDay(at: string, zone: string): string {
  const parts = Object.fromEntries(new Intl.DateTimeFormat('en-GB', { timeZone: zone, weekday: 'long', day: 'numeric', month: 'long', year: 'numeric' }).formatToParts(new Date(at)).map((p) => [p.type, p.value]));
  return `${parts['weekday'] ?? ''} ${parts['day'] ?? ''} ${parts['month'] ?? ''} ${parts['year'] ?? ''}`;
}

async function factsOf(bookingId: string): Promise<Record<string, { deleted: boolean; status: string | null }>> {
  const { rows } = await h.pools.admin.query<{ id: string; deleted: boolean; status: string | null }>("SELECT id, deleted, dims ->> 'status' AS status FROM metric_facts WHERE metric = 'booking' AND (id = $1 OR id LIKE $2)", [
    bookingId,
    `${bookingId}:%`,
  ]);
  return Object.fromEntries(rows.map((r) => [r.id === bookingId ? 'series' : r.id.slice(bookingId.length + 1), { deleted: r.deleted, status: r.status }]));
}

interface Figure {
  total: { value: number | null };
}

async function figure(metric: string, calendarId: string, from: string, to: string): Promise<number | null> {
  const out = ok<Figure>(
    await admin().call('metrics.query', { metric, period: { from: `${from}T00:00:00.000Z`, to: `${to}T00:00:00.000Z` }, timeZone: 'UTC', dateBy: 'appointment', filter: { field: 'calendarId', op: 'is', value: calendarId } }),
    `reading ${metric}`,
  );
  return out.total.value;
}

const share = (v: number | null) => (v === null ? null : Math.round((v > 1 ? v / 100 : v) * 1000) / 1000);

async function pages(d: Driver, input: Record<string, unknown>, limit: number): Promise<string[]> {
  const out: string[] = [];
  let cursor: string | null = null;
  for (let i = 0; i < 100; i++) {
    const page: Listed = ok<Listed>(await d.call('calendars.bookings.list', { ...input, limit, ...(cursor === null ? {} : { cursor }) }), `listing ${JSON.stringify(input)}`);
    out.push(...page.bookings.map((b) => `${b.id}|${b.occurrenceDate ?? ''}`));
    cursor = page.cursor;
    if (cursor === null) break;
  }
  return out;
}

describe('1. status per occurrence', () => {
  async function pastAnchored(name: string): Promise<{ b: Full; dates: string[]; contactId: string }> {
    const cal = await chair(name);
    const contactId = await person('Rosa', 'Delgado');
    const b = await series(cal, contactId, Math.floor(h.clock.now() / HOUR) * HOUR - 14 * DAY, 5);
    return { b, dates: b.occurrences.map((o) => o.originalDate), contactId };
  }

  it('regression: a no-show on last week\'s occurrence (CLI) leaves every other occurrence and the series\' own status as they were; get with occurrenceDate (MCP) answers it', async () => {
    const { b, dates } = await pastAnchored('Harbor Physio weekly session');
    const lastWeek = dates[1] ?? '';
    const before = shape(b);
    const out = await cli().call('calendars.bookings.update', { id: b.id, occurrenceDate: lastWeek, status: 'no-show' });
    const after = await get(b.id);
    const one = ok<Full>(await mcp().call('calendars.bookings.get', { id: b.id, occurrenceDate: lastWeek }), 'reading the occurrence over MCP');
    expect(
      { out: code(out), series: after.status, occurrences: shape(after), one: { status: one.status, series: one.series } },
      said(out),
    ).toEqual({
      out: 'ok',
      series: 'booked',
      occurrences: before.map((o) => (o.date === lastWeek ? { ...o, status: 'no-show' } : o)),
      one: { status: 'no-show', series: { id: b.id, originalDate: lastWeek, index: 2, count: 5 } },
    });
  }, 180_000);

  it("regression: showed or no-show on an occurrence still to come is refused; 'following' and 'all' with showed are refused; nothing changes", async () => {
    const { b, dates } = await pastAnchored('Harbor Physio review');
    const before = shape(b);
    const tries: [string, Record<string, unknown>][] = [
      ['showed next week', { occurrenceDate: dates[3], status: 'showed' }],
      ['no-show in two weeks', { occurrenceDate: dates[4], status: 'no-show' }],
      ['following, showed', { occurrenceDate: dates[0], scope: 'following', status: 'showed' }],
      ['all, showed, with a date', { occurrenceDate: dates[0], scope: 'all', status: 'showed' }],
      ['all, showed, no date', { status: 'showed' }],
      ['following, no-show (MCP)', { occurrenceDate: dates[1], scope: 'following', status: 'no-show' }],
    ];
    const seen: Record<string, string> = {};
    for (const [what, input] of tries) {
      const d = what.includes('MCP') ? mcp() : admin();
      seen[what] = code(await d.call('calendars.bookings.update', { id: b.id, ...input }));
    }
    const after = await get(b.id);
    expect({ seen, series: after.status, occurrences: shape(after) }).toEqual({ seen: Object.fromEntries(tries.map(([w]) => [w, 'invalid_input'])), series: 'booked', occurrences: before });
  }, 180_000);
});

describe('2. this and following: move', () => {
  const zone = 'Europe/London';
  const at = (date: string, time: string) => new Date(instant(date, time, zone)).toISOString();

  it("regression: a following move (CLI) leaves earlier occurrences and shifts the named one and later ones by the same local shift across 28 March 2027 in London", async () => {
    const cal = await chair('Harbor Physio Wednesday clinic', zone);
    const b = await series(cal, await person('Marcus', 'Bell'), Date.parse(at('2027-03-10', '10:00')), 5, { zone });
    const moved = await cli().call('calendars.bookings.reschedule', { id: b.id, occurrenceDate: '2027-03-17', scope: 'following', start: at('2027-03-18', '15:00') });
    const after = await get(b.id);
    expect({ moved: code(moved), occurrences: after.occurrences.map((o) => [o.originalDate, o.start]) }, said(moved)).toEqual({
      moved: 'ok',
      occurrences: [
        ['2027-03-10', at('2027-03-10', '10:00')],
        ['2027-03-17', at('2027-03-18', '15:00')],
        ['2027-03-24', at('2027-03-25', '15:00')],
        ['2027-03-31', at('2027-04-01', '15:00')],
        ['2027-04-07', at('2027-04-08', '15:00')],
      ],
    });
  }, 180_000);

  it('regression: a following move of a daily series to 01:30 in London, which 28 March 2027 skips, is booked or refused in words, never an internal error, and leaves no two occurrences at one instant', async () => {
    const cal = await chair('Harbor Physio night shift clinic', zone);
    const b = await series(cal, await person('Owen', 'Hart'), Date.parse(at('2027-03-25', '00:30')), 6, { zone, rule: 'FREQ=DAILY' });
    const errors = h.unexpectedErrors.length;
    const out = await admin().call('calendars.bookings.reschedule', { id: b.id, occurrenceDate: '2027-03-26', scope: 'following', start: at('2027-03-26', '01:30') });
    const after = await get(b.id);
    const starts = after.occurrences.map((o) => Date.parse(o.start));
    expect({
      out: code(out) === 'ok' || code(out) === 'invalid_input',
      internal: h.unexpectedErrors.slice(errors).map((e) => `${e.tool}: ${String(e.error)}`),
      distinct: new Set(starts).size === starts.length && starts.every((s) => Number.isFinite(s)),
      first: after.occurrences[0]?.start,
      booked: code(out),
      skipped: after.occurrences.find((o) => o.originalDate === '2027-03-28')?.start,
    }, said(out)).toEqual({ out: true, internal: [], distinct: true, first: at('2027-03-25', '00:30'), booked: 'ok', skipped: '2027-03-28T01:30:00.000Z' });
  }, 180_000);

  it('regression: a clash on a later moved occurrence refuses the whole move and names its date; so does a move onto the occurrence before', async () => {
    const cal = await chair('Harbor Physio rehab');
    const first = Date.parse(`${dateOf(h.clock.now() + 30 * DAY)}T10:00:00.000Z`);
    const b = await series(cal, await person('Lena', 'Okafor'), first, 5);
    const dates = b.occurrences.map((o) => o.originalDate);
    ok(await admin().call('calendars.bookings.create', { calendarId: cal, contactId: await person('Owen', 'Hart'), start: `${dates[3] ?? ''}T14:00:00.000Z` }), "booking Owen's appointment");
    const clash = await admin().call('calendars.bookings.reschedule', { id: b.id, occurrenceDate: dates[1], scope: 'following', start: `${dates[1] ?? ''}T14:00:00.000Z` });
    const back = await admin().call('calendars.bookings.reschedule', { id: b.id, occurrenceDate: dates[2], scope: 'following', start: `${dates[1] ?? ''}T10:00:00.000Z` });
    const message = (o: typeof clash) => (o.ok ? '' : o.error.message);
    const after = await get(b.id);
    expect({
      clash: code(clash),
      namesFourth: message(clash).includes(dates[3] ?? '?'),
      namesOthers: [dates[1], dates[2], dates[4]].some((d) => message(clash).includes(d ?? '?')),
      back: code(back),
      backNamesThird: message(back).includes(dates[2] ?? '?'),
      unchanged: shape(after),
    }, `${said(clash)} | ${said(back)}`).toEqual({ clash: 'invalid_input', namesFourth: true, namesOthers: false, back: 'invalid_input', backNamesThird: true, unchanged: shape(b) });
  }, 180_000);

  it('regression: an occurrence moved on its own before stays where it was put when a following move from an earlier one reaches it', async () => {
    const cal = await chair('Harbor Physio sports massage');
    const first = Date.parse(`${dateOf(h.clock.now() + 40 * DAY)}T10:00:00.000Z`);
    const b = await series(cal, await person('Priya', 'Shah'), first, 5);
    const dates = b.occurrences.map((o) => o.originalDate);
    ok(await admin().call('calendars.bookings.reschedule', { id: b.id, occurrenceDate: dates[3], start: `${dates[3] ?? ''}T16:00:00.000Z` }), 'moving the fourth on its own');
    const moved = await admin().call('calendars.bookings.reschedule', { id: b.id, occurrenceDate: dates[1], scope: 'following', start: `${dates[1] ?? ''}T13:00:00.000Z` });
    const after = await get(b.id);
    expect({ moved: code(moved), starts: after.occurrences.map((o) => o.start) }, said(moved)).toEqual({
      moved: 'ok',
      starts: [`${dates[0] ?? ''}T10:00:00.000Z`, `${dates[1] ?? ''}T13:00:00.000Z`, `${dates[2] ?? ''}T13:00:00.000Z`, `${dates[3] ?? ''}T16:00:00.000Z`, `${dates[4] ?? ''}T13:00:00.000Z`],
    });
  }, 180_000);

  it('regression: a second following move from a later date overrides the first from there on (REST, then MCP)', async () => {
    const cal = await chair('Harbor Physio pilates');
    const first = Date.parse(`${dateOf(h.clock.now() + 50 * DAY)}T10:00:00.000Z`);
    const b = await series(cal, await person('Hana', 'Mori'), first, 5);
    const dates = b.occurrences.map((o) => o.originalDate);
    const plus = (date: string | undefined, days: number) => dateOf(Date.parse(`${date ?? ''}T00:00:00.000Z`) + days * DAY);
    ok(await admin().call('calendars.bookings.reschedule', { id: b.id, occurrenceDate: dates[1], scope: 'following', start: `${dates[1] ?? ''}T13:00:00.000Z` }), 'the first following move');
    const second = await mcp().call('calendars.bookings.reschedule', { id: b.id, occurrenceDate: dates[3], scope: 'following', start: `${plus(dates[3], 1)}T15:00:00.000Z` });
    const after = await get(b.id);
    expect({ second: code(second), starts: after.occurrences.map((o) => o.start) }, said(second)).toEqual({
      second: 'ok',
      starts: [`${dates[0] ?? ''}T10:00:00.000Z`, `${dates[1] ?? ''}T13:00:00.000Z`, `${dates[2] ?? ''}T13:00:00.000Z`, `${plus(dates[3], 1)}T15:00:00.000Z`, `${plus(dates[4], 1)}T15:00:00.000Z`],
    });
  }, 180_000);
});

describe('3. this and following: cancel', () => {
  async function slotFree(calendarId: string, start: string): Promise<boolean> {
    const out = ok<{ slots: { start: string }[] }>(await admin().call('calendars.slots.list', { calendarId, from: start.slice(0, 10), to: start.slice(0, 10), timeZone: 'UTC' }), 'listing slots');
    return out.slots.some((s) => Date.parse(s.start) === Date.parse(start));
  }

  it('regression: a following cancel ends the series the day before: later occurrences leave the list, their slots free up, their reminders and Metrics facts are withdrawn, and no payment changes', async () => {
    const cal = await chair('Harbor Physio back care');
    ok(await admin().call('calendars.reminders.set', { calendarId: cal, reminders: [{ minutesBefore: 60, channel: 'email', body: 'Harbor Physio reminder for {{booking.start}}' }], window: null }), 'setting a reminder');
    const first = Date.parse(`${dateOf(h.clock.now() + 60 * DAY)}T10:00:00.000Z`);
    const b = await series(cal, await person('Marcus', 'Bell'), first, 5);
    const dates = b.occurrences.map((o) => o.originalDate);
    const starts = b.occurrences.map((o) => o.start);
    const facts = await until(() => factsOf(b.id), (f) => dates.every((d) => f[d] !== undefined));
    const freeBefore = await slotFree(cal, starts[3] ?? '');
    const out = await admin().call('calendars.bookings.cancel', { id: b.id, occurrenceDate: dates[2], scope: 'following' });
    const after = await get(b.id);
    const listed = await pages(admin(), { filter: 'all', expand: 'occurrences', from: dates[0], to: dates[4], timeZone: 'UTC', calendarIds: [cal] }, 200);
    const withdrawn = await until(() => factsOf(b.id), (f) => f[dates[2] ?? '']?.deleted === true && f[dates[4] ?? '']?.deleted === true);
    const queuedFor = (start: string | undefined) => after.reminders.filter((r) => r.status === 'queued' && Date.parse(r.dueAt) + r.offsetMinutes * MINUTE === Date.parse(start ?? '')).length;
    expect({
      out: code(out),
      guard: { facts: dates.map((d) => facts[d]?.deleted), slot: freeBefore },
      status: after.status,
      dates: after.occurrences.map((o) => o.originalDate),
      listed: listed.map((x) => x.split('|')[1]),
      free: { third: await slotFree(cal, starts[2] ?? ''), fifth: await slotFree(cal, starts[4] ?? ''), second: await slotFree(cal, starts[1] ?? '') },
      reminders: starts.map(queuedFor),
      facts: dates.map((d) => withdrawn[d]?.deleted),
      payment: after.payment,
    }, said(out)).toEqual({
      out: 'ok',
      guard: { facts: [false, false, false, false, false], slot: false },
      status: 'booked',
      dates: dates.slice(0, 2),
      listed: dates.slice(0, 2),
      free: { third: true, fifth: true, second: false },
      reminders: [1, 1, 0, 0, 0],
      facts: [false, false, true, true, true],
      payment: b.payment,
    });
  }, 240_000);

  it('regression: a following cancel from the first occurrence cancels the whole series as one with no occurrence named does: its status, every occurrence and its time', async () => {
    const cal = await chair('Harbor Physio hydrotherapy');
    const first = Date.parse(`${dateOf(h.clock.now() + 70 * DAY)}T10:00:00.000Z`);
    const a = await series(cal, await person('Rosa', 'Delgado'), first, 4);
    const b = await series(cal, await person('Owen', 'Hart'), first + 2 * HOUR, 4);
    const fromFirst = await admin().call('calendars.bookings.cancel', { id: a.id, occurrenceDate: a.occurrences[0]?.originalDate, scope: 'following' });
    const whole = await admin().call('calendars.bookings.cancel', { id: b.id });
    const [x, y] = [await get(a.id), await get(b.id)];
    const free = await slotFree(cal, a.occurrences[2]?.start ?? '');
    const view = (f: Full) => ({ status: f.status, occurrences: f.occurrences.map((o) => ({ state: o.state, status: o.status })) });
    expect({ codes: [code(fromFirst), code(whole)], same: view(x), free }, `${said(fromFirst)} | ${said(whole)}`).toEqual({ codes: ['ok', 'ok'], same: view(y), free: true });
    expect(x.status).toBe('cancelled');
  }, 180_000);
});

describe('4. notices', () => {
  it('regression: moving or cancelling one occurrence sends exactly one notice naming its time; a following cancel sends exactly one notice listing its dates', async () => {
    const cal = await chair('Harbor Physio shoulder clinic');
    const contactId = await person('Priya', 'Shah');
    const first = Date.parse(`${dateOf(h.clock.now() + 80 * DAY)}T10:00:00.000Z`);
    const b = await series(cal, contactId, first, 5);
    const occ = b.occurrences;
    const made = await newMessages(contactId, 0);
    const n0 = (await messagesTo(contactId)).length;
    const movedTo = `${occ[1]?.originalDate ?? ''}T14:00:00.000Z`;
    ok(await admin().call('calendars.bookings.reschedule', { id: b.id, occurrenceDate: occ[1]?.originalDate, start: movedTo }), 'moving the second');
    const moved = await newMessages(contactId, n0);
    const n1 = n0 + moved.length;
    ok(await admin().call('calendars.bookings.cancel', { id: b.id, occurrenceDate: occ[2]?.originalDate }), 'cancelling the third');
    const cancelled = await newMessages(contactId, n1);
    const n2 = n1 + cancelled.length;
    ok(await admin().call('calendars.bookings.cancel', { id: b.id, occurrenceDate: occ[3]?.originalDate, scope: 'following' }), 'cancelling the fourth and following');
    const following = await newMessages(contactId, n2);
    const says = (body: string | undefined, at: string | undefined) => (body ?? '').includes(spokenDay(at ?? '', 'UTC'));
    expect({
      confirmation: made.length,
      moved: moved.length,
      movedSaysNew: says(moved[0], movedTo),
      cancelled: cancelled.length,
      cancelledSaysIt: says(cancelled[0], occ[2]?.start),
      following: following.length,
      followingSaysBoth: says(following[0], occ[3]?.start) && says(following[0], occ[4]?.start),
      followingSaysEarlier: says(following[0], occ[0]?.start),
    }, JSON.stringify({ moved, cancelled, following })).toEqual({ confirmation: 1, moved: 1, movedSaysNew: true, cancelled: 1, cancelledSaysIt: true, following: 1, followingSaysBoth: true, followingSaysEarlier: false });
  }, 240_000);

  it('regression: a following move and a move of all send exactly one notice each, listing the dates', async () => {
    const cal = await chair('Harbor Physio knee clinic');
    const contactId = await person('Hana', 'Mori');
    const first = Date.parse(`${dateOf(h.clock.now() + 90 * DAY)}T10:00:00.000Z`);
    const b = await series(cal, contactId, first, 4);
    const occ = b.occurrences;
    await newMessages(contactId, 0);
    const n0 = (await messagesTo(contactId)).length;
    ok(await admin().call('calendars.bookings.reschedule', { id: b.id, occurrenceDate: occ[1]?.originalDate, scope: 'following', start: `${occ[1]?.originalDate ?? ''}T13:00:00.000Z` }), 'moving the second and following');
    const following = await newMessages(contactId, n0);
    const n1 = n0 + following.length;
    ok(await admin().call('calendars.bookings.reschedule', { id: b.id, seriesStartsAt: '16:00' }), 'moving all to 16:00');
    const all = await newMessages(contactId, n1);
    const listsDays = (body: string | undefined, from: number) => occ.slice(from).every((o) => (body ?? '').includes(spokenDay(o.start, 'UTC')));
    expect({ following: following.length, followingLists: listsDays(following[0], 1), all: all.length, allLists: listsDays(all[0], 0) }, JSON.stringify({ following, all })).toEqual({ following: 1, followingLists: true, all: 1, allLists: true });
  }, 240_000);
});

describe('6. Metrics per occurrence', () => {
  it('regression: the show rate counts occurrences, the series keeps no single fact, a following cancel withdraws those facts, and the figures match the expanded list', async () => {
    const cal = await chair('Harbor Physio gait lab');
    const firstAt = Math.floor(h.clock.now() / HOUR) * HOUR - 28 * DAY;
    const b = await series(cal, await person('Lena', 'Okafor'), firstAt, 6);
    const dates = b.occurrences.map((o) => o.originalDate);
    for (const [date, status] of [[dates[0], 'showed'], [dates[1], 'showed'], [dates[2], 'no-show']] as const) ok(await admin().call('calendars.bookings.update', { id: b.id, occurrenceDate: date, status }), `marking ${date ?? ''} ${status}`);
    ok(await admin().call('calendars.bookings.cancel', { id: b.id, occurrenceDate: dates[3] }), 'cancelling the fourth');
    const from = dateOf(firstAt - DAY);
    const to = dateOf(h.clock.now() + 20 * DAY);
    const list = async () => (await pages(admin(), { filter: 'all', expand: 'occurrences', from, to, timeZone: 'UTC', calendarIds: [cal] }, 200)).length;
    const rate = await until(() => figure('calendars.show-rate', cal, from, to), (v) => share(v) === 0.667);
    const noShow = await figure('calendars.no-show-rate', cal, from, to);
    const count = await until(() => figure('calendars.bookings', cal, from, to), (v) => v === 6);
    const cancellations = await until(() => figure('calendars.cancellations', cal, from, to), (v) => v === 1);
    const listedBefore = await list();
    const facts = await factsOf(b.id);
    ok(await admin().call('calendars.bookings.cancel', { id: b.id, occurrenceDate: dates[5], scope: 'following' }), 'cancelling the last and following');
    const countAfter = await until(() => figure('calendars.bookings', cal, from, to), (v) => v === 5);
    const factsAfter = await until(() => factsOf(b.id), (f) => f[dates[5] ?? '']?.deleted === true);
    expect({
      showRate: share(rate),
      noShowRate: share(noShow),
      count,
      cancellations,
      listedBefore,
      seriesFact: facts['series']?.deleted ?? 'none',
      statuses: dates.map((d) => facts[d]?.status),
      countAfter,
      listedAfter: await list(),
      lastWithdrawn: factsAfter[dates[5] ?? '']?.deleted,
    }).toEqual({
      showRate: 0.667,
      noShowRate: 0.333,
      count: 6,
      cancellations: 1,
      listedBefore: 6,
      seriesFact: facts['series'] === undefined ? 'none' : true,
      statuses: ['showed', 'showed', 'no-show', 'cancelled', 'booked', 'booked'],
      countAfter: 5,
      listedAfter: 5,
      lastWithdrawn: true,
    });
  }, 240_000);
});

interface Delivered {
  event: string;
  data: Record<string, unknown>;
  body: string;
}

const deliveredTo = (name: string): Delivered[] => h.fakes.hooks.received(name).map((r) => ({ ...(JSON.parse(r.body) as { event: string; data: Record<string, unknown> }), body: r.body }));
const EVENTS = ['appointment.rescheduled', 'appointment.cancelled', 'appointment.status-changed'];

interface Hooked {
  b: Full;
  occ: Occ[];
  movedTo: string;
  open: Delivered[];
}

let hooked: Promise<Hooked> | null = null;
function hookedSeries(): Promise<Hooked> {
  hooked ??= (async () => {
    const cal = await chair('Harbor Physio neuro rehab');
    const first = Date.parse(`${dateOf(h.clock.now() + 100 * DAY)}T10:00:00.000Z`);
    const b = await series(cal, await person('Rosa', 'Delgado'), first, 5);
    const occ = b.occurrences;
    const movedTo = `${occ[2]?.originalDate ?? ''}T15:00:00.000Z`;
    const open = key('occ-open-');
    const sub = ok<{ id: string }>(await rest(h).call('webhooks.subscriptions.create', { events: EVENTS, url: h.fakes.hooks.url(open) }), 'the Owner subscribing');
    try {
      ok(await admin().call('calendars.bookings.update', { id: b.id, occurrenceDate: occ[1]?.originalDate, status: 'confirmed' }), 'confirming the second');
      ok(await admin().call('calendars.bookings.reschedule', { id: b.id, occurrenceDate: occ[2]?.originalDate, start: movedTo }), 'moving the third');
      ok(await admin().call('calendars.bookings.cancel', { id: b.id, occurrenceDate: occ[3]?.originalDate }), 'cancelling the fourth');
      ok(await admin().call('calendars.bookings.update', { id: b.id, occurrenceDate: occ[1]?.originalDate, status: 'confirmed' }), 'confirming the second again');
      ok(await admin().call('calendars.bookings.update', { id: b.id, status: 'confirmed' }), 'confirming the whole series');
      for (let i = 0; i < 60 && deliveredTo(open).length < 4; i++) await settle(1);
      await settle(6);
    } finally {
      await rest(h).call('webhooks.subscriptions.delete', { id: sub.id });
    }
    return { b, occ, movedTo, open: deliveredTo(open) };
  })();
  return hooked;
}

describe('7. triggers, webhooks and waits', () => {
  it('regression: the webhooks carry occurrenceDate with the occurrence\'s own start and previous start; appointment.status-changed fires once per change, and once with no date for the whole series', async () => {
    const { b, occ, movedTo, open } = await hookedSeries();
    const pick = (d: Delivered) => ({
      event: d.event,
      bookingId: d.data['bookingId'],
      occurrenceDate: d.data['occurrenceDate'],
      start: typeof d.data['start'] === 'string' ? Date.parse(d.data['start']) : null,
      previousStart: typeof d.data['previousStart'] === 'string' ? Date.parse(d.data['previousStart']) : null,
      status: d.event === 'appointment.status-changed' ? d.data['status'] : undefined,
    });
    const ms = (s: string | undefined) => Date.parse(s ?? '');
    const order = (x: { occurrenceDate: unknown }) => (typeof x.occurrenceDate === 'string' ? x.occurrenceDate : '9999');
    expect(open.map(pick).sort((x, y) => order(x).localeCompare(order(y))), JSON.stringify(open.map((d) => d.data))).toEqual([
      { event: 'appointment.status-changed', bookingId: b.id, occurrenceDate: occ[1]?.originalDate, start: ms(occ[1]?.start), previousStart: null, status: 'confirmed' },
      { event: 'appointment.rescheduled', bookingId: b.id, occurrenceDate: occ[2]?.originalDate, start: ms(movedTo), previousStart: ms(occ[2]?.start), status: undefined },
      { event: 'appointment.cancelled', bookingId: b.id, occurrenceDate: occ[3]?.originalDate, start: ms(occ[3]?.start), previousStart: null, status: undefined },
      { event: 'appointment.status-changed', bookingId: b.id, occurrenceDate: null, start: ms(occ[0]?.start), previousStart: null, status: 'confirmed' },
    ]);
  }, 300_000);

  it("regression: a Role's write hiding an appointment's start or end is refused as invalid_input naming hiddenFields, over REST and MCP, and a Role hiding the email keeps it", async () => {
    const restAt = rest(h, OWNER, null);
    const mcpAt = h.assistant(OWNER, { subAccount: null }).driver('mcp');
    const viaMcp = async (tool: string, input: Record<string, unknown>) => {
      const out = await mcpAt.call(tool, input);
      if (out.ok || out.error.code !== 'approval_required' || out.error.approval === undefined) return out;
      ok(await restAt.call('approvals.decide', { id: out.error.approval.id, decision: 'approve' }), 'the Owner approving the Role write');
      return mcpAt.call(tool, input, { approvalId: out.error.approval.id });
    };
    const refusal = (out: Awaited<ReturnType<Driver['call']>>) => (out.ok ? 'ok' : { code: out.error.code, fields: (out.error.fields ?? []).map((f) => f.path) });
    const role = ok<{ id: string; hiddenFields: string[] }>(await restAt.call('roles.create', { name: `Front desk ${key('r')}`, rights: { calendars: ['view'], contacts: ['view'] }, hiddenFields: ['email'] }), 'a Role hiding the email');
    const seen: Record<string, unknown> = {};
    for (const hidden of [['start'], ['end'], ['email', 'start']]) {
      const name = `Reception ${key('r')}`;
      seen[`rest create ${hidden.join('+')}`] = refusal(await restAt.call('roles.create', { name, rights: { calendars: ['view'] }, hiddenFields: hidden }));
      seen[`mcp create ${hidden.join('+')}`] = refusal(await viaMcp('roles.create', { name, rights: { calendars: ['view'] }, hiddenFields: hidden }));
      seen[`rest update ${hidden.join('+')}`] = refusal(await restAt.call('roles.update', { id: role.id, hiddenFields: hidden }));
      seen[`mcp update ${hidden.join('+')}`] = refusal(await viaMcp('roles.update', { id: role.id, hiddenFields: hidden }));
    }
    const refused = { code: 'invalid_input', fields: ['hiddenFields'] };
    expect(seen).toEqual(Object.fromEntries(Object.keys(seen).map((k) => [k, refused])));
    const listed = ok<{ roles: { id: string; hiddenFields: string[] }[] }>(await restAt.call('roles.list', {}), 'listing the Roles');
    expect(listed.roles.find((r) => r.id === role.id)?.hiddenFields, 'the Role still hides the email').toEqual(['email']);
  }, 300_000);

  it('regression: the status-changed, cancelled and rescheduled triggers hand their steps the occurrence\'s date', async () => {
    const cal = await chair('Harbor Physio vestibular');
    const first = Date.parse(`${dateOf(h.clock.now() + 110 * DAY)}T10:00:00.000Z`);
    const b = await series(cal, await person('Marcus', 'Bell'), first, 5);
    const occ = b.occurrences;
    const flows: Record<string, string> = {};
    for (const [kind, options] of [
      ['appointment.status-changed', { calendarId: cal, status: 'confirmed' }],
      ['appointment.rescheduled', { calendarId: cal }],
      ['appointment.cancelled', { calendarId: cal }],
    ] as const) {
      const step: Step = { id: key('note'), kind: 'note', body: `occ={{trigger.occurrenceDate}} start={{trigger.start}}`, next: null };
      const t = { id: key('t'), kind, options, filter: null, start: step.id };
      const made = ok<{ id: string }>(await admin().call('workflows.create', { name: unique(`Harbor Physio ${kind}`), type: 'marketing', from: { format: 1, triggers: [t], steps: [step], settings: { reentry: true } } }), `making the ${kind} workflow`);
      ok(await admin().call('workflows.publish', { id: made.id }), 'publishing it');
      flows[kind] = made.id;
    }
    ok(await admin().call('calendars.bookings.update', { id: b.id, occurrenceDate: occ[1]?.originalDate, status: 'confirmed' }), 'confirming the second');
    ok(await admin().call('calendars.bookings.reschedule', { id: b.id, occurrenceDate: occ[2]?.originalDate, start: `${occ[2]?.originalDate ?? ''}T15:00:00.000Z` }), 'moving the third');
    ok(await admin().call('calendars.bookings.cancel', { id: b.id, occurrenceDate: occ[3]?.originalDate }), 'cancelling the fourth');
    const notes = async (workflowId: string) =>
      (
        await h.pools.admin.query<{ body: string }>(
          `SELECT l -> 'output' ->> 'body' AS body FROM workflow_enrollments e, jsonb_array_elements(e.log) l WHERE e.workflow_id = $1 AND NOT e.test AND l ->> 'stepId' IS NOT NULL AND l -> 'output' ->> 'body' IS NOT NULL`,
          [workflowId],
        )
      ).rows.map((r) => r.body);
    const read = async () => ({
      status: await notes(flows['appointment.status-changed'] ?? ''),
      moved: await notes(flows['appointment.rescheduled'] ?? ''),
      cancelled: await notes(flows['appointment.cancelled'] ?? ''),
    });
    const seen = await until(read, (s) => s.status.length > 0 && s.moved.length > 0 && s.cancelled.length > 0, 60);
    const occOf = (bodies: string[]) => bodies.map((x) => /occ=(\S*)/.exec(x)?.[1] ?? '');
    expect({ status: occOf(seen.status), moved: occOf(seen.moved), cancelled: occOf(seen.cancelled) }, JSON.stringify(seen)).toEqual({
      status: [occ[1]?.originalDate],
      moved: [occ[2]?.originalDate],
      cancelled: [occ[3]?.originalDate],
    });
  }, 300_000);

  it('regression: a workflow wait tied to occurrence A is neither re-timed nor ended by moving or cancelling occurrence B; moving A re-times it', async () => {
    const cal = await chair('Harbor Physio post-op');
    const first = Date.parse(`${dateOf(h.clock.now() + 120 * DAY)}T10:00:00.000Z`);
    const b = await series(cal, await person('Lena', 'Okafor'), first, 4);
    const occ = b.occurrences;
    const wait: Step = { id: key('wait'), kind: 'wait', until: { appointment: { offsetMinutes: -60 } }, next: null };
    const after: Step = { id: key('note'), kind: 'note', body: 'See you in an hour.', next: null };
    wait['next'] = after.id;
    const t = { id: key('t'), kind: 'appointment.status-changed', options: { calendarId: cal, status: 'confirmed' }, filter: null, start: wait.id };
    const made = ok<{ id: string }>(await admin().call('workflows.create', { name: unique('Harbor Physio day-before call'), type: 'marketing', from: { format: 1, triggers: [t], steps: [wait, after], settings: { reentry: true } } }), 'making the workflow');
    ok(await admin().call('workflows.publish', { id: made.id }), 'publishing it');
    const occA = occ[1];
    const occB = occ[2];
    ok(await admin().call('calendars.bookings.update', { id: b.id, occurrenceDate: occA?.originalDate, status: 'confirmed' }), 'confirming A');
    const run = async () => {
      await settle(2);
      const { rows } = await h.pools.admin.query<{ id: string }>('SELECT id FROM workflow_enrollments WHERE workflow_id = $1 AND NOT test ORDER BY started_at, id', [made.id]);
      const id = rows[0]?.id;
      if (!id) return null;
      const out = ok<{ status: string }>(await admin().call('workflows.enrollments.get', { id }), 'reading the Enrollment');
      return { status: out.status, raw: JSON.stringify(out) };
    };
    const waiting = await until(run, (r) => r !== null);
    const bMovedTo = `${occB?.originalDate ?? ''}T16:00:00.000Z`;
    ok(await admin().call('calendars.bookings.reschedule', { id: b.id, occurrenceDate: occB?.originalDate, start: bMovedTo }), 'moving B');
    await settle(6);
    const afterMove = await run();
    ok(await admin().call('calendars.bookings.cancel', { id: b.id, occurrenceDate: occB?.originalDate }), 'cancelling B');
    await settle(6);
    const afterCancel = await run();
    const aMovedTo = `${occA?.originalDate ?? ''}T17:00:00.000Z`;
    ok(await admin().call('calendars.bookings.reschedule', { id: b.id, occurrenceDate: occA?.originalDate, start: aMovedTo }), 'moving A');
    const afterA = await until(run, (r) => (r?.raw ?? '').includes(aMovedTo.slice(0, 16)));
    expect({
      guard: waiting?.status,
      afterMove: { status: afterMove?.status, knowsB: (afterMove?.raw ?? '').includes(bMovedTo.slice(0, 16)) },
      afterCancel: { status: afterCancel?.status, told: /cancelled/i.test(afterCancel?.raw ?? '') },
      afterA: { status: afterA?.status, knowsA: (afterA?.raw ?? '').includes(aMovedTo.slice(0, 16)) },
    }, `${afterCancel?.raw ?? ''}\n${afterA?.raw ?? ''}`).toEqual({ guard: 'active', afterMove: { status: 'active', knowsB: false }, afterCancel: { status: 'active', told: false }, afterA: { status: 'active', knowsA: true } });
  }, 300_000);
});

describe('8. the expanded list', () => {
  interface Paged {
    calA: string;
    calB: string;
    b: Full;
    dates: string[];
    days: { from: string; to: string };
    singles: string[];
  }
  let made: Promise<Paged> | null = null;
  function fixture(): Promise<Paged> {
    made ??= (async () => {
      const room = ok<{ id: string }>(await admin().call('calendars.resources.create', { name: unique('Treatment room'), timeZone: 'UTC', hours: allDay('UTC') }), 'adding a room').id;
      const calA = ok<{ id: string }>(
        await admin().call('calendars.create', { name: unique('Harbor Physio with Sam'), timeZone: 'UTC', durationMinutes: 60, slotIntervalMinutes: 60, noticeMinutes: 0, windowDays: 1500, resources: { pick: 'all', resourceIds: [room] }, assignment: { mode: 'one', userIds: [userId(h, 'Sam')], bookerPicks: false } }),
        "making Sam's Calendar",
      ).id;
      const calB = await chair('Harbor Physio drop-in');
      const d0 = dateOf(h.clock.now() + 130 * DAY);
      const b = await series(calA, await person('Rosa', 'Delgado'), Date.parse(`${d0}T10:00:00.000Z`), 5, { rule: 'FREQ=DAILY' });
      const dates = b.occurrences.map((o) => o.originalDate);
      ok(await admin().call('calendars.bookings.update', { id: b.id, occurrenceDate: dates[0], status: 'confirmed' }), 'confirming the first');
      ok(await admin().call('calendars.bookings.reschedule', { id: b.id, occurrenceDate: dates[1], start: `${dates[3] ?? ''}T15:00:00.000Z` }), 'moving the second after the fourth');
      ok(await admin().call('calendars.bookings.cancel', { id: b.id, occurrenceDate: dates[2] }), 'cancelling the third');
      const singles: string[] = [];
      for (const [first, last, start] of [
        ['Owen', 'Hart', `${dates[3] ?? ''}T10:00:00.000Z`],
        ['Priya', 'Shah', `${dates[0] ?? ''}T12:00:00.000Z`],
        ['Hana', 'Mori', `${dates[4] ?? ''}T18:00:00.000Z`],
        ['Marcus', 'Bell', `${dates[1] ?? ''}T10:00:00.000Z`],
      ] as const) {
        singles.push(ok<{ id: string }>(await admin().call('calendars.bookings.create', { calendarId: calB, contactId: await person(first, last), start }), `booking ${first}`).id);
      }
      return { calA, calB, b, dates, days: { from: dates[0] ?? '', to: dates[4] ?? '' }, singles };
    })();
    return made;
  }

  it('regression: paging one at a time across a series and single bookings (REST, the CLI, MCP, both orders) loses nothing and repeats nothing', async () => {
    const f = await fixture();
    const input = { filter: 'all', expand: 'occurrences', from: f.days.from, to: f.days.to, timeZone: 'UTC', calendarIds: [f.calA, f.calB] };
    const whole = await pages(admin(), input, 200);
    const back = await pages(admin(), { ...input, sort: '-start' }, 200);
    const seen = { rest: await pages(admin(), input, 1), cli: await pages(cli(), input, 1), mcp: await pages(mcp(), input, 1), restBack: await pages(admin(), { ...input, sort: '-start' }, 1), byTwo: await pages(admin(), input, 2) };
    expect({ whole: whole.length, unique: new Set(whole).size, back: [...back].reverse() }, 'guard: nine items, each once, the latest-first list the reverse').toEqual({ whole: 9, unique: 9, back: whole });
    expect(seen).toEqual({ rest: whole, cli: whole, mcp: whole, restBack: back, byTwo: whole });
  }, 300_000);

  it('regression: status, cancelled, staff and search filters apply to each occurrence', async () => {
    const f = await fixture();
    const base = { filter: 'all', expand: 'occurrences', from: f.days.from, to: f.days.to, timeZone: 'UTC', calendarIds: [f.calA, f.calB] };
    const of = async (extra: Record<string, unknown>) => (await pages(admin(), { ...base, ...extra }, 200)).map((x) => x.split('|')[1] || 'single');
    expect({
      confirmed: await of({ status: 'confirmed' }),
      cancelled: await of({ filter: 'cancelled' }),
      sam: (await of({ userIds: [userId(h, 'Sam')] })).length,
      kim: await of({ userIds: [userId(h, 'Kim')] }),
      rosa: (await of({ search: 'Delgado' })).sort(),
    }).toEqual({ confirmed: [f.dates[0]], cancelled: [f.dates[2]], sam: 5, kim: [], rosa: [...f.dates].sort() });
  }, 300_000);

  it('regression: with expand off, the list shows the series once, as the series, with no occurrenceDate', async () => {
    const f = await fixture();
    const out = ok<Listed>(await admin().call('calendars.bookings.list', { filter: 'all', from: f.days.from, to: f.days.to, timeZone: 'UTC', calendarIds: [f.calA] }), 'listing without expand');
    expect(out.bookings.map((x) => ({ id: x.id, hasDate: 'occurrenceDate' in x, series: x.series, start: x.start }))).toEqual([{ id: f.b.id, hasDate: false, series: { id: f.b.id, originalDate: null }, start: f.b.start }]);
  }, 300_000);
});

describe('9. the change-or-cancel page, as a visitor', () => {
  const visitorDriver = () => h.anonymous(BRAND, 'Acme').driver('rest');

  it('regression: picking one appointment of a series and moving it, then picking another and cancelling it, changes only those', async () => {
    const cal = await chair('Harbor Physio evening class');
    const first = Date.parse(`${dateOf(h.clock.now() + 3 * DAY)}T10:00:00.000Z`);
    const b = await series(cal, await person('Rosa', 'Delgado'), first, 4);
    const occ = b.occurrences;
    const link = (await get(b.id)).selfService?.link ?? '';
    const page = await (await browser()).page({ host: host(), timezoneId: 'UTC' });
    await page.goto(new URL(link, `https://${host()}`).href);
    const picks = page.getByTestId('booking-manage-occurrence');
    await picks.first().waitFor({ state: 'visible', timeout: 20_000 });
    const listed = await picks.count();
    await picks.nth(1).click();
    await page.getByTestId('booking-manage-change').click();
    const slots = page.getByTestId('booking-manage-slot');
    await slots.first().waitFor({ state: 'visible', timeout: 20_000 });
    await slots.last().click();
    await page.getByTestId('booking-manage-move').click();
    await page.getByTestId('booking-manage-done').waitFor({ state: 'visible', timeout: 20_000 });
    const moved = await get(b.id);
    await page.goto(new URL(link, `https://${host()}`).href);
    await picks.first().waitFor({ state: 'visible', timeout: 20_000 });
    await picks.nth(3).click();
    await page.getByTestId('booking-manage-cancel').click();
    await page.getByTestId('booking-manage-cancel-confirm').click();
    await page.getByTestId('booking-manage-done').waitFor({ state: 'visible', timeout: 20_000 });
    const after = await get(b.id);
    const second = moved.occurrences[1];
    expect({
      listed,
      movedSecond: second !== undefined && second.start !== occ[1]?.start && second.state === 'moved',
      othersAfterMove: [0, 2, 3].map((i) => moved.occurrences[i]?.start === occ[i]?.start && moved.occurrences[i]?.state === 'booked'),
      afterCancel: after.occurrences.map((o) => o.state),
      series: after.status,
    }).toEqual({ listed: 4, movedSecond: true, othersAfterMove: [true, true, true], afterCancel: ['booked', 'moved', 'booked', 'cancelled'], series: 'booked' });
  }, 300_000);

  it("regression: the cut-off is judged on the picked appointment's own start: the near one shows it is too late and is refused, a later one is cancelled", async () => {
    const cal = await chair('Harbor Physio morning class', 'UTC', { selfServiceUntilHours: 48 });
    const first = hourAhead(24);
    const b = await series(cal, await person('Owen', 'Hart'), first, 3);
    const occ = b.occurrences;
    const link = (await get(b.id)).selfService?.link ?? '';
    const token = (await get(b.id)).selfService?.token ?? '';
    const page = await (await browser()).page({ host: host(), timezoneId: 'UTC' });
    await page.goto(new URL(link, `https://${host()}`).href);
    const picks = page.getByTestId('booking-manage-occurrence');
    await picks.first().waitFor({ state: 'visible', timeout: 20_000 });
    await picks.nth(0).click();
    const nearOffersCancel = await page.getByTestId('booking-manage-cancel').isVisible();
    await picks.nth(1).click();
    await page.getByTestId('booking-manage-cancel').waitFor({ state: 'visible', timeout: 20_000 });
    await page.getByTestId('booking-manage-cancel').click();
    await page.getByTestId('booking-manage-cancel-confirm').click();
    await page.getByTestId('booking-manage-done').waitFor({ state: 'visible', timeout: 20_000 });
    const nearByApi = await visitorDriver().call('calendars.bookings.cancel', { id: b.id, token, occurrenceDate: occ[0]?.originalDate });
    const nearMove = await visitorDriver().call('calendars.bookings.reschedule', { id: b.id, token, occurrenceDate: occ[0]?.originalDate, start: iso(first + 3 * HOUR) });
    const after = await get(b.id);
    expect({ nearOffersCancel, nearByApi: code(nearByApi), nearMove: code(nearMove), states: after.occurrences.map((o) => o.state) }, `${said(nearByApi)} | ${said(nearMove)}`).toEqual({
      nearOffersCancel: false,
      nearByApi: 'forbidden',
      nearMove: 'forbidden',
      states: ['booked', 'cancelled', 'booked'],
    });
  }, 300_000);

  it("regression: a visitor's move of all the series, naming a later appointment, moves the near appointment inside the cut-off too", async () => {
    const cal = await chair('Harbor Physio lunchtime class', 'UTC', { selfServiceUntilHours: 48 });
    const first = hourAhead(24);
    const b = await series(cal, await person('Hana', 'Mori'), first, 3);
    const occ = b.occurrences;
    const token = (await get(b.id)).selfService?.token ?? '';
    const out = await visitorDriver().call('calendars.bookings.reschedule', { id: b.id, token, occurrenceDate: occ[2]?.originalDate, scope: 'all', start: iso(Date.parse(occ[2]?.start ?? '') + 2 * HOUR) });
    const after = await get(b.id);
    expect({ refused: !out.ok, near: after.occurrences[0]?.start }, said(out)).toEqual({ refused: true, near: occ[0]?.start });
  }, 180_000);

  it("regression: another visitor's token reaches neither this series nor any occurrence of it", async () => {
    const cal = await chair('Harbor Physio weekend class');
    const first = Date.parse(`${dateOf(h.clock.now() + 5 * DAY)}T10:00:00.000Z`);
    const b = await series(cal, await person('Lena', 'Okafor'), first, 3);
    const other = await series(cal, await person('Marcus', 'Bell'), first + 2 * HOUR, 3);
    const theirs = (await get(other.id)).selfService?.token ?? '';
    const date = b.occurrences[1]?.originalDate;
    const v = visitorDriver();
    const seen = {
      read: code(await v.call('calendars.bookings.manage-get', { id: b.id, token: theirs })),
      move: code(await v.call('calendars.bookings.reschedule', { id: b.id, token: theirs, occurrenceDate: date, start: `${date ?? ''}T15:00:00.000Z` })),
      cancel: code(await v.call('calendars.bookings.cancel', { id: b.id, token: theirs, occurrenceDate: date })),
      following: code(await v.call('calendars.bookings.cancel', { id: b.id, token: theirs, occurrenceDate: date, scope: 'following' })),
    };
    const after = await get(b.id);
    expect({ seen, unchanged: shape(after) }).toEqual({ seen: { read: 'unauthenticated', move: 'unauthenticated', cancel: 'unauthenticated', following: 'unauthenticated' }, unchanged: shape(b) });
  }, 180_000);
});

describe("9b. the appointment drawer's This and following, as staff", () => {
  async function details(id: string, date: string | undefined) {
    const page = await (await browser()).page({ as: ADMIN, subAccount: 'Acme', timezoneId: 'UTC' });
    await page.goto((await browser()).path('Acme', `calendars/appointments/${id}?date=${date ?? ''}`));
    await page.getByTestId('booking-time').waitFor({ state: 'visible', timeout: 20_000 });
    return page;
  }

  it('regression: Move, This and following, with a time of its own moves that appointment and the later ones by one shift and leaves the earlier ones', async () => {
    const cal = await chair('Harbor Physio strength class');
    const first = Date.parse(`${dateOf(h.clock.now() + 150 * DAY)}T10:00:00.000Z`);
    const b = await series(cal, await person('Marcus', 'Bell'), first, 4);
    const occ = b.occurrences;
    const page = await details(b.id, occ[1]?.originalDate);
    await page.getByTestId('reschedule-open').click();
    await page.getByTestId('scope-following').click();
    await page.getByTestId('scope-confirm').click();
    await page.getByTestId('reschedule').waitFor({ state: 'visible', timeout: 20_000 });
    await page.getByTestId('reschedule-mode-custom').click();
    await page.getByTestId('reschedule-time').fill('15:00');
    await page.getByTestId('reschedule-submit').click();
    const after = await until(() => get(b.id), (x) => x.occurrences[1]?.start !== occ[1]?.start, 60);
    const shift = (i: number) => Date.parse(after.occurrences[i]?.start ?? '') - Date.parse(occ[i]?.start ?? '');
    expect({ first: shift(0), moved: shift(1) !== 0, sameShift: [shift(2), shift(3)].every((s) => s === shift(1)) }, JSON.stringify(after.occurrences)).toEqual({ first: 0, moved: true, sameShift: true });
  }, 300_000);

  it('regression: Cancel, This and following ends the series the day before that appointment', async () => {
    const cal = await chair('Harbor Physio balance class');
    const first = Date.parse(`${dateOf(h.clock.now() + 160 * DAY)}T10:00:00.000Z`);
    const b = await series(cal, await person('Lena', 'Okafor'), first, 4);
    const occ = b.occurrences;
    const page = await details(b.id, occ[2]?.originalDate);
    await page.getByTestId('booking-cancel').click();
    await page.getByTestId('scope-following').click();
    await page.getByTestId('scope-confirm').click();
    const after = await until(() => get(b.id), (x) => x.occurrences.length < occ.length, 60);
    expect({ status: after.status, dates: after.occurrences.map((o) => [o.originalDate, o.state]) }).toEqual({
      status: 'booked',
      dates: [
        [occ[0]?.originalDate, 'booked'],
        [occ[1]?.originalDate, 'booked'],
      ],
    });
  }, 300_000);
});

describe('10. isolation', () => {
  it("regression: another Sub-account and another Account can't name or reach an occurrence of Acme's series over REST or MCP", async () => {
    const cal = await chair('Harbor Physio private session');
    const first = Date.parse(`${dateOf(h.clock.now() + 140 * DAY)}T10:00:00.000Z`);
    const b = await series(cal, await person('Priya', 'Shah'), first, 3);
    const date = b.occurrences[1]?.originalDate;
    const seen: Record<string, string> = {};
    for (const [who, sub] of [['Birch Admin', 'Birch'], ['Owner of Juniper', 'Juniper']] as const) {
      for (const surface of ['rest', 'mcp'] as const) {
        const d = surface === 'rest' ? rest(h, who, sub) : h.assistant(who, { subAccount: sub }).driver('mcp');
        const tries: [string, string, Record<string, unknown>][] = [
          ['get', 'calendars.bookings.get', { id: b.id, occurrenceDate: date }],
          ['update', 'calendars.bookings.update', { id: b.id, occurrenceDate: date, status: 'confirmed' }],
          ['cancel', 'calendars.bookings.cancel', { id: b.id, occurrenceDate: date }],
          ['following', 'calendars.bookings.cancel', { id: b.id, occurrenceDate: date, scope: 'following' }],
          ['move', 'calendars.bookings.reschedule', { id: b.id, occurrenceDate: date, start: `${date ?? ''}T15:00:00.000Z` }],
        ];
        for (const [what, tool, input] of tries) {
          const c = code(await d.call(tool, input));
          seen[`${sub} ${surface} ${what}`] = c === 'approval_required' ? 'not_found' : c;
        }
        const listed = ok<Listed>(await d.call('calendars.bookings.list', { filter: 'all', expand: 'occurrences', from: dateOf(first), to: dateOf(first + 20 * DAY), timeZone: 'UTC' }), 'listing');
        seen[`${sub} ${surface} list`] = listed.bookings.some((x) => x.id === b.id) ? 'listed' : 'not_found';
      }
    }
    const after = await get(b.id);
    expect({ seen, unchanged: shape(after) }).toEqual({ seen: Object.fromEntries(Object.keys(seen).map((k) => [k, 'not_found'])), unchanged: shape(b) });
  }, 240_000);
});

describe('5. reminders (the clock moves)', () => {
  interface Due {
    due: boolean;
    reason: string | null;
  }
  const due = async (input: Record<string, unknown>) => ok<Due>(await admin().call('calendars.reminders.due', input), `asking whether a reminder is due ${JSON.stringify(input)}`);

  it("regression: calendars.reminders.due answers the old shape {bookingId, start} and the new one with originalDate: due for a live occurrence, not for one moved, cancelled or marked no-show", async () => {
    const cal = await chair('Harbor Physio check-in');
    const contactId = await person('Marcus', 'Bell');
    const past = await series(cal, contactId, Math.floor(h.clock.now() / HOUR) * HOUR - 14 * DAY, 5);
    const p = past.occurrences;
    ok(await admin().call('calendars.bookings.update', { id: past.id, occurrenceDate: p[1]?.originalDate, status: 'no-show' }), 'marking last week no-show');
    const cal2 = await chair('Harbor Physio follow-up');
    const future = await series(cal2, await person('Rosa', 'Delgado'), Date.parse(`${dateOf(h.clock.now() + 150 * DAY)}T10:00:00.000Z`), 4);
    const f = future.occurrences;
    const liveOld = await due({ bookingId: future.id, start: f[0]?.start });
    const liveNew = await due({ bookingId: future.id, originalDate: f[0]?.originalDate, start: f[0]?.start });
    ok(await admin().call('calendars.bookings.reschedule', { id: future.id, occurrenceDate: f[1]?.originalDate, start: `${f[1]?.originalDate ?? ''}T14:00:00.000Z` }), 'moving the second');
    ok(await admin().call('calendars.bookings.cancel', { id: future.id, occurrenceDate: f[2]?.originalDate }), 'cancelling the third');
    expect({
      liveOld: liveOld.due,
      liveNew: liveNew.due,
      movedOld: (await due({ bookingId: future.id, start: f[1]?.start })).due,
      movedNewTime: (await due({ bookingId: future.id, start: `${f[1]?.originalDate ?? ''}T14:00:00.000Z` })).due,
      cancelledOld: (await due({ bookingId: future.id, start: f[2]?.start })).due,
      cancelledNew: (await due({ bookingId: future.id, originalDate: f[2]?.originalDate, start: f[2]?.start })).due,
      noShowOld: (await due({ bookingId: past.id, start: p[1]?.start })).due,
      noShowNew: (await due({ bookingId: past.id, originalDate: p[1]?.originalDate, start: p[1]?.start })).due,
      laterAfterNoShow: (await due({ bookingId: past.id, start: p[3]?.start })).due,
    }).toEqual({ liveOld: true, liveNew: true, movedOld: false, movedNewTime: true, cancelledOld: false, cancelledNew: false, noShowOld: false, noShowNew: false, laterAfterNoShow: true });
  }, 180_000);

  it("regression: a no-show takes that occurrence's reminders still queued off the booking, and leaves the later occurrences' reminders queued", async () => {
    const cal = await chair('Harbor Physio intake');
    ok(await admin().call('calendars.reminders.set', { calendarId: cal, reminders: [{ minutesBefore: 60, channel: 'email', body: 'Harbor Physio reminder for {{booking.start}}' }], window: null }), 'setting a reminder');
    const b = await series(cal, await person('Lena', 'Okafor'), Math.floor(h.clock.now() / HOUR) * HOUR - 14 * DAY, 5);
    const o = b.occurrences;
    ok(await admin().call('calendars.bookings.update', { id: b.id, occurrenceDate: o[1]?.originalDate, status: 'no-show' }), 'marking last week no-show');
    await settle(4);
    const after = await get(b.id);
    const of = (start: string | undefined) => after.reminders.filter((r) => Date.parse(r.dueAt) + r.offsetMinutes * MINUTE === Date.parse(start ?? '')).map((r) => r.status);
    const noShow = after.reminders.filter((r) => Date.parse(r.dueAt) + r.offsetMinutes * MINUTE === Date.parse(o[1]?.start ?? '')).map((r) => ({ status: r.status, saysNoShow: /no-show/.test(r.detail ?? '') }));
    expect({ noShow, nextWeek: of(o[3]?.start), inTwoWeeks: of(o[4]?.start) }, JSON.stringify(after.reminders)).toEqual({ noShow: [{ status: 'removed', saysNoShow: true }], nextWeek: ['queued'], inTwoWeeks: ['queued'] });
  }, 180_000);

  it("regression: a moved occurrence's reminder goes at its new time, not its old one; a cancelled occurrence's never goes; a later one's goes", async () => {
    const word = key('rmd');
    const cal = await chair('Harbor Physio daily exercises');
    ok(await admin().call('calendars.reminders.set', { calendarId: cal, reminders: [{ minutesBefore: 60, channel: 'email', body: `Harbor Physio reminder ${word} for {{booking.start}}` }], window: null }), 'setting a reminder');
    const contactId = await person('Priya', 'Shah');
    const t0 = hourAhead(4);
    const b = await series(cal, contactId, t0, 4, { rule: 'FREQ=DAILY' });
    const o = b.occurrences;
    const newStart = t0 + 3 * HOUR;
    ok(await admin().call('calendars.bookings.reschedule', { id: b.id, occurrenceDate: o[0]?.originalDate, start: iso(newStart) }), 'moving the first three hours on');
    ok(await admin().call('calendars.bookings.cancel', { id: b.id, occurrenceDate: o[1]?.originalDate }), 'cancelling the second');
    const reminded = async () => (await messagesTo(contactId)).filter((m) => m.includes(word));
    const to = async (at: number) => {
      await h.clock.advance(Math.max(0, at - h.clock.now()));
      await settle(6);
    };
    await to(t0 - HOUR + 5 * MINUTE);
    const atOldTime = (await reminded()).length;
    await to(newStart - HOUR + 5 * MINUTE);
    const atNewTime = await until(reminded, (m) => m.length >= 1);
    await to(Date.parse(o[1]?.start ?? '') - HOUR + 5 * MINUTE);
    const atCancelled = (await reminded()).length;
    await to(Date.parse(o[2]?.start ?? '') - HOUR + 5 * MINUTE);
    const atThird = await until(reminded, (m) => m.length >= 2);
    const clock = (at: number) => new Intl.DateTimeFormat('en-US', { timeZone: 'UTC', hour: 'numeric', minute: '2-digit', hour12: true }).format(new Date(at));
    expect({ atOldTime, atNewTime: atNewTime.length, saysNewTime: (atNewTime[0] ?? '').includes(clock(newStart)), atCancelled, atThird: atThird.length }, JSON.stringify(atThird)).toEqual({
      atOldTime: 0,
      atNewTime: 1,
      saysNewTime: true,
      atCancelled: 1,
      atThird: 2,
    });
  }, 300_000);
});
