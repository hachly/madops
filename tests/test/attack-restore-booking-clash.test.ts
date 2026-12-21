// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { newId } from '@mados/shared';
import { afterAll, afterEach, beforeAll, describe, expect, it } from 'vitest';
import { boot, type Driver, type Harness } from '../src/index.ts';
import { BRAND, OWNER, allDay, asVisitor, book, calendar, code, contact, contacts, instant, liveRowsHolding, ok, rest, unique, userId, type BookingOut } from './attack-calendars.ts';
import { connect } from './attack-payments.ts';
import { STAFF_ACTIONS } from './attack-records.ts';

let h: Harness;
beforeAll(async () => {
  h = await boot({ engine: true });
}, 240_000);
afterAll(async () => {
  await h.close();
});

const DAY = 86_400_000;
const MINUTE = 60_000;
const CHECK = 'calendars.bookings.clashes.check';
const FOUND = 'calendars.bookings.clashes-elsewhere';
const CLEARED = 'calendars.bookings.clashes-elsewhere.cleared';
const ONE = 'An appointment clashes with one in another Sub-account';
const many = (n: number) => `${n} appointments clash with ones in another Sub-account`;
const ADMIN_OF_HARBOR = 'Admin of Harbor';

interface Item {
  id: string;
  kind: string;
  title: string;
  detail: string;
  subAccountId: string | null;
  about: { kind: string; id: string } | null;
  fix?: { label: string; tool: string | null; input: unknown; url: string | null };
}

interface Cal {
  id: string;
  name: string;
}

const sleep = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms));
const cedarsId = () => h.world.subAccount('Cedar').id;
const account = () => rest(h, OWNER, null);
const on = (offset: number) => new Date(h.clock.now() + offset * DAY).toISOString().slice(0, 10);
const at = (date: string, time: string) => instant(date, time, 'UTC');
const later = (start: string, minutes: number) => new Date(Date.parse(start) + minutes * MINUTE).toISOString();

function the<T>(value: T | undefined, what = 'what the test made'): T {
  if (value === undefined) throw new Error(`${what} is missing`);
  return value;
}

const WEEKDAYS = ['Sunday', 'Monday', 'Tuesday', 'Wednesday', 'Thursday', 'Friday', 'Saturday'];
const MONTHS = ['January', 'February', 'March', 'April', 'May', 'June', 'July', 'August', 'September', 'October', 'November', 'December'];
function spoken(instantAt: string): string {
  const d = new Date(instantAt);
  const hour = d.getUTCHours();
  return `${WEEKDAYS[d.getUTCDay()] ?? ''} ${d.getUTCDate()} ${MONTHS[d.getUTCMonth()] ?? ''} ${d.getUTCFullYear()}, ${hour % 12 === 0 ? 12 : hour % 12}:${String(d.getUTCMinutes()).padStart(2, '0')} ${hour < 12 ? 'AM' : 'PM'} UTC`;
}
const line = (calendarName: string, start: string, heldFrom: string, heldTo: string, who = `${OWNER} is also held`) =>
  `${calendarName} on ${spoken(start)}: ${who} in another Sub-account from ${spoken(heldFrom)} to ${spoken(heldTo)}.`;
const linesOf = (item: Item | undefined): string[] => (item?.detail ?? '').split('\n').slice(1);
const shown = (items: readonly Item[]) => items.map((item) => ({ title: item.title, about: item.about?.id ?? null, subAccountId: item.subAccountId }));

const cals = new Map<string, Cal>();
async function ownersCalendar(subAccount: string): Promise<Cal> {
  const made = cals.get(subAccount);
  if (made) return made;
  const d = rest(h, OWNER, subAccount);
  ok(await d.call('calendars.schedules.set', { userId: userId(h, OWNER), hours: allDay('UTC') }), `setting the Owner's hours in ${subAccount}`);
  const name = unique(subAccount === 'Cedar' ? 'Fittings' : 'Zanzibar');
  const cal = { id: (await calendar(h, { name, timeZone: 'UTC', hours: allDay('UTC'), assignment: { mode: 'one', userIds: [userId(h, OWNER)], bookerPicks: false } }, d)).id, name };
  cals.set(subAccount, cal);
  return cal;
}

async function clashItems(subAccount: string | null, who = OWNER): Promise<Item[]> {
  const input = subAccount === null ? { wholeAccount: true } : {};
  return ok<{ items: Item[] }>(await rest(h, who, subAccount).call('needs-attention.list', input), 'reading Needs attention').items.filter((item) => item.kind === 'booking-clash');
}

async function cedarSays(wanted: unknown, ms = 30_000): Promise<unknown> {
  const read = async () => shown(await clashItems('Cedar'));
  let seen = await read();
  for (let waited = 0; JSON.stringify(seen) !== JSON.stringify(wanted) && waited < ms; waited += 250) {
    await sleep(250);
    seen = await read();
  }
  return seen;
}

interface Told {
  type: 'found' | 'cleared';
  subAccountId: string | null;
  recordId: string | null;
  data: Record<string, unknown>;
}

async function mark(): Promise<string> {
  const { rows } = await h.pools.admin.query<{ seq: string }>('SELECT coalesce(max(seq), 0)::text AS seq FROM outbox_events');
  return rows[0]?.seq ?? '0';
}

async function toldSince(since: string, ms = 30_000): Promise<Told[]> {
  for (let waited = 0; ; waited += 100) {
    const { rows } = await h.pools.admin.query<{ event_type: string; sub_account_id: string | null; record_id: string | null; data: Record<string, unknown>; taken: boolean }>(
      `SELECT e.event_type, e.sub_account_id, e.record_id, e.data,
              EXISTS (SELECT 1 FROM outbox_receipts r WHERE r.consumer = 'platform.notifications' AND r.event_id = e.event_id) AS taken
         FROM outbox_events e WHERE e.seq > $1::bigint AND e.event_type = ANY ($2::text[]) ORDER BY e.seq`,
      [since, [FOUND, CLEARED]],
    );
    if (rows.every((r) => r.taken)) return rows.map((r) => ({ type: r.event_type === FOUND ? 'found' : 'cleared', subAccountId: r.sub_account_id, recordId: r.record_id, data: r.data }));
    if (waited >= ms) throw new Error(`Needs attention took ${rows.filter((r) => r.taken).length} of ${rows.length} clash events in ${ms} ms`);
    await sleep(100);
  }
}
const where = (events: readonly Told[]) => events.map((e) => [e.type, e.subAccountId]);

