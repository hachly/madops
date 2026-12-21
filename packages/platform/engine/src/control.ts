// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

interface Queryable {
  query<R extends object = Record<string, unknown>>(text: string, values?: unknown[]): Promise<{ rows: R[] }>;
}

export async function markGrantRevoked(tx: Queryable, grantId: string): Promise<number> {
  const { rows } = await tx.query<{ n: number }>('SELECT engine.grant_revoked($1) AS n', [grantId]);
  return rows[0]?.n ?? 0;
}
