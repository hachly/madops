// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import * as z from 'zod';

export const INTEGER_MIN = -2_147_483_648;
export const INTEGER_MAX = 2_147_483_647;

export const BIG_INTEGER_FORMAT = 'int64';

export function wholeNumber(bounds: { min?: number; max?: number } = {}): z.ZodNumber {
  const min = bounds.min ?? INTEGER_MIN;
  const max = bounds.max ?? INTEGER_MAX;
  if (min < INTEGER_MIN || max > INTEGER_MAX) throw new Error('wholeNumber() stays inside the integer range; use bigWholeNumber() for a bigint column');
  return z.number().int().min(min).max(max);
}

export function bigWholeNumber(bounds: { min?: number; max?: number } = {}): z.ZodNumber {
  return z
    .number()
    .int()
    .min(bounds.min ?? Number.MIN_SAFE_INTEGER)
    .max(bounds.max ?? Number.MAX_SAFE_INTEGER)
    .meta({ format: BIG_INTEGER_FORMAT });
}

export function queryBoolean(): z.ZodBoolean {
  return z.boolean();
}
