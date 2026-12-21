// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { type OutboxEvent } from '@mados/outbox';
import { type MaintenanceResult } from './maintenance.ts';
import type { WorkflowVersions } from './workflows.ts';

export interface EngineStats {
  claimed: number;
  completed: number;
  sends: number;
  refused: number;
  unknown: number;
  foundSent: number;
  resent: number;
  withheld: number;
  timedOut: number;
  deferred: number;
  stopped: number;
  skipped: number;
  fencedOut: number;
  promoted: number;
  enrolled: number;
  errors: number;
}

export interface Engine {
  readonly versions: WorkflowVersions;
  readonly stats: Readonly<EngineStats>;
  start(): Promise<void>;
  stop(graceMs?: number): Promise<void>;
  runOnce(): Promise<number>;
  drain(): Promise<number>;
  promoteOnce(): Promise<number>;
  enrol(events: readonly OutboxEvent[]): Promise<number>;
  raiseDue(): Promise<number>;
  redeliver(claimed?: (eventIds: readonly string[]) => void): Promise<number>;
  maintain(now?: Date): Promise<MaintenanceResult>;
}
