// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

export const REFRESH = ['calendars.list', 'calendars.get', 'calendars.slots.list', 'calendars.groups.list', 'calendars.resources.list'] as const;

export const CALENDAR_SENDS = [{ channel: 'email' }, { channel: 'sms' }] as const;

export function pageUrl(link: string): string {
  return new URL(link, window.location.origin).toString();
}

export const pagePath = (link: string): string => new URL(pageUrl(link)).pathname;
