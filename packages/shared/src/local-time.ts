// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import * as z from 'zod';

export * from './wall-clock.ts';

export const SANE_YEARS = { from: 1900, to: 2999 } as const;

export function inSaneYears(text: string): boolean {
  const year = Number(text.slice(0, 4));
  return year >= SANE_YEARS.from && year <= SANE_YEARS.to;
}

let bounding = 0;

export function boundingDates<T>(parse: () => T): T {
  bounding += 1;
  try {
    return parse();
  } finally {
    bounding -= 1;
  }
}

const inBound = (text: string): boolean => bounding === 0 || inSaneYears(text);
const DATE_BOUND = `a date between the years ${SANE_YEARS.from} and ${SANE_YEARS.to}, written YYYY-MM-DD`;
const INSTANT_BOUND = `an instant between the years ${SANE_YEARS.from} and ${SANE_YEARS.to}`;

export const BoundedLocalDate = z.iso.date().refine(inBound, DATE_BOUND);

export const BoundedInstant = z.iso.datetime().refine(inBound, INSTANT_BOUND);

export const BoundedOffsetInstant = z.iso.datetime({ offset: true }).refine(inBound, INSTANT_BOUND);

export const SANE_YEAR_PATTERN = '(19\\d{2}|2\\d{3})';

export function withSaneYears<T extends z.ZodType<string>>(schema: T, what: string, published?: string): T {
  const bounded = schema.refine(inBound, `${what} between the years ${SANE_YEARS.from} and ${SANE_YEARS.to}`);
  return published === undefined ? bounded : bounded.meta({ pattern: published });
}

export const BoundedMonth = withSaneYears(z.string().regex(/^\d{4}-(0[1-9]|1[0-2])$/, 'a month written YYYY-MM'), 'a month', `^${SANE_YEAR_PATTERN}-(0[1-9]|1[0-2])$`);
