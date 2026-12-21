// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import * as z from 'zod';

const Text = z.string().trim().min(1).max(80);
export const Keyword = z.object({ text: Text, matchType: z.enum(['broad', 'phrase', 'exact']) });
export const SetKeyword = z.union([Text, Keyword.extend({ negative: z.boolean().default(false) })]);
export type SearchKeyword = z.output<typeof Keyword>;
export type AdKeyword = z.output<typeof SetKeyword>;
export type KeywordCriterion = Exclude<AdKeyword, string>;

export function keywordCriteria(inputs: readonly (string | (SearchKeyword & { negative?: boolean }))[]) {
  const unique = new Map<string, KeywordCriterion>();
  for (const input of inputs) {
    const k = typeof input === 'string' ? { text: input, matchType: 'broad' as const, negative: false } : input;
    const text = k.text.trim();
    if (!text) continue;
    const negative = k.negative === true;
    unique.set(JSON.stringify([text.toLowerCase(), k.matchType, negative]), { text, matchType: k.matchType, negative });
  }
  return [...unique.values()];
}
