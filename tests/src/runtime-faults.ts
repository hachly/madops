// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { Harness } from './boot.ts';

export type RuntimeFault =
  | 'single-client'
  | 'lose-outbox'
  | 'lose-entry'
  | 'session-tenant'
  | 'forget-operations'
  | 'forget-events'
  | 'first-attempt'
  | 'operation-id-only'
  | 'operation-without-principal'
  | 'keep-failed-writes'
  | 'unlock-records'
  | 'allow-nested-reach'
  | 'unlock-domains'
  | 'ignore-unique-values';

interface PoolState {
  a: string | null;
  s: string | null;
  rowCount: number | null;
}

export async function pooledTenants(h: Harness): Promise<PoolState[]> {
  if (h.rust) return await h.rust.hook('runtime', 'pooled-tenants') as PoolState[];
  const clients = await Promise.all(Array.from({ length: 8 }, () => h.pools.app.connect()));
  try {
    return await Promise.all(clients.map(async (client) => {
      const { rows } = await client.query<{ a: string | null; s: string | null }>(
        `SELECT current_setting('tenancy.account_id', true) AS a, current_setting('tenancy.sub_account_ids', true) AS s`,
      );
      const rowCount = rows[0]?.a || rows[0]?.s ? null : (await client.query('SELECT 1 FROM notes LIMIT 1')).rowCount;
      return { a: rows[0]?.a ?? null, s: rows[0]?.s ?? null, rowCount };
    }));
  } finally {
    for (const client of clients) client.release();
  }
}
