// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { ClientBase } from 'pg';

export interface AttemptRule {
  readonly slowAfter: number | null;
  readonly pauseAfter: number;
  readonly pauseMs: number;
  readonly quietMs: number;
}

export interface AttemptLimit {
  readonly name: string;
  readonly per: 'place' | 'account';
  readonly rule: AttemptRule;
  readonly past: 'refuse' | 'quiet' | 'skip';
  readonly onPass: 'reset' | 'give-back' | 'none';
  readonly message: string;
}

export type Counted = { n: number } | { held: true; wait: number } | { skipped: true; wait: number };

export interface Attempts {
  count(limit: AttemptLimit, key: string): Promise<Counted>;
  passed(limit: AttemptLimit, key: string): Promise<void>;
  tellOnce(limit: AttemptLimit, key: string, notify?: (db: ClientBase) => Promise<void>): Promise<boolean>;
}
