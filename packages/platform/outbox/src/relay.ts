// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { Client, Pool, PoolClient } from 'pg';
import { changeVersion } from './actions.ts';
import { parseSnapshot, rangeStart, xipLiteral, type RowPosition, type Snapshot } from './snapshot.ts';
import type { JsonObject, OutboxEvent } from './types.ts';

export type Publish = (events: OutboxEvent[], signal: AbortSignal) => Promise<void>;

export interface RelayOptions {
  name: string;
  connect: () => Promise<Client>;
  publish: Publish;
  wakeOnChanges?: readonly Pool[];
  batchSize?: number;
  changesOnly?: boolean;
  idleMs?: number;
  maxIdleMs?: number;
  retryMs?: number;
  maxRetryMs?: number;
  saveEmptyEveryMs?: number;
  log?: (message: string) => void;
  onError?: (error: unknown) => void;
  beforePoll?: (signal: AbortSignal) => Promise<void>;
  afterPass?: (signal: AbortSignal) => Promise<void>;
  beforeSettle?: (signal: AbortSignal) => Promise<void>;
  afterSettle?: (signal: AbortSignal) => Promise<void>;
}

export type PollResult =
  | { state: 'published'; count: number; caughtUp: boolean }
  | { state: 'standby' };

interface Position {
  base: Snapshot;
  baseText: string;
  target: string | null;
  after: RowPosition;
}

interface Session {
  client: Client;
  position: Position;
  savedAt: number;
}

const BEGINNING = '3:3:';

function pollSql(changesOnly: boolean): string {
  const filter = changesOnly ? "AND o.kind = 'change'" : '';
  return `WITH t AS MATERIALIZED (SELECT coalesce($3::text::pg_snapshot, pg_current_snapshot()) AS s)
SELECT (SELECT s FROM t)::text AS target,
  u.txid::text AS txid, u.seq::text AS seq, u.event_id, u.account_id, u.sub_account_id, u.kind,
  u.record_kind, u.record_id, u.record_version::text AS record_version, u.tombstone, u.event_type,
  u.schema_version, u.data, u.activity_id, u.created_at
FROM t LEFT JOIN LATERAL (
  SELECT * FROM (
    (SELECT o.* FROM outbox_events o
      WHERE o.txid = ANY($1::text::xid8[]) AND (o.txid, o.seq) > ($4::text::xid8, $5::bigint)
        ${filter} AND pg_visible_in_snapshot(o.txid, t.s)
      ORDER BY o.txid, o.seq LIMIT $6)
    UNION ALL
    (SELECT o.* FROM outbox_events o
      WHERE (o.txid, o.seq) > ($2::text::xid8, $7::bigint) AND o.txid < pg_snapshot_xmax(t.s)
        ${filter} AND pg_visible_in_snapshot(o.txid, t.s)
      ORDER BY o.txid, o.seq LIMIT $6)
  ) v ORDER BY v.txid, v.seq LIMIT $6
) u ON true`;
}

interface PollRow {
  target: string;
  txid: string | null;
  seq: string | null;
  event_id: string;
  account_id: string;
  sub_account_id: string | null;
  kind: 'change' | 'business';
  record_kind: string | null;
  record_id: string | null;
  record_version: string | null;
  tombstone: boolean;
  event_type: string | null;
  schema_version: number | null;
  data: JsonObject | null;
  activity_id: string | null;
  created_at: Date;
}

const running = new Set<SnapshotRelay>();

export async function settleRelays(): Promise<void> {
  for (const relay of [...running]) await relay.settle();
}

