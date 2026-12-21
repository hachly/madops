// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { AsyncLocalStorage } from 'node:async_hooks';
import { isPrincipalKind, isUuid, type TenantContext } from '@mados/shared';
import { sql } from 'drizzle-orm';
import { drizzle, type NodePgDatabase } from 'drizzle-orm/node-postgres';
import type pg from 'pg';
import { schema } from './schema.ts';

type Schema = typeof schema;
export type TenantTransaction = Parameters<Parameters<NodePgDatabase<Schema>['transaction']>[0]>[0];

export class TenantAccessError extends Error {
  override name = 'TenantAccessError';
}

export class NestedTransactionError extends Error {
  override name = 'NestedTransactionError';
}

export interface TenantDatabaseOptions {
  nested?: 'throw' | 'report';
  onNested?: (error: NestedTransactionError) => void;
  listed?: (stack: string) => boolean;
}

export const NESTED_ON_PURPOSE: Readonly<Record<string, string>> = {};
export type NestedOnPurpose = string;

const holding = new AsyncLocalStorage<readonly { pool: pg.Pool; held: boolean }[]>();
const onPurpose = new AsyncLocalStorage<NestedOnPurpose | undefined>();
const reported = new Set<string>();

export function apart<T>(work: () => T): T {
  return holding.exit(work);
}

export function nestedOnPurpose<T>(why: NestedOnPurpose, work: () => T): T {
  return onPurpose.run(why, work);
}

function holdingOne<T>(pool: pg.Pool, options: TenantDatabaseOptions, work: () => Promise<T>): Promise<T> {
  const held = (holding.getStore() ?? []).filter((mark) => mark.held);
  if (held.some((mark) => mark.pool === pool)) {
    const asked = onPurpose.getStore();
    const why = asked !== undefined && Object.hasOwn(NESTED_ON_PURPOSE, asked) ? asked : undefined;
    const limit = Error.stackTraceLimit;
    Error.stackTraceLimit = 50;
    const error = new NestedTransactionError(
      why === undefined
        ? 'A transaction was opened on a pool while this code holds one of its connections: once as many callers do it at once as the pool has connections, they wait for ever. Finish the first, work outside it (context.outside), use a pool of its own, or start work the call never waits for apart().'
        : `A transaction was opened on a pool while this code holds one of its connections, on purpose (${why}).`,
    );
    Error.stackTraceLimit = limit;
    if (why === undefined && (options.nested ?? 'throw') === 'throw' && options.listed?.(error.stack ?? '') !== true) return Promise.reject(error);
    const where = error.stack?.split('\n').slice(2, 8).join('\n') ?? '';
    if (!reported.has(where)) {
      reported.add(where);
      (options.onNested ?? ((e: NestedTransactionError) => console.error(e)))(error);
    }
  }
  const mark = { pool, held: true };
  return onPurpose.run(undefined, () => holding.run([...held, mark], work)).finally(() => {
    mark.held = false;
  });
}

export interface TenantDatabase {
  withTenant<T>(ctx: TenantContext, fn: (tx: TenantTransaction) => Promise<T>): Promise<T>;
  withTenantClient<T>(ctx: TenantContext & TransactionOptions, fn: (client: pg.PoolClient) => Promise<T>): Promise<T>;
}

export interface TransactionOptions {
  snapshot?: true;
  requestHost?: string | undefined;
}

const ENTER = 'SELECT tenancy.enter($1::uuid, $2::uuid, $3, $4, $5, $6::uuid)';

function enterParams(ctx: TenantContext): unknown[] {
  return [ctx.accountId, ctx.subAccountId, ctx.principal.kind, ctx.principal.id, ctx.principal.onBehalfOf ?? null, ctx.brandId ?? null];
}

function refusal(err: unknown): unknown {
  const refused = postgresError(err);
  return refused?.code === '42501' ? new TenantAccessError(refused.message, { cause: err }) : err;
}

