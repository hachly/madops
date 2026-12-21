// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

export interface DispatcherStats {
  claimed: number;
  sent: number;
  refused: number;
  stopped: number;
  failed: number;
  unknown: number;
  foundSent: number;
  resent: number;
  withheld: number;
  timedOut: number;
  throttled: number;
  deferred: number;
  fencedOut: number;
  errors: number;
}

export interface Dispatcher {
  readonly stats: Readonly<DispatcherStats>;
  waitForWork(ms: number): Promise<void>;
  start(): Promise<void>;
  stop(graceMs?: number): Promise<void>;
  runOnce(): Promise<number>;
}
