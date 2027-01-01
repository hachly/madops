// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

export interface AppointmentRef {
  id: string;
  occurrenceDate: string | null;
}

export function appointmentKey(b: { id: string; occurrenceDate?: string | null | undefined }): string {
  return b.occurrenceDate ? `${b.id}@${b.occurrenceDate}` : b.id;
}

export function appointmentOf(key: string): AppointmentRef {
  const at = key.indexOf('@');
  return at < 0 ? { id: key, occurrenceDate: null } : { id: key.slice(0, at), occurrenceDate: key.slice(at + 1) };
}

export type SeriesScope = 'this' | 'following' | 'all';

const SERIES_STATUSES: ReadonlySet<string> = new Set(['booked', 'confirmed']);

export const OUTCOMES: ReadonlySet<string> = new Set(['showed', 'no-show']);

export function statusScopes(status: string): readonly SeriesScope[] {
  return SERIES_STATUSES.has(status.toLowerCase()) ? ['this', 'following', 'all'] : ['this'];
}

export const MOVE_SCOPES: readonly SeriesScope[] = ['this', 'following', 'all'];

export const CANCEL_SCOPES: readonly SeriesScope[] = ['this', 'following', 'all'];

export function offeredStatuses(names: readonly string[], b: { start: string; occurrenceDate?: string | null | undefined }): string[] {
  if (!b.occurrenceDate || Date.parse(b.start) <= Date.now()) return [...names];
  return names.filter((n) => !OUTCOMES.has(n.toLowerCase()));
}
