// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { afterAll, beforeAll, expect, it } from 'vitest';
import { boot, type Harness } from '../src/index.ts';
import { ADMIN, allDay, book, calendar, contact, freshDay, instant, ok, rest, userId, type CalendarOut } from './attack-calendars.ts';

const KIM = 'Kim';
let h: Harness;
let cal: CalendarOut;
let outlookConnection = '';

beforeAll(async () => {
  h = await boot();
  ok(await rest(h, ADMIN).call('calendars.schedules.set', { userId: userId(h, KIM), hours: allDay('UTC') }), "setting Kim's hours");
  for (const [provider, kind, api] of [['outlook', 'calendar', h.fakes.calendarApis.outlook], ['zoom', 'video', h.fakes.calendarApis.zoom]] as const) {
    const asked = ok<{ url: string; state: string }>(await rest(h, KIM).call('calendars.connections.approval', { provider, kind }), `opening ${provider}'s approval screen`);
    const { code, state } = await api.approve(asked.url, userId(h, KIM));
    const made = ok<{ id: string }>(await rest(h, KIM).call('calendars.connections.connect', { provider, kind, code, state }), `Kim connecting ${provider}`);
    if (provider === 'outlook') outlookConnection = made.id;
  }
  cal = await calendar(h, { name: 'Harbor Physio consults', timeZone: 'UTC', durationMinutes: 30, hours: allDay('UTC'), assignment: { mode: 'one', userIds: [userId(h, KIM)], bookerPicks: false }, locations: [{ kind: 'video' }] });
}, 10 * 60_000);
afterAll(async () => {
  await h?.close();
});

async function until<T>(check: () => Promise<T | null> | T | null, what: string, ms = 60_000): Promise<T> {
  const end = Date.now() + ms;
  for (;;) {
    const value = await check();
    if (value !== null) return value;
    if (Date.now() > end) throw new Error(`timed out waiting for ${what}`);
    await new Promise((resolve) => setTimeout(resolve, 150));
  }
}

const row = async (id: string) =>
  (await h.pools.admin.query<{ synced: boolean; claimed: boolean; attempts: number; link: string | null }>(`SELECT synced_at IS NOT NULL AS synced, sync_claimed_until IS NOT NULL AS claimed, sync_attempts AS attempts, location->>'videoUrl' AS link FROM bookings WHERE id = $1`, [id])).rows[0];

async function synced(id: string, what: string): Promise<void> {
  await until(async () => {
    const r = await row(id);
    return r?.synced && !r.claimed ? true : null;
  }, `${what}: the sync`);
}

function copyOf(id: string) {
  const e = h.fakes.calendarApis.outlook.events.find((x) => x.ourId === id);
  if (!e) throw new Error(`Graph holds no copy of ${id}`);
  return { id: e.id, subject: e.title, start: new Date(e.start).toISOString(), locations: (e.locations ?? []).map((l) => l.displayName) };
}

async function connectionStatus(): Promise<string> {
  const list = ok<{ connections: { id: string; status: string }[] }>(await rest(h, KIM).call('calendars.connections.list', {}), "listing Kim's connections");
  return list.connections.find((c) => c.id === outlookConnection)?.status ?? 'missing';
}

it('keeps a copy turning private waiting, unchanged, while Graph will not read it, and takes the link off once it does', async () => {
  const day = freshDay(2);
  const made = await book(rest(h, ADMIN), { calendarId: cal.id, contactId: await contact(h), start: instant(day, '10:00', 'UTC') }, 'booking Kim');
  const link = await until(async () => (await row(made.id))?.link ?? null, "the booking's Zoom link");
  await synced(made.id, 'the new booking');
  const first = copyOf(made.id);
  expect({ subject: first.subject, locations: first.locations }, 'the copy carries the link').toEqual({ subject: 'Harbor Physio consults', locations: [link] });

  let refusals = 0;
  h.fakes.calendarApis.graphFault((request) => {
    if (request.method !== 'GET' || !new URL(request.url).pathname.endsWith(`/me/events/${encodeURIComponent(first.id)}`)) return null;
    refusals++;
    return { status: 403, body: { error: { code: 'ErrorAccessDenied', message: 'Access is denied. Check credentials and try again.' } } };
  });
  ok(await rest(h, ADMIN).call('calendars.update', { id: cal.id, outsideTitle: 'busy' }), 'making copies private');
  await until(() => (refusals > 0 ? true : null), "the sync's read of the copy");
  await until(async () => ((await row(made.id))?.attempts ?? 0) >= 1 ? true : null, 'the try');
  await new Promise((resolve) => setTimeout(resolve, 2_000));
  const waiting = await row(made.id);
  expect({ synced: waiting?.synced, copy: copyOf(made.id), connection: await connectionStatus() }, 'while Graph refuses the read').toEqual({ synced: false, copy: first, connection: 'connected' });

  h.fakes.calendarApis.graphFault(null);
  await h.pools.migrator.query('UPDATE bookings SET sync_claimed_until = NULL WHERE id = $1', [made.id]);
  await synced(made.id, 'the private copy');
  expect({ copy: copyOf(made.id), connection: await connectionStatus() }, 'once Graph reads it').toEqual({ copy: { id: first.id, subject: 'Busy', start: first.start, locations: [] }, connection: 'connected' });
}, 4 * 60_000);
