// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { Pool } from 'pg';

export async function eventPaymentAccount(migrator: Pool, provider: string, providerAccountId: string): Promise<string | null> {
  const { rows } = await migrator.query<{ id: string }>(
    'SELECT id::text FROM payments.accounts WHERE provider = $1 AND provider_account_id = $2 AND deleted_at IS NULL ORDER BY created_at DESC, id DESC LIMIT 1',
    [provider, providerAccountId],
  );
  return rows[0]?.id ?? null;
}
