// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { ClientBase, Pool } from 'pg';

export interface SweepOptions {
  now?: number;
  batchSize?: number;
}

export async function sweepOperations(db: Pool | ClientBase, options: SweepOptions = {}): Promise<number> {
  const now = options.now ?? null;
  const batchSize = options.batchSize ?? 1000;
  let total = 0;
  for (;;) {
    const deleted = await db.query<{ n: string }>(
      `WITH gone AS (
         DELETE FROM tool_operations WHERE ctid IN (
           SELECT ctid FROM tool_operations WHERE expires_at < coalesce(to_timestamp($1::float8 / 1000), now()) LIMIT $2)
         RETURNING result),
       sealed AS (
         DELETE FROM secrets.secrets WHERE purpose = 'tools.shown-once'
           AND id IN (SELECT (result->>'$shownOnce')::uuid FROM gone WHERE jsonb_typeof(result) = 'object' AND result ? '$shownOnce'))
       SELECT count(*)::text AS n FROM gone`,
      [now, batchSize],
    );
    const count = Number(deleted.rows[0]?.n ?? 0);
    total += count;
    if (count < batchSize) return total;
  }
}
