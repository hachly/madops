// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

export const SHOWN = ['calendars', 'groups', 'resources', 'menu', 'availability', 'connections', 'trash'] as const;
export type Shown = (typeof SHOWN)[number];

export interface CalendarSettingsSearch {
  show?: Shown;
}

export interface CalendarEditorSearch {
  section?: string;
}

export function validateCalendarEditorSearch(search: Record<string, unknown>): CalendarEditorSearch {
  return typeof search['section'] === 'string' ? { section: search['section'] } : {};
}

export function validateCalendarSettingsSearch(search: Record<string, unknown>): CalendarSettingsSearch {
  const show = SHOWN.find((s) => s === search['show']);
  return show && show !== 'calendars' ? { show } : {};
}
