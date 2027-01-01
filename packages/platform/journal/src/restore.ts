// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { ReplayResult } from './replay.ts';
import type { JournalStore } from './store.ts';
import { latestHeartbeat } from './writer.ts';

export const BEAT_SLACK_MS = 15_000;

export interface JournalProof {
  proven: boolean;
  why: string | null;
  beat: { position: number; at: string; region: string } | null;
}

export async function proveJournal(options: { store: JournalStore; fallback?: JournalStore; cell: string; lostAt: Date; unproven?: string | null; replay: ReplayResult }): Promise<JournalProof> {
  const beats = await Promise.all([options.store, ...(options.fallback ? [options.fallback] : [])].map((store) => latestHeartbeat(store, options.cell, options.replay.position).catch(() => null)));
  const beat = beats.reduce<JournalProof['beat']>((newest, b) => (b !== null && (newest === null || Date.parse(b.at) > Date.parse(newest.at)) ? b : newest), null);
  const unapplied = Object.entries(options.replay.unapplied);
  if (options.unproven) return { proven: false, why: options.unproven, beat };
  if (beat === null) return { proven: false, why: 'no heartbeat of the journal writer is in either bucket', beat };
  const gap = options.lostAt.getTime() - Date.parse(beat.at);
  if (gap > BEAT_SLACK_MS) return { proven: false, why: `the writer's last heartbeat came ${Math.round(gap / 1000)} s before the loss`, beat };
  if (beat.position > options.replay.position) return { proven: false, why: `the last heartbeat names entries up to ${beat.position}, but the buckets hold entries only up to ${options.replay.position}`, beat };
  if (unapplied.length > 0) return { proven: false, why: `no applier for ${unapplied.map(([type, n]) => `${type} (${n})`).join(', ')}`, beat };
  return { proven: true, why: null, beat };
}