export class SnapshotRelay {
  readonly name: string;
  readonly #options: RelayOptions;
  readonly #batchSize: number;
  readonly #poll: string;
  #session: Session | null = null;
  #standby: Client | null = null;
  #loop: Promise<void> | null = null;
  #stopping = false;
  #quit = new AbortController();
  #passes = 0;
  #idle = false;
  #changed = false;
  readonly #seen = new WeakMap<PoolClient, number>();
  readonly #released = (_error: Error, client: PoolClient): void => {
    const version = changeVersion(client);
    if (version === 0 || version === this.#seen.get(client)) return;
    this.#seen.set(client, version);
    this.#changed = true;
    if (this.#idle) this.wake();
  };
  #wake: (() => void) | null = null;
  #waiters: { after: number; resolve: () => void }[] = [];

  constructor(options: RelayOptions) {
    this.name = options.name;
    this.#options = options;
    this.#batchSize = options.batchSize ?? 1000;
    this.#poll = pollSql(options.changesOnly === true);
    if (!Number.isInteger(this.#batchSize) || this.#batchSize < 1) throw new Error('batchSize must be a positive integer');
  }

  async pollOnce(): Promise<PollResult> {
    const session = this.#session ?? (await this.#open());
    if (!session) return { state: 'standby' };
    if (this.#options.beforePoll) await this.#options.beforePoll(this.#quit.signal);
    const { position } = session;

    let rows: PollRow[];
    try {
      const start = rangeStart(position.base, position.after);
      const result = await session.client.query<PollRow>(this.#poll, [
        xipLiteral(position.base),
        start.txid.toString(),
        position.target,
        position.after.txid.toString(),
        position.after.seq.toString(),
        this.#batchSize,
        start.seq.toString(),
      ]);
      rows = result.rows;
    } catch (error) {
      await this.#drop('poll', error);
      throw error;
    }
    const first = rows[0];
    if (!first) throw new Error('outbox poll returned no row');
    const target = first.target;
    const found = rows.filter((row) => row.txid !== null);
    const full = found.length === this.#batchSize;

    if (found.length > 0) await this.#options.publish(found.map(toEvent), this.#quit.signal);

    const last = found.at(-1);
    const next: Position =
      full && last
        ? { ...position, target, after: { txid: BigInt(last.txid ?? '0'), seq: BigInt(last.seq ?? '0') } }
        : { base: parseSnapshot(target), baseText: target, target: null, after: { txid: 0n, seq: 0n } };
    const saveEvery = this.#options.saveEmptyEveryMs ?? 1000;
    if (found.length > 0 || performance.now() - session.savedAt >= saveEvery) {
      try {
        await session.client.query(
          `UPDATE outbox_relay_positions SET base = $2::text::pg_snapshot, target = $3::text::pg_snapshot,
             after_txid = $4::text::xid8, after_seq = $5, updated_at = now() WHERE relay = $1`,
          [this.name, next.baseText, next.target, next.after.txid.toString(), next.after.seq.toString()],
        );
      } catch (error) {
        await this.#drop('save position', error);
        throw error;
      }
      session.savedAt = performance.now();
    }
    session.position = next;
    return { state: 'published', count: found.length, caughtUp: !full && position.target === null };
  }

  async run(signal: AbortSignal): Promise<void> {
    this.start();
    if (!signal.aborted) await new Promise<void>((resolve) => signal.addEventListener('abort', () => resolve(), { once: true }));
    await this.stop();
  }

  start(): void {
    if (this.#loop) return;
    this.#stopping = false;
    if (this.#quit.signal.aborted) this.#quit = new AbortController();
    running.add(this);
    for (const pool of this.#options.wakeOnChanges ?? []) pool.on('release', this.#released);
    this.#loop = this.#runLoop();
  }

  wake(): void {
    this.#wake?.();
  }

  async settle(): Promise<void> {
    if (!this.#running()) return;
    const signal = this.#quit.signal;
    await this.#hook(this.#options.beforeSettle);
    // stop() may already have released all waiters while the hook was running.
    if (signal.aborted) return;
    const after = this.#passes;
    await new Promise<void>((resolve) => {
      this.#waiters.push({ after, resolve });
      this.#wake?.();
    });
    if (this.#running()) await this.#hook(this.#options.afterSettle);
  }

  #running(): boolean {
    return this.#loop !== null && !this.#stopping;
  }

  async stop(): Promise<void> {
    const loop = this.#loop;
    this.#stopping = true;
    for (const pool of this.#options.wakeOnChanges ?? []) pool.off('release', this.#released);
    this.#quit.abort();
    this.#wake?.();
    for (const waiter of this.#waiters.splice(0)) waiter.resolve();
    await loop;
    if (this.#loop === loop) this.#loop = null;
    running.delete(this);
    await this.close();
  }

  async #runLoop(): Promise<void> {
    const idleMs = this.#options.idleMs ?? 20;
    const maxIdleMs = Math.max(idleMs, this.#options.maxIdleMs ?? 500);
    const retryMs = this.#options.retryMs ?? 200;
    const maxRetryMs = Math.max(retryMs, this.#options.maxRetryMs ?? 30_000);
    let failures = 0;
    let quiet = idleMs;
    while (!this.#stopping) {
      this.#changed = false;
      const pass = ++this.#passes;
      let pause = idleMs;
      try {
        const passed = await this.#pass();
        if (passed === 'standby') pause = retryMs;
        else if (passed === 'published') quiet = idleMs;
        else {
          pause = quiet;
          quiet = Math.min(quiet * 2, maxIdleMs);
        }
        failures = 0;
      } catch (error) {
        if (!this.#stopping) {
          this.#log(`relay ${this.name}: ${describe(error)}; retrying`);
          this.#options.onError?.(error);
        }
        failures++;
        pause = Math.min(retryMs * 2 ** Math.min(failures - 1, 20), maxRetryMs);
      }
      for (const waiter of this.#waiters.splice(0)) {
        if (waiter.after < pass) waiter.resolve();
        else this.#waiters.push(waiter);
      }
      if (!this.#stopping && this.#waiters.length === 0) {
        this.#idle = pause > idleMs && failures === 0 && this.#session !== null;
        await this.#pause(this.#idle && this.#changed ? idleMs : pause);
        this.#idle = false;
      }
    }
  }

  async #pass(): Promise<'published' | 'nothing' | 'standby'> {
    let published = false;
    for (;;) {
      if (this.#stopping) return published ? 'published' : 'nothing';
      const polled = await this.pollOnce();
      if (polled.state === 'published' && polled.count > 0) published = true;
      if (polled.state === 'standby' || polled.caughtUp) {
        await this.#options.afterPass?.(this.#quit.signal);
        return polled.state === 'standby' ? 'standby' : published ? 'published' : 'nothing';
      }
    }
  }

  #pause(ms: number): Promise<void> {
    return new Promise<void>((resolve) => {
      const done = (): void => {
        clearTimeout(timer);
        if (this.#wake === done) this.#wake = null;
        resolve();
      };
      const timer = setTimeout(done, ms);
      this.#wake = done;
    });
  }

  async #hook(hook: ((signal: AbortSignal) => Promise<void>) | undefined): Promise<void> {
    try {
      await hook?.(this.#quit.signal);
    } catch (error) {
      this.#log(`relay ${this.name}: settling: ${describe(error)}`);
      this.#options.onError?.(error);
    }
  }

  async close(): Promise<void> {
    const session = this.#session;
    const standby = this.#standby;
    this.#session = null;
    this.#standby = null;
    if (session) await session.client.end().catch(() => undefined);
    if (standby) await standby.end().catch(() => undefined);
  }

  async #open(): Promise<Session | null> {
    const kept = this.#standby;
    this.#standby = null;
    const client = kept ?? (await this.#options.connect());
    try {
      if (!kept) {
        client.on('error', (error) => this.#log(`relay ${this.name}: connection error: ${describe(error)}`));
        const recovery = await client.query<{ standby: boolean }>('SELECT pg_is_in_recovery() AS standby');
        if (recovery.rows[0]?.standby !== false) throw new Error('connected to a standby; the relay needs the primary');
      }
      const lease = await client.query<{ held: boolean }>(
        `SELECT pg_try_advisory_lock(hashtextextended('mados.outbox-relay:' || current_schema() || ':' || $1, 0)) AS held`,
        [this.name],
      );
      if (lease.rows[0]?.held !== true) {
        if (this.#stopping || this.#standby) await client.end().catch(() => undefined);
        else this.#standby = client;
        return null;
      }
      await client.query(
        `INSERT INTO outbox_relay_positions (relay, base) VALUES ($1, $2::text::pg_snapshot) ON CONFLICT (relay) DO NOTHING`,
        [this.name, BEGINNING],
      );
      const saved = await client.query<{ base: string; target: string | null; after_txid: string; after_seq: string }>(
        `SELECT base::text AS base, target::text AS target, after_txid::text AS after_txid, after_seq::text AS after_seq
         FROM outbox_relay_positions WHERE relay = $1`,
        [this.name],
      );
      const row = saved.rows[0];
      if (!row) throw new Error(`no saved position for relay ${this.name}`);
      const position: Position = {
        base: parseSnapshot(row.base),
        baseText: row.base,
        target: row.target,
        after: { txid: BigInt(row.after_txid), seq: BigInt(row.after_seq) },
      };
      this.#log(`relay ${this.name}: loaded position base=${row.base} target=${row.target ?? '-'} after=${row.after_txid}/${row.after_seq}`);
      this.#session = { client, position, savedAt: performance.now() };
      return this.#session;
    } catch (error) {
      await client.end().catch(() => undefined);
      throw error;
    }
  }

  async #drop(what: string, error: unknown): Promise<void> {
    this.#log(`relay ${this.name}: ${what} failed: ${describe(error)}; reconnecting`);
    await this.close();
  }

  #log(message: string): void {
    this.#options.log?.(message);
  }
}

export async function readEvents(db: Pool, ids: readonly string[]): Promise<OutboxEvent[]> {
  if (ids.length === 0) return [];
  const { rows } = await db.query<PollRow>(
    `SELECT NULL AS target, o.txid::text AS txid, o.seq::text AS seq, o.event_id, o.account_id, o.sub_account_id, o.kind,
            o.record_kind, o.record_id, o.record_version::text AS record_version, o.tombstone, o.event_type,
            o.schema_version, o.data, o.activity_id, o.created_at
       FROM outbox_events o WHERE o.event_id = ANY ($1::uuid[]) ORDER BY o.txid, o.seq`,
    [ids],
  );
  return rows.map(toEvent);
}

function toEvent(row: PollRow): OutboxEvent {
  const base = {
    eventId: row.event_id,
    accountId: row.account_id,
    subAccountId: row.sub_account_id,
    orderingKey: row.sub_account_id ?? row.account_id,
    activityId: row.activity_id,
    createdAt: row.created_at,
  };
  if (row.kind === 'change') {
    return {
      ...base,
      kind: 'change',
      recordKind: row.record_kind ?? '',
      recordId: row.record_id ?? '',
      version: Number(row.record_version),
      tombstone: row.tombstone,
    };
  }
  return {
    ...base,
    kind: 'business',
    type: row.event_type ?? '',
    schemaVersion: row.schema_version ?? 0,
    recordKind: row.record_kind,
    recordId: row.record_id,
    data: row.data ?? {},
  };
}

function describe(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}