const elsewhere: string[] = [];
async function bookElsewhere(calendarId: string, start: string, extra: Record<string, unknown> = {}, what = 'booking in Acme at a time Cedar freed'): Promise<BookingOut> {
  const made = await book(rest(h, OWNER, 'Acme'), { calendarId, contactId: await contact(h), start, ...extra }, what);
  elsewhere.push(made.id);
  return made;
}
async function bookHere(calendarId: string, start: string, extra: Record<string, unknown> = {}, what = 'booking in Cedar'): Promise<BookingOut> {
  return book(rest(h, OWNER, 'Cedar'), { calendarId, contactId: await contact(h, {}, 'Cedar'), start, ...extra }, what);
}

async function trash(): Promise<string> {
  const out = await account().call('clients.delete', { id: cedarsId(), confirmName: 'Cedar' });
  ok(out, 'deleting Cedar');
  return out.ok ? ((out.operation as { entryId?: string } | null)?.entryId ?? '') : '';
}
async function resume(): Promise<void> {
  ok(await account().call('clients.resume', { id: cedarsId() }), 'resuming Cedar');
}
async function trashedAt(): Promise<Date | null> {
  const { rows } = await h.pools.admin.query<{ deleted_at: Date | null }>('SELECT deleted_at FROM sub_accounts WHERE id = $1', [cedarsId()]);
  return rows[0]?.deleted_at ?? null;
}
async function keptForCedar(): Promise<number> {
  const { rows } = await h.pools.admin.query<{ n: string }>(`SELECT count(*) AS n FROM platform_attention WHERE sub_account_id = $1 AND data->>'kind' = 'booking-clash'`, [cedarsId()]);
  return Number(rows[0]?.n ?? 0);
}

async function restoreCedar(d: Driver = account(), what = 'restoring Cedar'): Promise<{ entryId: string; told: Told[] }> {
  const since = await mark();
  const out = await d.call('clients.restore', { id: cedarsId() });
  const restored = ok<{ id: string; deletedAt: string | null; pausedAt: string | null }>(out, what);
  expect({ id: restored.id, deleted: restored.deletedAt, paused: restored.pausedAt !== null }, `${what}: it goes through, and Cedar is back, still paused`).toEqual({ id: cedarsId(), deleted: null, paused: true });
  expect(await trashedAt(), `${what}: Cedar is out of the trash`).toBeNull();
  const entryId = out.ok ? ((out.operation as { entryId?: string } | null)?.entryId ?? '') : '';
  return { entryId, told: await toldSince(since) };
}

interface Scene {
  cedar: Cal;
  acme: Cal;
  here: BookingOut[];
  there: BookingOut[];
}

async function clashing(day: string, times: readonly string[], options: { meanwhile?: readonly string[]; beforeTrash?: () => Promise<void> } = {}): Promise<Scene> {
  const cedar = await ownersCalendar('Cedar');
  const acme = await ownersCalendar('Acme');
  const here: BookingOut[] = [];
  for (const time of times) here.push(await bookHere(cedar.id, at(day, time)));
  await options.beforeTrash?.();
  await trash();
  const there: BookingOut[] = [];
  for (const time of options.meanwhile ?? times) there.push(await bookElsewhere(acme.id, at(day, time)));
  return { cedar, acme, here, there };
}

let roles = 0;
async function withRole<T>(who: string, back: 'admin' | 'user', rights: Record<string, readonly string[]>, fn: () => Promise<T>): Promise<T> {
  const role = await h.roles.create(await h.tenant(OWNER, null), { name: `Clash role ${++roles}`, rights });
  if (!role.id) throw new Error('the Role has no id');
  await h.roles.assign(await h.tenant(OWNER, null), userId(h, who), { roleId: role.id });
  try {
    return await fn();
  } finally {
    await h.roles.assign(await h.tenant(OWNER, null), userId(h, who), { builtIn: back });
  }
}

async function sees(who: string, subAccount: string | null, wholeAccount = false): Promise<number | string> {
  const out = await rest(h, who, subAccount).call('needs-attention.list', wholeAccount ? { wholeAccount: true } : {});
  return out.ok ? (out.data as { items: Item[] }).items.filter((item) => item.kind === 'booking-clash').length : out.error.code;
}

afterEach(async () => {
  await account().call('clients.restore', { id: cedarsId() });
  await account().call('clients.resume', { id: cedarsId() });
  for (const id of elsewhere.splice(0)) await rest(h, OWNER, 'Acme').call('calendars.bookings.cancel', { id });
  const since = await mark();
  await rest(h, OWNER, 'Cedar').call(CHECK, {});
  await rest(h, OWNER, 'Acme').call(CHECK, {});
  await toldSince(since);
}, 120_000);

