// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

export interface RecentRecord {
  kind: string;
  id: string;
  name: string;
}

const KEEP = 5;
const key = (userId: string, subAccountId: string) => `madops.recent-records.${userId}.${subAccountId}`;

export function readRecentRecords(userId: string, subAccountId: string): RecentRecord[] {
  try {
    const parsed: unknown = JSON.parse(localStorage.getItem(key(userId, subAccountId)) ?? '[]');
    if (!Array.isArray(parsed)) return [];
    return (parsed as unknown[]).filter((r): r is RecentRecord => {
      if (typeof r !== 'object' || r === null) return false;
      const { kind, id, name } = r as Record<string, unknown>;
      return typeof kind === 'string' && typeof id === 'string' && typeof name === 'string';
    });
  } catch {
    return [];
  }
}

export function touchRecentRecord(userId: string, subAccountId: string, record: RecentRecord): void {
  try {
    localStorage.setItem(key(userId, subAccountId), JSON.stringify([record, ...readRecentRecords(userId, subAccountId).filter((r) => r.id !== record.id)].slice(0, KEEP)));
  } catch {
  }
}
