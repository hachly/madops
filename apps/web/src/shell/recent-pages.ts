// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { useSyncExternalStore } from 'react';

const KEEP = 12;
const key = (userId: string, place: string) => `madops.recent-pages.${userId}.${place}`;
const listeners = new Set<() => void>();
const cached = new Map<string, { text: string | null; keys: string[] }>();

function read(storeKey: string): string[] {
  let text: string | null = null;
  try {
    text = localStorage.getItem(storeKey);
  } catch {
  }
  const hit = cached.get(storeKey);
  if (hit && hit.text === text) return hit.keys;
  let keys: string[];
  try {
    const parsed: unknown = JSON.parse(text ?? '[]');
    keys = Array.isArray(parsed) ? parsed.filter((k): k is string => typeof k === 'string') : [];
  } catch {
    keys = [];
  }
  cached.set(storeKey, { text, keys });
  return keys;
}

export function touchRecentPage(userId: string, place: string, page: string): void {
  const storeKey = key(userId, place);
  const keys = read(storeKey);
  if (keys[0] === page) return;
  try {
    localStorage.setItem(storeKey, JSON.stringify([page, ...keys.filter((k) => k !== page)].slice(0, KEEP)));
  } catch {
    return;
  }
  for (const listener of listeners) listener();
}

export function useRecentPages(userId: string | null, place: string): string[] {
  return useSyncExternalStore(
    (changed) => {
      listeners.add(changed);
      return () => listeners.delete(changed);
    },
    () => (userId ? read(key(userId, place)) : EMPTY),
  );
}

const EMPTY: string[] = [];
