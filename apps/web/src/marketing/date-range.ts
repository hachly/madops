// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { fromZonedInput, toZonedInput } from '../i18n/format.ts';

export function localDay(iso: string, zone: string): string {
  return toZonedInput(iso, zone).slice(0, 10);
}

export function localTime(iso: string, zone: string): string {
  return toZonedInput(iso, zone).slice(11, 16);
}

export function addDays(day: string, days: number): string {
  const [y, m, d] = day.split('-').map(Number);
  return new Date(Date.UTC(y ?? 1970, (m ?? 1) - 1, (d ?? 1) + days)).toISOString().slice(0, 10);
}

export function weekdayOf(day: string): number {
  const [y, m, d] = day.split('-').map(Number);
  return (new Date(Date.UTC(y ?? 1970, (m ?? 1) - 1, d ?? 1)).getUTCDay() + 6) % 7;
}

export function instantOf(day: string, time: string, zone: string): string {
  return fromZonedInput(`${day}T${time}`, zone) ?? new Date(`${day}T${time}:00Z`).toISOString();
}

export const dayDate = (day: string) => new Date(`${day}T12:00:00Z`);

function visibleDays(anchor: string, range: 'month' | 'week', firstDay: number) {
  const back = (day: string) => (weekdayOf(day) + 1 - firstDay + 7) % 7;
  if (range === 'week') {
    const start = addDays(anchor, -back(anchor));
    return { first: start, days: Array.from({ length: 7 }, (_, i) => addDays(start, i)) };
  }
  const monthStart = `${anchor.slice(0, 7)}-01`;
  const start = addDays(monthStart, -back(monthStart));
  const nextMonth = addDays(monthStart, 32).slice(0, 7);
  const count = Math.ceil((Date.parse(`${nextMonth}-01`) - Date.parse(start)) / 86_400_000 / 7) * 7;
  return { first: start, days: Array.from({ length: count }, (_, i) => addDays(start, i)) };
}

export function campaignRange(anchor: string, range: 'month' | 'week', firstDay: number, zone: string) {
  const { first, days } = visibleDays(anchor, range, firstDay);
  const last = days[days.length - 1] ?? first;
  return { first, last, days, period: { from: instantOf(first, '00:00', zone), to: instantOf(addDays(last, 1), '00:00', zone) } };
}
