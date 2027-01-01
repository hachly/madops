// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { useMemo } from 'react';
import { useApp } from '../../app-context.tsx';
import { clockOptions } from '../../i18n/format.ts';
import type { MessageKey } from '../../i18n/translator.ts';
import { dateAt, instantOf, type GridView } from './calendar-layout.ts';

export interface CalendarWords {
  weekday: (date: string) => string;
  dayLong: (date: string) => string;
  dayNumber: (date: string) => string;
  rangeTitle: (view: GridView, days: readonly string[], anchor: string) => string;
  hour: (hour: number) => string;
  timeRange: (start: string, end: string) => string;
  time: (at: string) => string;
  shortRange: (start: string, end: string) => string;
  shortTime: (at: string) => string;
  minutesRange: (from: number, to: number) => string;
  zoneName: (date: string) => string;
  status: (status: string, held?: string | null) => string;
}

const BUILT_IN = new Set(['held', 'booked', 'confirmed', 'showed', 'no-show', 'cancelled']);

export function useCalendarWords(): CalendarWords {
  const { t, prefs, format } = useApp();
  return useMemo(() => {
    const { hourCycle, timeZone } = prefs;
    const locale = format.dateLocale;
    const day = (options: Intl.DateTimeFormatOptions) => new Intl.DateTimeFormat(locale, { ...options, timeZone: 'UTC' });
    const weekday = day({ weekday: 'short' });
    const dayLong = day({ weekday: 'long', month: 'long', day: 'numeric' });
    const dayNumber = day({ day: 'numeric' });
    const week = day({ month: 'short', day: 'numeric', year: 'numeric' });
    const oneDay = day({ weekday: 'long', month: 'long', day: 'numeric', year: 'numeric' });
    const hour = new Intl.DateTimeFormat(locale, hourCycle === 'h12' ? { hour: 'numeric', hourCycle, timeZone: 'UTC' } : { hour: '2-digit', minute: '2-digit', hourCycle, timeZone: 'UTC' });
    const clock = new Intl.DateTimeFormat(locale, { ...clockOptions(hourCycle), timeZone });
    const wall = new Intl.DateTimeFormat(locale, { ...clockOptions(hourCycle), timeZone: 'UTC' });
    const minute = (m: number) => new Date(Date.UTC(2026, 0, 15, 0, m));
    const bare = (at: string) =>
      clock
        .formatToParts(new Date(at))
        .filter((p) => p.type !== 'dayPeriod')
        .map((p) => p.value)
        .join('')
        .trim();
    const zone = new Intl.DateTimeFormat(locale, { timeZone, timeZoneName: 'short' });
    return {
      weekday: (date) => weekday.format(dateAt(date)),
      dayLong: (date) => dayLong.format(dateAt(date)),
      dayNumber: (date) => dayNumber.format(dateAt(date)),
      rangeTitle: (view, days, anchor) => {
        if (view === 'day') return oneDay.format(dateAt(anchor));
        if (view === 'month') return format.month(dateAt(anchor));
        const first = days[0] ?? anchor;
        const last = days.at(-1) ?? anchor;
        return week.formatRange(dateAt(first), dateAt(last));
      },
      hour: (h) => hour.format(new Date(Date.UTC(2026, 0, 15, h))),
      timeRange: (start, end) => clock.formatRange(new Date(start), new Date(end)),
      time: (at) => format.time(new Date(at)),
      minutesRange: (from, to) => wall.formatRange(minute(from), minute(to)),
      shortRange: (start, end) => `${bare(start)}–${bare(end)}`,
      shortTime: (at) => bare(at),
      zoneName: (date) => zone.formatToParts(new Date(instantOf(date, 12 * 60, timeZone) ?? dateAt(date))).find((p) => p.type === 'timeZoneName')?.value ?? timeZone,
      status: (status, held) => (status === 'held' && held && Date.parse(held) <= Date.now() ? t('calendars.status.notPaid') : BUILT_IN.has(status) ? t(`calendars.status.${status}` as MessageKey) : status),
    };
  }, [prefs, t, format]);
}

export type Look = 'booked' | 'confirmed' | 'showed' | 'no-show' | 'held' | 'cancelled';

export function lookOf(status: string): Look {
  if (status === 'confirmed' || status === 'showed' || status === 'no-show' || status === 'held' || status === 'cancelled') return status;
  return 'booked';
}

export const LOOK_BLOCK: Record<Look, string> = {
  booked: 'border border-accent-border bg-surface before:bg-text-accent hover:bg-accent-soft',
  confirmed: 'border border-transparent bg-accent-soft before:bg-text-accent hover:border-accent-border',
  showed: 'border border-transparent bg-success-soft before:bg-success hover:border-border-strong',
  'no-show': 'border border-transparent bg-warning-soft before:bg-warning hover:border-border-strong',
  held: 'border border-dashed border-border-strong bg-surface before:bg-border-control hover:bg-hover',
  cancelled: 'border border-border bg-surface-subtle before:bg-border-strong hover:bg-hover',
};

export const LOOK_DOT: Record<Look, string> = {
  booked: 'border border-text-accent bg-surface',
  confirmed: 'bg-text-accent',
  showed: 'bg-success',
  'no-show': 'bg-warning',
  held: 'border border-dashed border-border-control bg-surface',
  cancelled: 'bg-border-strong',
};
