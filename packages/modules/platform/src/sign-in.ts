// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { Pool, PoolClient } from 'pg';

export async function staffRealm(client: Pool | PoolClient, accountId: string): Promise<boolean> {
  const { rows } = await client.query<{ staff: boolean | null }>('SELECT tenancy.install_account_id() = $1::uuid AS staff', [accountId]);
  return rows[0]?.staff === true;
}
