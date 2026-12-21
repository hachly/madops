// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { ClientBase } from 'pg';
import type { Place } from '@mados/record-core';

export interface FileStore {
  put(db: ClientBase, place: Place, key: string, content: Buffer): Promise<void>;
  get(place: Place, key: string): Promise<Buffer | null>;
  size(place: Place, key: string): Promise<number | null>;
  slice(place: Place, key: string, from: number, to: number): Promise<Buffer | null>;
}

export interface FileLinks {
  issue(place: Place, fileId: string): { url: string; expiresAt: string };
  publicUrl(place: Place, fileId: string): string;
  previousPublicUrl?(place: Place, fileId: string): string;
}