describe('restoring a Sub-account whose freed time was booked in another meanwhile', () => {
  it('the restore goes through, Cedar gets one item for both clashing bookings, and it goes once one is moved and the other cancelled', async () => {
    const day = new Date(h.clock.now() + 60 * 86_400_000).toISOString().slice(0, 10);
    const ten = instant(day, '10:00', 'UTC');
    const noon = instant(day, '12:00', 'UTC');
    const cedarId = h.world.subAccount('Cedar').id;
    const cedar = await ownersCalendar('Cedar');
    const first = await book(rest(h, OWNER, 'Cedar'), { calendarId: cedar.id, contactId: await contact(h, {}, 'Cedar'), start: ten }, 'booking the Owner in Cedar at ten');
    const second = await book(rest(h, OWNER, 'Cedar'), { calendarId: cedar.id, contactId: await contact(h, {}, 'Cedar'), start: noon }, 'booking the Owner in Cedar at noon');
    const acme = await ownersCalendar('Acme');
    expect(await clashItems(null), 'nothing clashes before Cedar is deleted').toEqual([]);

    ok(await rest(h, OWNER, null).call('clients.delete', { id: cedarId, confirmName: 'Cedar' }), 'deleting Cedar');
    try {
      for (const start of [ten, noon]) await book(rest(h, OWNER, 'Acme'), { calendarId: acme.id, contactId: await contact(h), start }, 'booking the Owner in Acme at a time Cedar freed');
    } finally {
      const restored = ok<{ id: string; deletedAt: string | null; pausedAt: string | null }>(await rest(h, OWNER, null).call('clients.restore', { id: cedarId }), 'restoring Cedar with two clashes');
      expect({ id: restored.id, deleted: restored.deletedAt, paused: restored.pausedAt !== null }, 'the restore goes through, and Cedar is back, still paused').toEqual({ id: cedarId, deleted: null, paused: true });
    }
    try {
      const both = [{ title: '2 appointments clash with ones in another Sub-account', about: first.id, subAccountId: cedarId }];
      expect(await cedarSays(both), 'one item in Cedar for both bookings, opening the sooner').toEqual(both);
      expect((await clashItems(null)).map((item) => item.subAccountId), 'across the Account it is one item, and Cedar\'s').toEqual([cedarId]);

      ok(await rest(h, OWNER, 'Cedar').call('calendars.bookings.reschedule', { id: first.id, start: instant(day, '15:00', 'UTC') }), "moving Cedar's ten o'clock booking to a free time");
      const one = [{ title: 'An appointment clashes with one in another Sub-account', about: second.id, subAccountId: cedarId }];
      expect(await cedarSays(one), 'the same item, now naming the one booking that still clashes').toEqual(one);

      ok(await rest(h, OWNER, 'Cedar').call('calendars.bookings.cancel', { id: second.id }), "cancelling Cedar's noon booking");
      expect(await cedarSays([]), 'with nothing clashing, the item goes').toEqual([]);
      expect(await clashItems(null), 'and none is left across the Account').toEqual([]);
    } finally {
      ok(await rest(h, OWNER, null).call('clients.resume', { id: cedarId }), 'resuming Cedar');
    }
  }, 8 * 60_000);
});

describe('who restores', () => {
  it('a master key restores Cedar as a person does: restored, and Cedar holds the item for its clash', async () => {
    const s = await clashing(on(70), ['10:00']);
    const made = ok<{ key: { id: string }; secret: string }>(await account().call('keys.create', { name: `restorer ${newId().slice(-6)}`, kind: 'master' }), 'making a master key');
    const key = h.app({ id: made.key.id, secret: made.secret }, { subAccount: null, brand: BRAND }).driver('rest');
    const restored = await restoreCedar(key, 'restoring Cedar with a master key');
    expect(where(restored.told), 'the restore raised the item, in Cedar').toEqual([['found', cedarsId()]]);
    expect(shown(await clashItems('Cedar')), 'Cedar holds one item for its booking').toEqual([{ title: ONE, about: the(s.here[0]).id, subAccountId: cedarsId() }]);
    const { rows } = await h.pools.admin.query<{ principal_kind: string; principal_id: string }>('SELECT principal_kind, principal_id FROM activity_log WHERE id = $1', [restored.entryId]);
    expect(rows, "the restore is the key's own in the Activity log").toEqual([{ principal_kind: 'app', principal_id: made.key.id }]);
  }, 5 * 60_000);

  it('a User with no right to Calendars restores Cedar: restored, Cedar holds the item, and it is not shown to them', async () => {
    const s = await clashing(on(71), ['10:00']);
    await withRole(ADMIN_OF_HARBOR, 'admin', { clients: ['view', 'edit', 'delete'], contacts: ['view'] }, async () => {
      const restored = await restoreCedar(rest(h, ADMIN_OF_HARBOR, null), 'restoring Cedar as a User with no right to Calendars');
      expect(where(restored.told), 'the restore raised the item, in Cedar').toEqual([['found', cedarsId()]]);
      await resume();
      expect(shown(await clashItems('Cedar')), 'the Owner is shown one item in Cedar').toEqual([{ title: ONE, about: the(s.here[0]).id, subAccountId: cedarsId() }]);
      const since = await mark();
      expect(
        { ownCheck: code(await rest(h, ADMIN_OF_HARBOR, 'Cedar').call(CHECK, {})), inCedar: await sees(ADMIN_OF_HARBOR, 'Cedar'), acrossTheAccount: await sees(ADMIN_OF_HARBOR, null, true) },
        'the restorer may not run the check themselves, and is not shown the item',
      ).toEqual({ ownCheck: 'forbidden', inCedar: 0, acrossTheAccount: 0 });
      expect(await toldSince(since), 'their refused check raised nothing').toEqual([]);
    });
  }, 5 * 60_000);

  it('with Calendars switched off in Cedar the restore still goes through and Cedar holds the item, which goes once Calendars is on again and the booking cancelled', async () => {
    const switched = (to: boolean) => account().call('clients.features.set', { target: { subAccountId: cedarsId() }, features: { calendars: to } });
    const s = await clashing(on(72), ['10:00'], {
      beforeTrash: async () => {
        ok(await switched(false), 'switching Calendars off in Cedar');
      },
    });
    try {
      const restored = await restoreCedar(account(), 'restoring Cedar with Calendars switched off there');
      expect(where(restored.told), 'the restore raised the item, in Cedar').toEqual([['found', cedarsId()]]);
      const one = [{ title: ONE, about: the(s.here[0]).id, subAccountId: cedarsId() }];
      expect(shown(await clashItems('Cedar')), 'Cedar holds one item for its booking').toEqual(one);
      const since = await mark();
      const refused = await rest(h, OWNER, 'Cedar').call('calendars.bookings.cancel', { id: the(s.here[0]).id });
      expect({ code: code(refused), told: await toldSince(since), item: shown(await clashItems('Cedar')) }, 'with Calendars off the booking cannot be cancelled there, and the item stands').toEqual({ code: 'forbidden', told: [], item: one });
      ok(await switched(true), 'switching Calendars on again in Cedar');
      const after = await mark();
      ok(await rest(h, OWNER, 'Cedar').call('calendars.bookings.cancel', { id: the(s.here[0]).id }), "cancelling Cedar's booking once Calendars is on");
      expect({ told: where(await toldSince(after)), item: await clashItems('Cedar') }, 'the item goes with the booking').toEqual({ told: [['cleared', cedarsId()]], item: [] });
    } finally {
      await account().call('clients.restore', { id: cedarsId() });
      await switched(true);
    }
  }, 5 * 60_000);
});

