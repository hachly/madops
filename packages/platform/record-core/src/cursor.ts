// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { createHash } from 'node:crypto';
import { invalid } from './util.ts';

export function listKey(parts: unknown): string {
  return createHash('sha256').update(JSON.stringify(parts)).digest('base64url').slice(0, 16);
}

export function readCursor(raw: string, key: string): number {
  try {
    const cursor = JSON.parse(Buffer.from(raw, 'base64url').toString('utf8')) as { o?: unknown; k?: unknown };
    if (cursor.k === key && typeof cursor.o === 'number' && Number.isSafeInteger(cursor.o) && cursor.o >= 0) return cursor.o;
  } catch {
  }
  throw invalid('cursor', 'This cursor is not valid for this list: it came from another list, filter or sort. Ask for the first page again.');
}

export function writeCursor(offset: number, key: string): string {
  return Buffer.from(JSON.stringify({ o: offset, k: key })).toString('base64url');
}
