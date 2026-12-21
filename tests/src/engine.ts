// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { type Engine } from '@mados/engine';
import { type OutboxEvent } from '@mados/outbox';
import type { Shipped } from './step-contracts.ts';

export interface HarnessEngine {
  readonly engine: Engine;
  settle(): Promise<void>;
  advance(ms: number): Promise<void>;
  deploy(shipped?: Shipped): Promise<void>;
  stop(): Promise<void>;
  readonly relay: HarnessRelay;
  readonly triggerLog: readonly Readonly<Record<string, unknown>>[];
}


export interface RelayMark {
  base: string;
  target: string | null;
  afterTxid: string;
  afterSeq: string;
}

export interface HarnessRelay {
  stop(): Promise<void>;
  start(): Promise<void>;
  mark(): Promise<RelayMark>;
  rewind(mark: RelayMark): Promise<void>;
  deliveries(eventId: string): number;
  hold(match: (event: OutboxEvent) => boolean): () => void;
  release(order?: (held: readonly OutboxEvent[]) => readonly OutboxEvent[]): Promise<number>;
}