describe('what the item says', () => {
  it("the item names the booking's Calendar, its time, the User and when they are held elsewhere, and nothing of the other Sub-account; nor do its event and the Activity log", async () => {
    const day = on(73);
    const cedar = await ownersCalendar('Cedar');
    const acme = await ownersCalendar('Acme');
    const mine = await bookHere(cedar.id, at(day, '10:00'));
    await trash();
    const person = { firstName: 'Quillon', lastName: 'Varkesh', email: `quillon-${newId().slice(-8)}@example.com` };
    const theirContact = await contact(h, person);
    const theirs = await book(rest(h, OWNER, 'Acme'), { calendarId: acme.id, contactId: theirContact, start: at(day, '10:15') }, 'booking the Owner in Acme a quarter past ten');
    elsewhere.push(theirs.id);
    const before = (await h.pools.admin.query<{ t: Date }>('SELECT clock_timestamp() AS t')).rows[0]?.t ?? new Date();
    const restored = await restoreCedar();
    expect(restored.entryId, 'the restore names its Activity log entry').not.toBe('');

    const items = await clashItems('Cedar');
    const item = the(items[0], "Cedar's item");
    expect(items.length, 'one item').toBe(1);
    expect({ kind: item.kind, title: item.title, subAccountId: item.subAccountId, about: item.about, fix: item.fix, lines: linesOf(item) }).toEqual({
      kind: 'booking-clash',
      title: ONE,
      subAccountId: cedarsId(),
      about: { kind: 'booking', id: mine.id },
      fix: { label: 'Open Calendars', tool: null, input: null, url: `/s/${cedarsId()}/calendars` },
      lines: [line(cedar.name, mine.start, theirs.start, theirs.end)],
    });
    expect([theirs.start, theirs.end], "Acme's booking runs from a quarter past ten to a quarter to eleven").toEqual([at(day, '10:15'), at(day, '10:45')]);

    const harbor = h.world.account('Harbor').id;
    const events = await h.pools.admin.query<{ event_type: string | null; sub_account_id: string | null; record_id: string | null; data: unknown }>(
      `SELECT event_type, sub_account_id, record_id, data FROM outbox_events
        WHERE account_id = $1 AND created_at >= $2 AND (activity_id = $3 OR sub_account_id = $4 OR event_type LIKE 'calendars.bookings.clashes%') ORDER BY seq`,
      [harbor, before, restored.entryId, cedarsId()],
    );
    const entries = await h.pools.admin.query<{ id: string; action: string }>(
      `SELECT e.id, e.sub_account_id, e.action, e.reason,
              (SELECT jsonb_agg(to_jsonb(l)) FROM activity_log_lines l WHERE l.account_id = e.account_id AND l.entry_id = e.id) AS lines
         FROM activity_log e WHERE e.account_id = $1 AND e.at >= $2 AND (e.id = $3 OR e.sub_account_id = $4)`,
      [harbor, before, restored.entryId, cedarsId()],
    );
    const found = events.rows.filter((e) => e.event_type === FOUND);
    expect(found.map((e) => [e.sub_account_id, e.record_id, (e.data as { bookingIds?: unknown }).bookingIds]), "the item's event is Cedar's, about Cedar's booking").toEqual([[cedarsId(), mine.id, [mine.id]]]);
    expect(entries.rows.map((e) => e.id), 'the restore is in the Activity log').toContain(restored.entryId);
    const written = JSON.stringify({ items, events: events.rows, entries: entries.rows });
    const ofAcme = {
      "Acme's id": h.world.subAccount('Acme').id,
      "Acme's name": 'Acme',
      "its Calendar's id": acme.id,
      "its Calendar's name": acme.name,
      "its booking's id": theirs.id,
      "its Contact's id": theirContact,
      "its Contact's first name": person.firstName,
      "its Contact's last name": person.lastName,
      "its Contact's email": person.email,
    };
    expect(Object.entries(ofAcme).filter(([, value]) => written.includes(value)).map(([what]) => what), 'what the item, its event and the Activity log say of the other Sub-account').toEqual([]);
  }, 5 * 60_000);

  it("a series is named by its first occurrence that clashes, another Sub-account's series holds a booking by its own occurrence, and cancelling the occurrence takes the series off the item", async () => {
    const day = on(150);
    const week2 = on(157);
    const week3 = on(164);
    const cedar = await ownersCalendar('Cedar');
    const acme = await ownersCalendar('Acme');
    const d = rest(h, OWNER, 'Cedar');
    const series = await bookHere(cedar.id, at(day, '10:00'), { recurrence: { rule: 'FREQ=WEEKLY;COUNT=4', timeZone: 'UTC', startsOn: day } }, "Cedar's weekly series at ten");
    const single = await bookHere(cedar.id, at(week2, '14:00'), {}, "Cedar's booking at two in the second week");
    await trash();
    await bookElsewhere(acme.id, at(week3, '10:00'), {}, "booking in Acme on the third occurrence of Cedar's series");
    await bookElsewhere(acme.id, at(day, '14:00'), { recurrence: { rule: 'FREQ=WEEKLY;COUNT=3', timeZone: 'UTC', startsOn: day } }, "Acme's weekly series at two");
    const restored = await restoreCedar();
    expect(restored.told.map((e) => [e.type, e.data['bookingIds']]), 'both are found, the sooner clash first').toEqual([['found', [single.id, series.id]]]);
    const both = the((await clashItems('Cedar'))[0], "Cedar's item");
    expect({ title: both.title, about: both.about?.id, lines: linesOf(both) }).toEqual({
      title: many(2),
      about: single.id,
      lines: [line(cedar.name, at(week2, '14:00'), at(week2, '14:00'), at(week2, '14:30')), line(cedar.name, at(week3, '10:00'), at(week3, '10:00'), at(week3, '10:30'))],
    });

    let since = await mark();
    ok(await d.call('calendars.bookings.cancel', { id: series.id, occurrenceDate: week3 }), "cancelling the series' third occurrence");
    expect(where(await toldSince(since)), 'the cancelled occurrence read the item again').toEqual([['found', cedarsId()]]);
    const one = the((await clashItems('Cedar'))[0], "Cedar's item");
    expect({ title: one.title, about: one.about?.id, lines: linesOf(one) }, 'the series is off the item').toEqual({ title: ONE, about: single.id, lines: [line(cedar.name, at(week2, '14:00'), at(week2, '14:00'), at(week2, '14:30'))] });

    since = await mark();
    ok(await d.call('calendars.bookings.reschedule', { id: single.id, start: at(week2, '16:00') }), "moving Cedar's booking to a free time");
    expect({ told: where(await toldSince(since)), items: await clashItems('Cedar') }, 'with nothing clashing, the item goes').toEqual({ told: [['cleared', cedarsId()]], items: [] });
  }, 6 * 60_000);

  const together = async (subAccount: string, who: readonly string[]): Promise<Cal> => {
    const name = unique(subAccount === 'Cedar' ? 'Workshop' : 'Bazaar');
    const made = await calendar(h, { name, timeZone: 'UTC', hours: allDay('UTC'), assignment: { mode: 'collective', userIds: who.map((w) => userId(h, w)), bookerPicks: false } }, rest(h, OWNER, subAccount));
    return { id: made.id, name };
  };

  it('a booking of three Users names the two held elsewhere, and not the third', async () => {
    const day = on(74);
    const start = at(day, '10:00');
    const cedar = await together('Cedar', [OWNER, ADMIN_OF_HARBOR, 'Lee']);
    const acme = await together('Acme', [ADMIN_OF_HARBOR, OWNER]);
    const mine = await bookHere(cedar.id, start, {}, 'booking three Users together in Cedar');
    expect([...mine.userIds].sort(), 'all three are booked').toEqual([OWNER, ADMIN_OF_HARBOR, 'Lee'].map((w) => userId(h, w)).sort());
    await trash();
    const theirs = await bookElsewhere(acme.id, start, {}, 'booking two of them together in Acme');
    expect([...theirs.userIds].sort(), 'two of them are booked in Acme').toEqual([OWNER, ADMIN_OF_HARBOR].map((w) => userId(h, w)).sort());
    await restoreCedar();
    const held = mine.userIds.filter((id) => id !== userId(h, 'Lee')).map((id) => (id === userId(h, OWNER) ? OWNER : ADMIN_OF_HARBOR));
    expect(linesOf((await clashItems('Cedar'))[0])).toEqual([line(cedar.name, start, start, later(start, 30), `${held.join(' and ')} are also held`)]);
  }, 5 * 60_000);

  it('regression: a booking whose two Users are each held by a different booking elsewhere names both, each with the time they are held', async () => {
    const day = on(75);
    const start = at(day, '10:00');
    const cedar = await together('Cedar', [OWNER, ADMIN_OF_HARBOR]);
    const owners = await ownersCalendar('Acme');
    const admins = await calendar(h, { name: unique('Souk'), timeZone: 'UTC', hours: allDay('UTC'), assignment: { mode: 'one', userIds: [userId(h, ADMIN_OF_HARBOR)], bookerPicks: false } }, rest(h, OWNER, 'Acme'));
    await bookHere(cedar.id, start, {}, 'booking the Owner and the Admin together in Cedar');
    await trash();
    await bookElsewhere(owners.id, start, {}, 'booking the Owner in Acme at ten');
    await bookElsewhere(admins.id, later(start, 15), {}, 'booking the Admin in Acme at a quarter past ten');
    const restored = await restoreCedar();
    expect(where(restored.told), 'the restore raised the item, in Cedar').toEqual([['found', cedarsId()]]);
    const said = linesOf((await clashItems('Cedar'))[0]).join('\n');
    expect({ owner: said.includes(OWNER), admin: said.includes(ADMIN_OF_HARBOR), ownersTime: /10:00/.test(said) && /10:30/.test(said), adminsTime: /10:15/.test(said) && /10:45/.test(said) }, said).toEqual({ owner: true, admin: true, ownersTime: true, adminsTime: true });
  }, 5 * 60_000);

  it('twenty-one clashes are one item that names the first twenty and says one more; the twenty-first cancelled, it names twenty and no more', async () => {
    const day = on(130);
    const midnight = at(day, '00:00');
    const cedar = await ownersCalendar('Cedar');
    const acme = await ownersCalendar('Acme');
    const here: BookingOut[] = [];
    for (const [i, contactId] of (await contacts(h, 21, 'Cedar')).entries()) here.push(await book(rest(h, OWNER, 'Cedar'), { calendarId: cedar.id, contactId, start: later(midnight, i * 30) }, `booking ${i + 1} in Cedar`));
    await trash();
    await bookElsewhere(acme.id, midnight, { durationMinutes: 720 }, 'booking the Owner in Acme from midnight to noon');
    const restored = await restoreCedar();
    expect(restored.told.map((e) => [e.type, e.data['bookingIds']]), 'the event names all twenty-one, soonest first').toEqual([['found', here.map((b) => b.id)]]);
    const items = await clashItems('Cedar');
    const item = the(items[0], "Cedar's item");
    const named = (b: BookingOut) => line(cedar.name, b.start, midnight, at(day, '12:00'));
    expect({ items: items.length, title: item.title, about: item.about?.id, lines: linesOf(item) }).toEqual({ items: 1, title: many(21), about: the(here[0]).id, lines: [...here.slice(0, 20).map(named), 'And 1 more.'] });

    const since = await mark();
    ok(await rest(h, OWNER, 'Cedar').call('calendars.bookings.cancel', { id: the(here[20]).id }), 'cancelling the twenty-first, which the item does not name');
    expect(where(await toldSince(since)), 'its cancel read the item again').toEqual([['found', cedarsId()]]);
    const after = the((await clashItems('Cedar'))[0], "Cedar's item");
    expect({ title: after.title, lines: linesOf(after) }).toEqual({ title: many(20), lines: here.slice(0, 20).map(named) });
    expect(ok(await rest(h, OWNER, 'Cedar').call(CHECK, {}), 'the check, called in Cedar'), 'the check answers the twenty').toEqual({ clashing: 20, bookingIds: here.slice(0, 20).map((b) => b.id) });
  }, 8 * 60_000);
});

