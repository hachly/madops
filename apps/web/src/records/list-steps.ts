// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

export interface ListSteps {
  ids: string[];
  offset: number;
  total: number;
}

const key = (kind: string) => `madops.list-steps.${kind}`;

export function keepListSteps(kind: string, steps: ListSteps): void {
  try {
    sessionStorage.setItem(key(kind), JSON.stringify(steps));
  } catch {
  }
}

export function readListSteps(kind: string): ListSteps | null {
  try {
    const parsed: unknown = JSON.parse(sessionStorage.getItem(key(kind)) ?? 'null');
    if (typeof parsed !== 'object' || parsed === null) return null;
    const { ids, offset, total } = parsed as Record<string, unknown>;
    if (!Array.isArray(ids) || typeof offset !== 'number' || typeof total !== 'number') return null;
    return { ids: ids.filter((id): id is string => typeof id === 'string'), offset, total };
  } catch {
    return null;
  }
}
