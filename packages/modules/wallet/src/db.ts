// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { setTimeout as sleep } from 'node:timers/promises';
import pg from 'pg';

export type Pool = pg.Pool;
export type Client = pg.PoolClient;
export type Row = Record<string, unknown>;

export type LockKind = 'operation' | 'account' | 'slice' | 'sub_wallet';
const RANK: Record<LockKind, number> = { operation: 0, account: 1, slice: 2, sub_wallet: 3 };

export class LockOrderError extends Error {
  override name = 'LockOrderError';
}

const RETRYABLE = new Set(['40P01', '40001', '55P03']);

const LOCK_TIMEOUT = '5s';

export function sqlState(e: unknown): string | undefined {
  if (typeof e === 'object' && e !== null && 'code' in e) {
    const code = e.code;
    return typeof code === 'string' ? code : undefined;
  }
  return undefined;
}

export class RetryableAbort extends Error {
  readonly code = '40001';
}

export class Tx {
  readonly client: Client;
  readonly pool: Pool | undefined;
  private last: { rank: number; key: string } | null = null;
  private readonly held = new Set<string>();

  constructor(client: Client, pool?: Pool) {
    this.client = client;
    this.pool = pool;
  }

  async q<T extends Row = Row>(text: string, values: unknown[] = []): Promise<T[]> {
    const r = await this.client.query<T>(text, values);
    return r.rows;
  }

  async one<T extends Row = Row>(text: string, values: unknown[] = []): Promise<T> {
    const rows = await this.q<T>(text, values);
    const first = rows[0];
    if (!first) throw new Error(`expected a row from: ${text.slice(0, 80)}`);
    return first;
  }

  touch(kind: LockKind, key: string): void {
    const rank = RANK[kind];
    const id = `${rank}:${key}`;
    if (this.held.has(id)) return;
    const l = this.last;
    if (l && (rank < l.rank || (rank === l.rank && key <= l.key))) {
      throw new LockOrderError(`lock order broken: ${kind} ${key} after rank ${l.rank} ${l.key}`);
    }
    this.held.add(id);
    this.last = { rank, key };
  }

  holds(kind: LockKind, key: string): boolean {
    return this.held.has(`${RANK[kind]}:${key}`);
  }
}

export type TxOptions = { maxAttempts?: number; onAttempt?: (attempt: number) => void };

const guarded = new WeakSet<Client>();
const lost = new WeakSet<Client>();
function guard(client: Client): void {
  if (guarded.has(client)) return;
  guarded.add(client);
  client.on('error', () => {
    lost.add(client);
  });
}

export async function withTx<T>(pool: Pool, fn: (tx: Tx) => Promise<T>, o: TxOptions = {}): Promise<T> {
  const maxAttempts = o.maxAttempts ?? 20;
  for (let attempt = 1; ; attempt++) {
    o.onAttempt?.(attempt);
    const client = await pool.connect();
    guard(client);
    const tx = new Tx(client, pool);
    try {
      await client.query('BEGIN');
      await client.query(`SET LOCAL lock_timeout = '${LOCK_TIMEOUT}'`);
      const result = await fn(tx);
      await client.query('COMMIT');
      client.release();
      return result;
    } catch (e) {
      const state = sqlState(e);
      let broken = lost.has(client) || (state !== undefined && (state.startsWith('08') || state.startsWith('57P')));
      try {
        await client.query('ROLLBACK');
      } catch {
        broken = true;
      }
      client.release(broken ? true : undefined);
      if (state !== undefined && RETRYABLE.has(state) && attempt < maxAttempts) {
        await sleep(Math.random() * Math.min(50, 2 ** attempt));
        continue;
      }
      throw e;
    }
  }
}

export function poolOn(client: pg.ClientBase): Pool {
  const open: string[] = [];
  let made = 0;
  const run = async (text: unknown, values?: unknown): Promise<unknown> => {
    if (text === 'BEGIN') {
      const name = `wallet_tx_${++made}`;
      await client.query(`SAVEPOINT ${name}`);
      open.push(name);
      return { rows: [], rowCount: null };
    }
    if (text === 'COMMIT' || text === 'ROLLBACK') {
      const name = open.pop();
      if (name === undefined) throw new Error(`${text} with no Wallet transaction open on this connection`);
      if (text === 'ROLLBACK') await client.query(`ROLLBACK TO SAVEPOINT ${name}`);
      await client.query(`RELEASE SAVEPOINT ${name}`);
      return { rows: [], rowCount: null };
    }
    return client.query(text as string, values as unknown[] | undefined);
  };
  const connection = { query: run, release: () => undefined, on: () => connection };
  return { walletSavepoints: true, query: run, connect: () => Promise.resolve(connection) } as unknown as Pool;
}

export function makePool(connectionString: string, max = 10): Pool {
  const pool = new pg.Pool({ connectionString, max });
  pool.on('error', () => {
  });
  return pool;
}