describe('what does not clash, and what else does', () => {
  it("a visitor's hold in Cedar that ran out while Cedar was in the trash clashes with nothing", async () => {
    const day = on(76);
    const start = at(day, '10:00');
    const acme = await ownersCalendar('Acme');
    await ownersCalendar('Cedar');
    const pay = await connect(h, { subAccount: 'Cedar' });
    const payment = { price: { amountMicros: 20_000_000, currency: 'USD' }, deposit: null, paymentAccountId: pay.id, holdSeconds: 2, refundFullHoursBefore: null, chargeRestHoursBefore: null };
    const paid = await calendar(h, { name: unique('Paid fittings'), timeZone: 'UTC', hours: allDay('UTC'), assignment: { mode: 'one', userIds: [userId(h, OWNER)], bookerPicks: false }, payment }, rest(h, OWNER, 'Cedar'));
    const held = ok<BookingOut>(await asVisitor(h, paid.id, { start }, 'Cedar'), 'a visitor holding ten in Cedar');
    expect([held.status, held.userIds], "the visitor's booking holds the Owner's time").toEqual(['held', [userId(h, OWNER)]]);
    await trash();
    await sleep(3_000);
    await bookElsewhere(acme.id, start);
    const restored = await restoreCedar();
    expect({ told: where(restored.told), items: await clashItems('Cedar') }, 'the hold ran out, so nothing clashes').toEqual({ told: [['cleared', cedarsId()]], items: [] });
  }, 5 * 60_000);

  it("the Owner's outside calendar, connected in Acme, gaining an event over Cedar's booking while Cedar is in the trash is a clash, and the item says its time and nothing else of it", async () => {
    const day = on(77);
    const s = await clashing(day, ['10:00'], { meanwhile: [] });
    const acmes = rest(h, OWNER, 'Acme');
    const asked = ok<{ url: string; state: string }>(await acmes.call('calendars.connections.approval', { provider: 'fake-calendar', kind: 'calendar' }), "opening the fake calendar's approval screen");
    const connection = ok<{ id: string }>(await acmes.call('calendars.connections.connect', { provider: 'fake-calendar', kind: 'calendar', code: new URL(asked.url).searchParams.get('code') ?? '', state: asked.state }), "connecting the Owner's outside calendar in Acme");
    try {
      const busy = { title: 'Dentist with Dr Quillon', start: at(day, '10:15'), end: at(day, '11:00'), busy: true };
      await h.fakes.calendar.addEvent(userId(h, OWNER), busy);
      for (let waited = 0; ; waited += 100) {
        const { rowCount } = await h.pools.admin.query(
          `SELECT 1 FROM calendar_objects o, jsonb_array_elements(coalesce(o.data->'busy', '[]'::jsonb)) AS e WHERE o.id = $1 AND (e->>'start')::timestamptz = $2::timestamptz`,
          [connection.id, busy.start],
        );
        if ((rowCount ?? 0) > 0) break;
        if (waited >= 20_000) throw new Error("Acme's sync never read the outside event");
        await sleep(100);
      }
      const restored = await restoreCedar();
      expect(where(restored.told), 'the restore raised the item, in Cedar').toEqual([['found', cedarsId()]]);
      const items = await clashItems('Cedar');
      expect({ shown: shown(items), lines: linesOf(items[0]) }).toEqual({ shown: [{ title: ONE, about: the(s.here[0]).id, subAccountId: cedarsId() }], lines: [line(s.cedar.name, at(day, '10:00'), busy.start, busy.end)] });
      expect(JSON.stringify({ items, told: restored.told }).includes('Dentist'), "the outside event's title is in the item or its event").toBe(false);
    } finally {
      await acmes.call('calendars.connections.disconnect', { id: connection.id });
    }
  }, 5 * 60_000);

  it('a clash more than a year ahead stays silent on restore: both bookings stand, and Cedar gets no item', async () => {
    const day = on(400);
    const start = at(day, '10:00');
    const s = await clashing(day, ['10:00']);
    const restored = await restoreCedar();
    const holding = await liveRowsHolding(h, { userIds: [userId(h, OWNER)] }, start, later(start, 30));
    expect(holding.map((b) => b.id).sort(), 'the Owner is booked twice at that time').toEqual([the(s.here[0]).id, the(s.there[0]).id].sort());
    expect({ told: where(restored.told), items: await clashItems('Cedar') }, 'no item names it').toEqual({ told: [['cleared', cedarsId()]], items: [] });
  }, 5 * 60_000);
});