export function createTenantDatabase(pool: pg.Pool, options: TenantDatabaseOptions = {}): TenantDatabase {
  const connections = new WeakMap<pg.PoolClient, NodePgDatabase<Schema>>();
  if (!pool.listeners('error').includes(ignoreDroppedIdleClient)) pool.on('error', ignoreDroppedIdleClient);
  return {
    withTenant(ctx, fn) {
      return holdingOne(pool, options, () => withTenantOn(ctx, fn));
    },
    withTenantClient(ctx, fn) {
      return holdingOne(pool, options, () => withTenantClientOn(ctx, fn));
    },
  };

  async function withTenantOn<T>(ctx: TenantContext, fn: (tx: TenantTransaction) => Promise<T>): Promise<T> {
    checkContext(ctx);
    let broken = false;
    const dropped = (): void => {
      broken = true;
    };
    const client = await borrow(pool, dropped);
    try {
      let connection = connections.get(client);
      if (!connection) connections.set(client, (connection = drizzle(client, { schema })));
      return await connection.transaction(async (tx) => {
        try {
          await tx.execute(
            sql`SELECT tenancy.enter(${ctx.accountId}::uuid, ${ctx.subAccountId}::uuid, ${ctx.principal.kind}, ${ctx.principal.id}, ${ctx.principal.onBehalfOf ?? null}, ${ctx.brandId ?? null}::uuid)`,
          );
        } catch (err) {
          throw refusal(err);
        }
        return fn(tx);
      });
    } finally {
      client.off('error', dropped);
      client.release(broken);
    }
  }

  async function withTenantClientOn<T>(ctx: TenantContext & TransactionOptions, fn: (client: pg.PoolClient) => Promise<T>): Promise<T> {
    checkContext(ctx);
    let broken = false;
    const dropped = (): void => {
      broken = true;
    };
    const client = await borrow(pool, dropped);
    try {
      try {
        await client.query(ctx.snapshot === true ? 'BEGIN ISOLATION LEVEL REPEATABLE READ' : 'BEGIN');
      } catch (err) {
        broken = true;
        throw err;
      }
      let out: Awaited<ReturnType<typeof fn>>;
      try {
        try {
          const values = enterParams(ctx);
          if (ctx.requestHost === undefined) {
            await client.query({ name: 'tenant.enter.1', text: ENTER, values });
          } else {
            await client.query({
              name: 'tenant.enter_request.1',
              text: `${ENTER}, set_config('mados.request_host', $7, true)`,
              values: [...values, ctx.requestHost],
            });
          }
        } catch (err) {
          throw refusal(err);
        }
        out = await fn(client);
      } catch (err) {
        try {
          await client.query('ROLLBACK');
        } catch {
          broken = true;
        }
        throw err;
      }
      try {
        await client.query('COMMIT');
      } catch (err) {
        broken = true;
        throw err;
      }
      return out;
    } finally {
      client.off('error', dropped);
      client.release(broken);
    }
  }
}

function ignoreDroppedIdleClient(): void {
}


function borrow(pool: pg.Pool, onError: () => void): Promise<pg.PoolClient> {
  return new Promise((resolve, reject) => {
    pool.connect((err, client) => {
      if (err || !client) {
        reject(err ?? new Error('the pool handed over no client'));
        return;
      }
      client.on('error', onError);
      resolve(client);
    });
  });
}

function checkContext(ctx: TenantContext): void {
  if (!isUuid(ctx.accountId)) throw new TenantAccessError(`accountId must be a UUID, got ${String(ctx.accountId)}`);
  if (ctx.subAccountId !== null && !isUuid(ctx.subAccountId)) {
    throw new TenantAccessError(`subAccountId must be a UUID or null, got ${String(ctx.subAccountId)}`);
  }
  if (ctx.brandId !== undefined && !isUuid(ctx.brandId)) throw new TenantAccessError(`brandId must be a UUID, got ${String(ctx.brandId)}`);
  if (!isPrincipalKind(ctx.principal.kind)) {
    throw new TenantAccessError(`unknown principal kind ${String(ctx.principal.kind)}`);
  }
  if (typeof ctx.principal.id !== 'string' || ctx.principal.id === '') {
    throw new TenantAccessError('a principal needs an id');
  }
}

export function postgresError(err: unknown): { code: string; message: string } | null {
  for (let e: unknown = err, depth = 0; e && depth < 5; e = (e as { cause?: unknown }).cause, depth++) {
    const { code, message } = e as { code?: unknown; message?: unknown };
    if (typeof code === 'string' && /^[0-9A-Z]{5}$/.test(code) && typeof message === 'string') return { code, message };
  }
  return null;
}
