// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { Pool } from 'pg';
import type { JournalStore } from './store.ts';

export interface JournalEntry {
  v: 1;
  seq: number;
  id: string;
  at: string;
  accountId: string;
  subAccountId: string | null;
  kind: 'consent-withdrawal' | 'erasure' | 'revocation';
  eventType: string;
  ref: unknown;
}

export const entryName = (cell: string, seq: number, id: string): string => `journal/${cell}/${String(seq).padStart(20, '0')}-${id}.json`;
export const heartbeatPrefix = (cell: string): string => `heartbeat/${cell}/`;
export const heartbeatName = (cell: string, position: number, atMs: number): string =>
  `${heartbeatPrefix(cell)}${String(position).padStart(20, '0')}-${String(atMs).padStart(15, '0')}.json`;

export async function latestHeartbeat(store: JournalStore, cell: string, position = 0): Promise<{ position: number; at: string; region: string } | null> {
  const prefix = heartbeatPrefix(cell);
  const since = await store.list(prefix, `${prefix}${String(position).padStart(20, '0')}`);
  const names = since.length > 0 ? since : await store.list(prefix);
  const newest = names.at(-1);
  const body = newest === undefined ? null : await store.get(newest);
  return body === null ? null : (JSON.parse(body) as { position: number; at: string; region: string });
}

export const OUTAGE_HOLD = 'journal-outage';

export interface JournalWriter {
  flush(): Promise<number>;
  heartbeat(): Promise<void>;
  start(): void;
  stop(): Promise<void>;
}

interface Row {
  seq: string;
  id: string;
  at: Date;
  account_id: string;
  sub_account_id: string | null;
  kind: JournalEntry['kind'];
  event_type: string;
  ref: unknown;
}

export function createJournalWriter(options: {
  migrator: Pool;
  recovery: JournalStore;
  third: JournalStore;
  cell: string;
  region: string;
  onOutage?: (error: unknown) => void;
  onError?: (error: unknown) => void;
  flushMs?: number;
  heartbeatMs?: number;
}): JournalWriter {
  const { migrator, recovery, third, cell } = options;
  let running: Promise<number> | null = null;
  let inOutage = false;
  let timers: NodeJS.Timeout[] = [];

  async function storeOne(row: Row): Promise<'recovery' | 'third' | null> {
    const entry: JournalEntry = {
      v: 1,
      seq: Number(row.seq),
      id: row.id,
      at: row.at.toISOString(),
      accountId: row.account_id,
      subAccountId: row.sub_account_id,
      kind: row.kind,
      eventType: row.event_type,
      ref: row.ref,
    };
    const name = entryName(cell, entry.seq, entry.id);
    const body = JSON.stringify(entry);
    try {
      await recovery.putOnce(name, body);
      return 'recovery';
    } catch (first) {
      try {
        await third.putOnce(name, body);
        return 'third';
      } catch (second) {
        if (!inOutage) options.onOutage?.(new AggregateError([first, second], 'neither journal bucket took an entry'));
        inOutage = true;
        await migrator
          .query('SELECT engine.send_hold_put($1, ARRAY[$2], $3, $4)', [
            OUTAGE_HOLD,
            'marketing',
            'Neither recovery journal bucket takes entries, so marketing sends wait until the journal catches up.',
            `journal-writer:${cell}`,
          ])
          .catch((error: unknown) => options.onError?.(error));
        return null;
      }
    }
  }

  async function flushOnce(): Promise<number> {
    let stored = 0;
    for (;;) {
      const { rows } = await migrator.query<Row>(
        'SELECT seq, id, at, account_id, sub_account_id, kind, event_type, ref FROM recovery.journal WHERE stored_at IS NULL ORDER BY seq LIMIT 200',
      );
      if (rows.length === 0) break;
      for (const row of rows) {
        const where = await storeOne(row);
        if (where === null) return stored;
        await migrator.query('UPDATE recovery.journal SET stored_at = now(), stored_in = $3 WHERE account_id = $1 AND seq = $2 AND stored_at IS NULL', [row.account_id, row.seq, where]);
        stored += 1;
      }
      inOutage = false;
      if (rows.length < 200) break;
    }
    await migrator.query('SELECT engine.send_hold_clear(hold, $2, $3) FROM engine.send_holds WHERE hold = $1', [
      OUTAGE_HOLD,
      'The journal caught up: every entry is stored in a bucket.',
      `journal-writer:${cell}`,
    ]);
    return stored;
  }

  const writer: JournalWriter = {
    flush() {
      const next = (running ?? Promise.resolve(0)).then(flushOnce);
      const settled = next.catch(() => 0);
      running = settled;
      void settled.then(() => {
        if (running === settled) running = null;
      });
      return next;
    },
    async heartbeat() {
      const { rows } = await migrator.query<{ position: string | null; at: Date }>('SELECT max(seq) AS position, now() AS at FROM recovery.journal WHERE stored_at IS NOT NULL');
      const position = Number(rows[0]?.position ?? 0);
      const at = rows[0]?.at ?? new Date(0);
      const body = JSON.stringify({ position, at: at.toISOString(), region: options.region });
      const name = heartbeatName(cell, position, at.getTime());
      const results = await Promise.allSettled([recovery.putOnce(name, body), third.putOnce(name, body)]);
      const failed = results.find((r) => r.status === 'rejected');
      if (failed && failed.status === 'rejected') options.onError?.(failed.reason);
    },
    start() {
      if (timers.length > 0) return;
      const active = timers;
      const every = (ms: number, work: () => Promise<unknown>) => {
        const slot = active.length;
        const tick = () => {
          if (timers !== active) return;
          work()
            .catch((error: unknown) => options.onError?.(error))
            .finally(() => {
              if (timers === active) active[slot] = setTimeout(tick, ms);
            });
        };
        active.push(setTimeout(tick, ms));
      };
      every(options.flushMs ?? 2_000, () => writer.flush());
      every(options.heartbeatMs ?? 5_000, () => writer.heartbeat());
    },
    async stop() {
      for (const timer of timers) clearTimeout(timer);
      timers = [];
      await running?.catch(() => 0);
    },
  };
  return writer;
}