describe('undo, and deleting and restoring again', () => {
  it('the restore undone puts Cedar back in the trash with no item on the Account\'s list; restored again, and deleted and restored once more, Cedar holds one item, not two', async () => {
    const s = await clashing(on(78), ['10:00']);
    const one = [{ title: ONE, about: the(s.here[0]).id, subAccountId: cedarsId() }];
    const first = await restoreCedar();
    expect({ told: where(first.told), items: shown(await clashItems(null)), kept: await keptForCedar() }, 'restored: one item').toEqual({ told: [['found', cedarsId()]], items: one, kept: 1 });

    ok(await account().call('activity-log.undo', { entryId: first.entryId }), 'undoing the restore');
    expect({ inTheTrash: (await trashedAt()) !== null, items: await clashItems(null) }, "the restore undone: Cedar is in the trash again, and the Account's list shows nothing of it").toEqual({ inTheTrash: true, items: [] });

    const second = await restoreCedar(account(), 'restoring Cedar a second time');
    expect({ told: where(second.told), items: shown(await clashItems(null)), kept: await keptForCedar() }, 'restored again: one item').toEqual({ told: [['found', cedarsId()]], items: one, kept: 1 });

    await trash();
    expect(await clashItems(null), "deleted again: the Account's list shows nothing of it").toEqual([]);
    const third = await restoreCedar(account(), 'restoring Cedar a third time');
    expect({ told: where(third.told), items: shown(await clashItems(null)), kept: await keptForCedar() }, 'deleted and restored once more: still one item').toEqual({ told: [['found', cedarsId()]], items: one, kept: 1 });
  }, 6 * 60_000);

  it('regression: undoing the delete of Cedar, with its time booked in Acme meanwhile, leaves the item a restore leaves', async () => {
    const day = on(79);
    const cedar = await ownersCalendar('Cedar');
    const acme = await ownersCalendar('Acme');
    const mine = await bookHere(cedar.id, at(day, '10:00'));
    const deleted = await trash();
    await bookElsewhere(acme.id, at(day, '10:00'));
    ok(await account().call('activity-log.undo', { entryId: deleted }), 'undoing the delete');
    expect(await trashedAt(), 'the delete undone: Cedar is back').toBeNull();
    const one = [{ title: ONE, about: mine.id, subAccountId: cedarsId() }];
    expect(await cedarSays(one, 8_000), 'Cedar holds the item for its clash').toEqual(one);
  }, 5 * 60_000);
});

