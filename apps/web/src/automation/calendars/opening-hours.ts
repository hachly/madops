// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { useMemo } from 'react';
import { useToolQuery } from '../../api/api-context.tsx';
import type { ToolCallError } from '../../api/tools.ts';
import { fromZonedInput } from '../../i18n/format.ts';
import { addDays, wallClock, weekdayOf } from './calendar-layout.ts';
import { WEEKDAYS, type BusinessHours, type OpenWindow, type Weekday } from './types.ts';

type Week = { weekly: readonly { day: Weekday; windows: readonly OpenWindow[] }[] };

const FIRST_WINDOW: OpenWindow = { opens: '09:00', closes: '17:00' };

export function usualWeek(timeZone: string): BusinessHours {
  return { timeZone, weekly: WEEKDAYS.slice(0, 5).map((day) => ({ day, windows: [FIRST_WINDOW] })), exceptions: [] };
}

export function windowsFor(day: Weekday, ...known: (Week | null | undefined)[]): OpenWindow[] {
  const found = known.map((h) => h?.weekly.find((w) => w.day === day && w.windows.length > 0)).find(Boolean) ?? known.map((h) => h?.weekly.find((w) => w.windows.length > 0)).find(Boolean);
  return [...(found?.windows ?? [FIRST_WINDOW])];
}

export interface OpeningHours {
  hours: BusinessHours | null | undefined;
  error: ToolCallError | null;
  refresh: () => Promise<void>;
  dates: readonly { date: string; windows: readonly OpenWindow[]; name?: string | undefined }[];
  text: string | null;
}

export function useOpeningHours(enabled = true): OpeningHours {
  const read = useToolQuery('settings.business-hours.get', enabled ? {} : null);
  return useMemo(
    () => ({ hours: read.data?.hours, error: read.data ? null : read.error, refresh: read.refresh, dates: read.data?.dates ?? [], text: read.data?.text ?? null }),
    [read.data, read.error, read.refresh],
  );
}

export interface OpenMinutes {
  from: number;
  to: number;
}

const windowsOn = (hours: BusinessHours, day: string, dates: OpeningHours['dates']) => dates.find((x) => x.date === day)?.windows ?? hours.weekly.find((x) => x.day === WEEKDAYS[weekdayOf(day)])?.windows ?? [];

const closing = (w: OpenWindow) => {
  const closes = w.closes === '24:00' || w.closes === '23:59' ? '00:00' : w.closes;
  return { closes, nextDay: closes <= w.opens };
};

export function datesWithin(own: BusinessHours, business: OpeningHours['dates']): OpeningHours['dates'] {
  const laid = business.map(({ date, windows }) => ({
    date,
    windows: windowsOn(own, date, own.exceptions)
      .flatMap((a) =>
        windows.flatMap((b) => {
          const opens = a.opens > b.opens ? a.opens : b.opens;
          const [x, y] = [closing(a), closing(b)];
          const first = (x.nextDay === y.nextDay ? x.closes < y.closes : y.nextDay) ? x : y;
          return first.nextDay || opens < first.closes ? [{ opens, closes: first.closes }] : [];
        }),
      ),
  }));
  return [...laid, ...own.exceptions];
}

export function openMinutes(hours: BusinessHours, date: string, zone: string, dates: OpeningHours['dates'] = hours.exceptions): OpenMinutes[] {
  const minutes = (day: string, time: string) => {
    const at = fromZonedInput(`${day}T${time}`, hours.timeZone);
    if (!at) return null;
    const wall = wallClock(at, zone);
    return wall.date < date ? 0 : wall.date > date ? 24 * 60 : wall.minutes;
  };
  return [-2, -1, 0, 1].flatMap((n) => {
    const day = addDays(date, n);
    return windowsOn(hours, day, dates).flatMap((w) => {
      const { closes, nextDay } = closing(w);
      const from = minutes(day, w.opens);
      const to = minutes(nextDay ? addDays(day, 1) : day, closes);
      return from !== null && to !== null && to > from ? [{ from, to }] : [];
    });
  });
}

export function closedMinutes(open: readonly OpenMinutes[]): OpenMinutes[] {
  const out: OpenMinutes[] = [];
  let at = 0;
  for (const w of [...open].sort((a, b) => a.from - b.from)) {
    if (w.from > at) out.push({ from: at, to: w.from });
    at = Math.max(at, w.to);
  }
  if (at < 24 * 60) out.push({ from: at, to: 24 * 60 });
  return out;
}
