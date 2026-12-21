// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { personWeekStart } from '@mados/shared/local-time';
import type { HourCycle } from './format.ts';

function clock() {
  try {
    const { locale, timeZone, hourCycle } = new Intl.DateTimeFormat(undefined, { hour: 'numeric' }).resolvedOptions();
    return { locale, timeZone: timeZone || 'UTC', hourCycle: hourCycle === 'h23' || hourCycle === 'h24' ? 'h23' as const : 'h12' as const };
  } catch {
    return { locale: 'en', timeZone: 'UTC', hourCycle: 'h12' as const };
  }
}

export function deviceHourCycle(): HourCycle {
  return clock().hourCycle;
}

let initial: ReturnType<typeof clock> | undefined;

export function initialClock() {
  return initial ??= clock();
}

export function weekStartHere(country: string | null | undefined): number {
  return personWeekStart(initialClock().locale, country);
}