describe('the check called directly', () => {
  it('is refused to a User who may only look at Calendars, to a visitor and at Account scope, and none of them changes the item', async () => {
    const s = await clashing(on(80), ['10:00']);
    await restoreCedar();
    await resume();
    const one = [{ title: ONE, about: the(s.here[0]).id, subAccountId: cedarsId() }];
    expect(shown(await clashItems('Cedar')), 'Cedar holds the item').toEqual(one);
    const since = await mark();
    const viewer = await withRole('Lee', 'user', { contacts: [...STAFF_ACTIONS], calendars: ['view'] }, async () => code(await rest(h, 'Lee', 'Cedar').call(CHECK, {})));
    const visitor = code(await h.anonymous(BRAND, 'Cedar').driver('rest').call(CHECK, {}));
    const atAccountScope = code(await account().call(CHECK, {}));
    expect({ viewer, visitor, atAccountScope }).toEqual({ viewer: 'forbidden', visitor: 'unauthenticated', atAccountScope: 'invalid_input' });
    expect({ told: await toldSince(since), items: shown(await clashItems('Cedar')) }, 'nothing was raised, and the item stands').toEqual({ told: [], items: one });
  }, 5 * 60_000);

  it("called in Birch and in another Account it finds nothing and leaves Cedar's item; called in Acme it names Acme's own booking and nothing of Cedar", async () => {
    const s = await clashing(on(81), ['10:00']);
    await restoreCedar();
    await resume();
    const one = [{ title: ONE, about: the(s.here[0]).id, subAccountId: cedarsId() }];
    expect(shown(await clashItems('Cedar')), 'Cedar holds the item').toEqual(one);

    let since = await mark();
    const none = { clashing: 0, bookingIds: [] };
    const birch = ok(await rest(h, 'Birch Admin', 'Birch').call(CHECK, {}), 'the check, called in Birch');
    const juniper = ok(await rest(h, 'Owner of Juniper', 'Juniper').call(CHECK, {}), 'the check, called in Juniper');
    expect({ birch, juniper, told: where(await toldSince(since)) }, 'neither finds anything').toEqual({ birch: none, juniper: none, told: [['cleared', h.world.subAccount('Birch').id], ['cleared', h.world.subAccount('Juniper').id]] });
    expect(
      { cedar: shown(await clashItems('Cedar')), birch: await sees('Birch Admin', 'Birch'), juniper: await sees('Owner of Juniper', 'Juniper') },
      "Cedar's item stands, and neither holds one",
    ).toEqual({ cedar: one, birch: 0, juniper: 0 });

    since = await mark();
    const theirs = the(s.there[0]);
    expect(ok(await rest(h, OWNER, 'Acme').call(CHECK, {}), 'the check, called in Acme')).toEqual({ clashing: 1, bookingIds: [theirs.id] });
    expect(where(await toldSince(since)), 'it raised an item in Acme').toEqual([['found', h.world.subAccount('Acme').id]]);
    const acmes = await clashItems('Acme');
    expect({ shown: shown(acmes), lines: linesOf(acmes[0]) }).toEqual({ shown: [{ title: ONE, about: theirs.id, subAccountId: h.world.subAccount('Acme').id }], lines: [line(s.acme.name, theirs.start, theirs.start, theirs.end)] });
    const written = JSON.stringify(acmes);
    const ofCedar = { "Cedar's id": cedarsId(), "Cedar's name": 'Cedar', "its Calendar's id": s.cedar.id, "its Calendar's name": s.cedar.name, "its booking's id": the(s.here[0]).id, "its Contact's id": the(s.here[0]).contactId };
    expect(Object.entries(ofCedar).filter(([, value]) => written.includes(value)).map(([what]) => what), "what Acme's item says of Cedar").toEqual([]);
    expect(shown(await clashItems('Cedar')), "Cedar's item is as it was").toEqual(one);
  }, 5 * 60_000);

  it("with nothing clashing it answers none and Cedar holds no item; with Acme's booking cancelled it takes Cedar's old item away", async () => {
    let since = await mark();
    const none = { clashing: 0, bookingIds: [] };
    expect(ok(await rest(h, OWNER, 'Cedar').call(CHECK, {}), 'the check, with nothing clashing')).toEqual(none);
    expect({ told: where(await toldSince(since)), items: await clashItems('Cedar') }, 'no item').toEqual({ told: [['cleared', cedarsId()]], items: [] });

    const s = await clashing(on(82), ['10:00']);
    await restoreCedar();
    expect(shown(await clashItems('Cedar')), 'Cedar holds the item').toEqual([{ title: ONE, about: the(s.here[0]).id, subAccountId: cedarsId() }]);
    ok(await rest(h, OWNER, 'Acme').call('calendars.bookings.cancel', { id: the(s.there[0]).id }), "cancelling Acme's booking");
    since = await mark();
    expect(ok(await rest(h, OWNER, 'Cedar').call(CHECK, {}), "the check, once Acme's booking is cancelled")).toEqual(none);
    const told = where(await toldSince(since));
    expect({ cleared: told.length >= 1 && told.length <= 2, other: told.filter(([what, place]) => what !== 'cleared' || place !== cedarsId()), items: await clashItems('Cedar') }, `the old item is gone (told ${JSON.stringify(told)})`).toEqual({ cleared: true, other: [], items: [] });
  }, 5 * 60_000);

  it("regression: the other booking cancelled in its own Sub-account, as the item says one may, takes Cedar's item away", async () => {
    const s = await clashing(on(83), ['10:00']);
    await restoreCedar();
    expect(shown(await clashItems('Cedar')), 'Cedar holds the item').toEqual([{ title: ONE, about: the(s.here[0]).id, subAccountId: cedarsId() }]);
    ok(await rest(h, OWNER, 'Acme').call('calendars.bookings.cancel', { id: the(s.there[0]).id }), "cancelling Acme's booking");
    expect(await cedarSays([], 8_000), 'with nothing clashing, the item goes').toEqual([]);
  }, 5 * 60_000);
});

