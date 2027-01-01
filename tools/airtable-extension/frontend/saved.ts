// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: MIT

import type { Connection, SubAccount } from './api.ts';
import type { Match } from './contacts.ts';

export interface TableChoice {
  viewId: string | null;
  match: Match;
  writeTo: string | null;
}

export interface Saved {
  connection?: Connection;
  subAccount?: SubAccount;
  tableId?: string;
  tables?: { [tableId: string]: TableChoice };
}

const memory = new Map<string, string>();

const keyOf = (installationId: string, userId: string): string => `madops.${installationId}.${userId}`;

export function readSaved(installationId: string, userId: string): Saved {
  const key = keyOf(installationId, userId);
  let text = memory.get(key) ?? null;
  try {
    text ??= window.localStorage.getItem(key);
  } catch {}
  if (!text) return {};
  try {
    const saved: unknown = JSON.parse(text);
    return saved !== null && typeof saved === 'object' ? saved : {};
  } catch {
    return {};
  }
}

export function writeSaved(installationId: string, userId: string, saved: Saved): boolean {
  const key = keyOf(installationId, userId);
  const text = JSON.stringify(saved);
  memory.set(key, text);
  try {
    window.localStorage.setItem(key, text);
    return true;
  } catch {
    return false;
  }
}
