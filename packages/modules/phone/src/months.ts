// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

export const ARREARS_WARN_MS = 30 * 86_400_000;
export const ARREARS_NOTICE_MS = 7 * 86_400_000;

const daysIn = (year: number, month: number): number => new Date(Date.UTC(year, month + 1, 0)).getUTCDate();

export function monthStart(from: string, n: number): Date {
  const at = new Date(from);
  if (n === 0) return at;
  let day = at.getUTCDate();
  for (let k = 1; k <= n && day > 28; k++) day = Math.min(day, daysIn(at.getUTCFullYear(), at.getUTCMonth() + k));
  return new Date(Date.UTC(at.getUTCFullYear(), at.getUTCMonth() + n, day, at.getUTCHours(), at.getUTCMinutes(), at.getUTCSeconds(), at.getUTCMilliseconds()));
}

export function nextMonth(from: string, now: number): number {
  const at = new Date(from);
  const t = new Date(now);
  let n = Math.max(1, (t.getUTCFullYear() - at.getUTCFullYear()) * 12 + t.getUTCMonth() - at.getUTCMonth());
  while (n > 1 && monthStart(from, n - 1).getTime() > now) n--;
  while (monthStart(from, n).getTime() <= now) n++;
  return n;
}
const utcDay = (at: Date): number => Date.UTC(at.getUTCFullYear(), at.getUTCMonth(), at.getUTCDate());

export const FUND_AHEAD_MS = 3 * 86_400_000;

export const fundAt = (start: Date): number => utcDay(start) - FUND_AHEAD_MS;