describe('who sees the item', () => {
  it("Cedar's staff who may change Calendars see it there, the Owner across the Account; nobody without that right, nobody of another Sub-account or Account, and nobody while Cedar is in the trash", async () => {
    await clashing(on(84), ['10:00']);
    await restoreCedar();
    await resume();
    expect({
      'the Owner in Cedar': await sees(OWNER, 'Cedar'),
      'the Owner at Account scope': await sees(OWNER, null),
      'the Owner across the Account': await sees(OWNER, null, true),
      "Cedar's Admin in Cedar": await sees('Cedar Admin', 'Cedar'),
      'Lee, a User of Birch and Cedar, in Cedar': await sees('Lee', 'Cedar'),
      'Lee in Birch': await sees('Lee', 'Birch'),
      'the Owner in Acme': await sees(OWNER, 'Acme'),
      "Acme's Admin in Acme": await sees('Acme Admin', 'Acme'),
      "Birch's Admin in Birch": await sees('Birch Admin', 'Birch'),
      "Juniper's Owner in Juniper": await sees('Owner of Juniper', 'Juniper'),
      "Juniper's Owner across Juniper": await sees('Owner of Juniper', null, true),
    }).toEqual({
      'the Owner in Cedar': 1,
      'the Owner at Account scope': 0,
      'the Owner across the Account': 1,
      "Cedar's Admin in Cedar": 1,
      'Lee, a User of Birch and Cedar, in Cedar': 1,
      'Lee in Birch': 0,
      'the Owner in Acme': 0,
      "Acme's Admin in Acme": 0,
      "Birch's Admin in Birch": 0,
      "Juniper's Owner in Juniper": 0,
      "Juniper's Owner across Juniper": 0,
    });
    const samAcross = await sees('Sam', null, true);
    expect(samAcross === 0 || samAcross === 'forbidden', `Sam, a User of Acme alone, across the Account: ${samAcross}`).toBe(true);
    expect(await withRole('Lee', 'user', { contacts: [...STAFF_ACTIONS], notes: [...STAFF_ACTIONS] }, () => sees('Lee', 'Cedar')), 'Lee with no right to Calendars, in Cedar').toBe(0);
    expect(await withRole('Lee', 'user', { contacts: [...STAFF_ACTIONS], calendars: ['view', 'create'] }, () => sees('Lee', 'Cedar')), 'Lee, who may look at Calendars and book but not change a booking, in Cedar').toBe(0);
    await trash();
    expect(await sees(OWNER, null, true), 'the Owner across the Account, with Cedar in the trash').toBe(0);
  }, 5 * 60_000);
});

describe('a booking leaving the item', () => {
  it('a cancelled booking leaves its line, a move onto another time held elsewhere is refused and changes nothing, and the last booking moved to a free time takes the item away', async () => {
    const day = on(85);
    const s = await clashing(day, ['10:00', '12:00'], { meanwhile: ['10:00', '12:00', '14:00'] });
    const [ten, noon] = [the(s.here[0]), the(s.here[1])];
    const d = rest(h, OWNER, 'Cedar');
    await restoreCedar();
    const lineOf = (b: BookingOut) => line(s.cedar.name, b.start, b.start, b.end);
    const both = the((await clashItems('Cedar'))[0], "Cedar's item");
    expect({ title: both.title, about: both.about?.id, lines: linesOf(both) }).toEqual({ title: many(2), about: ten.id, lines: [lineOf(ten), lineOf(noon)] });

    let since = await mark();
    ok(await d.call('calendars.bookings.cancel', { id: ten.id }), "cancelling Cedar's ten o'clock booking");
    expect(where(await toldSince(since)), 'the cancel read the item again').toEqual([['found', cedarsId()]]);
    const one = the((await clashItems('Cedar'))[0], "Cedar's item");
    expect({ title: one.title, about: one.about?.id, lines: linesOf(one) }, 'its line is gone, and the item opens the other').toEqual({ title: ONE, about: noon.id, lines: [lineOf(noon)] });

    since = await mark();
    const refused = await d.call('calendars.bookings.reschedule', { id: noon.id, start: at(day, '14:00') });
    const still = the((await clashItems('Cedar'))[0], "Cedar's item");
    expect({ code: code(refused), told: await toldSince(since), lines: linesOf(still) }, 'a move onto a time the Owner is held in Acme is refused, and the item is as it was').toEqual({ code: 'invalid_input', told: [], lines: [lineOf(noon)] });

    since = await mark();
    ok(await d.call('calendars.bookings.reschedule', { id: noon.id, start: at(day, '16:00') }), "moving Cedar's noon booking to a free time");
    expect({ told: where(await toldSince(since)), items: await clashItems(null) }, 'with the last, the item goes').toEqual({ told: [['cleared', cedarsId()]], items: [] });
  }, 6 * 60_000);
});
