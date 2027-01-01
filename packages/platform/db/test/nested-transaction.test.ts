// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import type pg from 'pg';
import type { TenantContext } from '@mados/shared';
import { NESTED_ON_PURPOSE, NestedTransactionError, apart, createTenantDatabase, nestedOnPurpose } from '../src/index.ts';
import { appPool, asUser, makeWorld, migratorPool } from './world.ts';

let migrator: pg.Pool;
let pool: pg.Pool;
let side: pg.Pool;
let ctx: TenantContext;

beforeAll(async () => {
  migrator = migratorPool();
  const w = await makeWorld(migrator);
  ctx = asUser(w.harbor, w.acme, w.sam);
  pool = appPool(4);
  side = appPool(2);
}, 60_000);
afterAll(async () => {
  await Promise.all([pool?.end(), side?.end(), migrator?.end()]);
});

const outcome = (inner: Promise<unknown>): Promise<string> => inner.then(() => 'opened', (error: unknown) => (error instanceof NestedTransactionError ? 'refused' : String(error)));

const one = (client: pg.PoolClient) => client.query('SELECT 1 AS one').then((r) => r.rows[0] as { one: number });

describe('a transaction inside another on the same pool', () => {
  it('is refused at once with NestedTransactionError, and the outer one still commits', async () => {
    const db = createTenantDatabase(pool, { onNested: () => undefined });
    const seen: string[] = [];
    const outer = await db.withTenantClient(ctx, async (client) => {
      seen.push(await outcome(db.withTenantClient(ctx, one)));
      seen.push(await outcome(db.withTenant(ctx, () => Promise.resolve('inner'))));
      return one(client);
    });
    expect([seen, outer.one]).toEqual([['refused', 'refused'], 1]);
  }, 30_000);

  it('opens apart(), on a pool of its own, or once the first is finished', async () => {
    const db = createTenantDatabase(pool, { onNested: () => undefined });
    const ownPool = createTenantDatabase(side);
    const seen = await db.withTenantClient(ctx, async () => [
      await outcome(apart(() => db.withTenantClient(ctx, one))),
      await outcome(ownPool.withTenantClient(ctx, one)),
    ]);
    seen.push(await outcome(db.withTenantClient(ctx, one)));
    expect(seen).toEqual(['opened', 'opened', 'opened']);
  }, 30_000);

  it('a reason NESTED_ON_PURPOSE does not list lets nothing through: a Live AI agent turn, once listed, is refused', async () => {
    const told: string[] = [];
    const db = createTenantDatabase(pool, { onNested: (error) => told.push(error.message) });
    const seen = await db.withTenantClient(ctx, async () => nestedOnPurpose('live-ai-agent-turn', () => outcome(db.withTenantClient(ctx, one))));
    expect([seen, told], 'refused, and nothing let through to tell about').toEqual(['refused', []]);
  }, 30_000);

  it('opens for a reason listed in NESTED_ON_PURPOSE (a fixture reason), and a transaction inside that one is held to the rule again', async () => {
    const reason = 'nested-transaction-test-fixture';
    const list = NESTED_ON_PURPOSE as Record<string, string>;
    list[reason] = 'A fixture reason this test lists while it runs; the server lists none.';
    try {
      const told: string[] = [];
      const db = createTenantDatabase(pool, { onNested: (error) => told.push(error.message) });
      const seen = await db.withTenantClient(ctx, async () =>
        nestedOnPurpose(reason, async () => {
          let deeper = 'not tried';
          const first = await outcome(
            db.withTenantClient(ctx, async () => {
              deeper = await outcome(db.withTenantClient(ctx, one));
            }),
          );
          return [first, deeper];
        }),
      );
      expect(seen, 'the listed reason opens; one more inside it is refused').toEqual(['opened', 'refused']);
      expect(told.some((m) => m.includes(reason)), 'and the guard tells why it let it through').toBe(true);
    } finally {
      delete list[reason];
    }
  }, 30_000);
});
