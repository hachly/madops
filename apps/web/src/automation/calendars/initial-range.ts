// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { ToolOutput } from '../../api/tools.generated.ts';
import { PHONE_QUERY } from '../../shared/phone-query.ts';
import { daysOf, wallClock } from './calendar-layout.ts';

export const PAGE = 200;

export function today(timeZone: string, at: Date = new Date()): string {
  return new Intl.DateTimeFormat('en-CA', { timeZone, year: 'numeric', month: '2-digit', day: '2-digit' }).format(at);
}

export const initialGrid = (): 'day' | 'week' => window.matchMedia(PHONE_QUERY).matches ? 'day' : 'week';

export function initialRange(timeZone: string, firstDay: number) {
  const view = initialGrid();
  const anchor = today(timeZone);
  const days = daysOf(view, anchor, firstDay);
  return { view, from: days[0] ?? anchor, to: days.at(-1) ?? anchor, timeZone };
}

export function visibleAppointments(bookings: ToolOutput<'calendars.bookings.list'>['bookings'], range: { from: string; to: string; timeZone: string }) {
  if (bookings.some((b) => Date.parse(b.end) - Date.parse(b.start) >= 86_400_000)) return;
  return bookings.filter((b) => {
    if (b.status === 'cancelled') return false;
    const day = wallClock(b.start, range.timeZone).date;
    return day >= range.from && day <= range.to;
  });
}
