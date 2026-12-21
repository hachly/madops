// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { expect, it } from 'vitest';
import { boot } from '../src/index.ts';
import { allDay, book, daily, instant, roomCalendar, slotsOn, visitor } from './attack-calendars.ts';

it('counts appointments at both ends of a long local day when a visitor adds a second service', async () => {
  const h = await boot();
  try {
    const zone = 'America/New_York';
    const first = new Date(Date.UTC(new Date().getUTCFullYear() + 1, 10, 1));
    first.setUTCDate(1 + (7 - first.getUTCDay()) % 7);
    const day = first.toISOString().slice(0, 10);
    const at = (time: string) => instant(day, time, zone);
    const base = { durationMinutes: 5, slotIntervalMinutes: 5 };
    const guest = visitor(h);
    for (const [opens, closes, taken] of [['23:50', '23:55', '00:00'], ['00:00', '00:05', '23:55']] as const) {
      const lead = await roomCalendar(h, { ...base, hours: daily(zone, opens, closes) }, zone);
      const next = await roomCalendar(h, { ...base, hours: allDay(zone), maxPerDay: 1 }, zone);
      const slots = () => slotsOn(guest, lead.cal.id, day, day, { timeZone: zone, serviceIds: [next.cal.id] });
      expect((await slots()).map((s) => s.start)).toEqual([at(opens)]);
      await book(guest, {
        calendarId: next.cal.id,
        start: at(taken),
        person: { firstName: 'Lin', lastName: 'Day', email: 'lin@example.com' },
      });
      expect(await slots()).toEqual([]);
      const attempt = await guest.call('calendars.bookings.create', {
        calendarId: lead.cal.id,
        start: at(opens),
        services: [{ calendarId: lead.cal.id, addOnIds: [] }, { calendarId: next.cal.id, addOnIds: [] }],
        person: { firstName: 'Ada', lastName: 'Day', email: 'ada@example.com' },
      });
      expect(attempt.ok ? 'booked' : attempt.error.code).toBe('invalid_input');
    }
  } finally {
    await h.close();
  }
}, 120_000);
