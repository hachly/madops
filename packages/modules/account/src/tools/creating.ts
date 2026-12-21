// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { Pool } from 'pg';

export async function firstRunAccount(migrator: { query: Pool['query'] }): Promise<string | null> {
  const { rows } = await migrator.query<{ id: string }>("SELECT id::text FROM account_creations WHERE made_by = 'first-run' ORDER BY created_at LIMIT 1");
  return rows[0]?.id ?? null;
}
