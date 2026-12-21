// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { NumberType } from './schemas.ts';

const SIMULATED: Readonly<Record<NumberType, number>> = { local: 1_150_000, mobile: 1_150_000, 'toll-free': 2_150_000 };

export function monthItem(type: NumberType, country?: string | null, priced?: (item: string) => boolean): string {
  const base = `number.${type}.month`;
  if (country === undefined || country === null || country === 'US') return base;
  const own = `${base}.${country.toLowerCase()}`;
  return priced === undefined || priced(own) ? own : base;
}

export function monthPrice(type: NumberType): number {
  return SIMULATED[type];
}
