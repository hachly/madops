// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { expect, it } from 'vitest';
import { createFormatters } from './format.ts';

const at = new Date('2026-12-03T15:04:00Z');
const shown = (locale: string, dateLocale: string) => {
  const f = createFormatters({ locale, dateLocale, timeZone: 'UTC', hourCycle: 'h23' });
  return { month: f.month(at), day: new Intl.DateTimeFormat(f.dateLocale, { weekday: 'long', timeZone: 'UTC' }).format(at), date: f.date(at) };
};

it('names months and weekdays in the chosen language and keeps the saved order of day, month and year', () => {
  expect(shown('de', 'en-US')).toEqual({ month: 'Dezember 2026', day: 'Donnerstag', date: '12/3/2026' });
  expect(shown('ru', 'en-GB')).toEqual({ month: 'декабрь 2026 г.', day: 'четверг', date: '03/12/2026' });
  expect(shown('en', 'de-DE')).toEqual({ month: 'December 2026', day: 'Thursday', date: '3.12.2026' });
});

it.each(['en-US', 'en-GB', 'en-CA'])('leaves English dates as they were (%s)', (dateLocale) => {
  const f = createFormatters({ locale: 'en', dateLocale, timeZone: 'UTC', hourCycle: 'h12' });
  expect(f.dateLocale).toBe(dateLocale);
  expect(f.time(at)).toBe(new Intl.DateTimeFormat(dateLocale, { timeZone: 'UTC', hour: 'numeric', minute: '2-digit', hourCycle: 'h12' }).format(at));
});
