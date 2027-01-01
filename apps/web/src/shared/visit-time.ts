// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { dateOf, offsetAt, readableZone } from '@mados/shared/local-time';
import { useMemo } from 'react';
import { useToolQuery } from '../api/api-context.tsx';
import { useApp } from '../app-context.tsx';
import { clockOptions } from '../i18n/format.ts';

export interface VisitTime {
  shown: string;
  there: string;
  both: string;
  dated: string;
  chosen: string;
  day: string;
}

export type VisitTimeOf = (calendar: string | { zone: string } | null | undefined, start: string, end?: string) => VisitTime | null;

export function useVisitTime(shownZone?: string): VisitTimeOf {
  const { prefs, format } = useApp();
  const calendars = useToolQuery('calendars.list', {}).data?.calendars;
  const here = shownZone ?? prefs.timeZone;
  return useMemo(() => {
    const made = new Map<string, Intl.DateTimeFormat>();
    const hours = { ...clockOptions(prefs.hourCycle), timeZoneName: 'short' } as const;
    const say = (zone: string, options: Intl.DateTimeFormatOptions, start: string, end?: string): string => {
      const key = `${zone} ${JSON.stringify(options)}`;
      const words = made.get(key) ?? new Intl.DateTimeFormat(format.dateLocale, { timeZone: readableZone(zone), ...options });
      made.set(key, words);
      if (!end) return words.format(new Date(start));
      const oneDay = dateOf(Date.parse(start), zone) === dateOf(Date.parse(end), zone);
      return oneDay ? words.formatRange(new Date(start), new Date(end)) : `${words.format(new Date(start))} – ${say(zone, hours, end)}`;
    };
    return (calendar, start, end) => {
      const at = Date.parse(start);
      const zone = typeof calendar === 'string' ? calendars?.find((c) => c.id === calendar)?.timeZone : calendar?.zone;
      if (!zone || offsetAt(at, zone) === offsetAt(at, here)) return null;
      const second = dateOf(at, zone) === dateOf(at, here) ? hours : { ...hours, weekday: 'short' as const };
      const shown = say(here, hours, start, end);
      const there = say(zone, second, start, end);
      const both = `${shown} · ${there}`;
      const day = `${say(zone, { weekday: 'long', day: 'numeric', month: 'long' }, start)}, ${say(zone, hours, start, end)} · ${say(here, second, start, end)}`;
      return { shown, there, both, dated: `${format.date(new Date(at))}, ${both}`, chosen: `${there} · ${shown}`, day };
    };
  }, [prefs, format, here, calendars]);
}
