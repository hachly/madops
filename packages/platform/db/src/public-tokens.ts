// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

interface Queryable {
  query<R extends object>(text: string, values?: unknown[]): Promise<{ rows: R[] }>;
}

export const PUBLIC_TOKEN_KIND = /^[a-z][a-z0-9-]*(\.[a-z0-9-]+)+$/;

export async function addPublicToken(db: Queryable, token: { kind: string; value?: string; expiresAt?: Date | undefined; uuid?: boolean }): Promise<string> {
  if (!PUBLIC_TOKEN_KIND.test(token.kind)) throw new Error(`a public token's kind is "<module>.<what>", got ${JSON.stringify(token.kind)}`);
  const { rows } = await db.query<{ token: string }>('SELECT tenancy.public_token_add($1, $2, $3, $4) AS token', [
    token.kind,
    token.value ?? null,
    token.expiresAt ?? null,
    token.uuid === true,
  ]);
  const given = rows[0]?.token;
  if (given === undefined) throw new Error('the database gave out no public token');
  return given;
}

export async function removePublicToken(db: Queryable, token: { kind: string; value: string }): Promise<boolean> {
  const { rows } = await db.query<{ found: boolean }>('SELECT tenancy.public_token_remove($1, $2) AS found', [token.kind, token.value]);
  return rows[0]?.found === true;
}
