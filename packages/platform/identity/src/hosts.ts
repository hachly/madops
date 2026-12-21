// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { isUuid } from '@mados/shared';

interface Queryable {
  query<R extends object>(text: string, values?: unknown[]): Promise<{ rows: R[] }>;
}

const HOST = /^[a-z0-9]([a-z0-9-]*[a-z0-9])?(\.[a-z0-9]([a-z0-9-]*[a-z0-9])?)*(:[0-9]{1,5})?$/;

export interface BrandHost {
  accountId: string;
  brandId: string;
  host: string;
  kind: 'app' | 'portal';
  subAccountId?: string;
  clients?: readonly { surface: 'web' | 'cli' | 'portal'; clientId: string; audience: string }[];
}

export async function provisionBrandHost(migrator: Queryable, brandHost: BrandHost): Promise<void> {
  const { accountId, brandId, host, kind } = brandHost;
  const subAccountId = brandHost.subAccountId ?? null;
  if (!isUuid(accountId) || !isUuid(brandId)) throw new Error('a Brand host names its Account and Brand by id');
  if (subAccountId !== null && (!isUuid(subAccountId) || kind !== 'portal')) throw new Error("only a portal's own domain names its Sub-account, by id");
  if (!HOST.test(host)) throw new Error(`"${host}" is not a host name in lower case`);
  if (kind !== 'app' && kind !== 'portal') throw new Error('a Brand host is an app host or a portal host');
  for (const client of brandHost.clients ?? []) {
    if ((client.surface === 'portal') !== (kind === 'portal')) throw new Error(`a ${kind} host has no ${client.surface} client`);
  }
  const clients = JSON.stringify((brandHost.clients ?? []).map((c) => ({ surface: c.surface, client_id: c.clientId, audience: c.audience })));
  await migrator.query(
    `WITH taken AS (
       SELECT 1 FROM identity.hosts WHERE host = $3 AND removed_at IS NULL AND (account_id, brand_id) IS DISTINCT FROM ($1::uuid, $2::uuid)
     ), upsert AS (
       INSERT INTO identity.hosts (account_id, brand_id, host, kind, sub_account_id)
       SELECT $1::uuid, $2::uuid, $3, $4, $6::uuid WHERE NOT EXISTS (SELECT 1 FROM taken)
       ON CONFLICT (account_id, brand_id, host) DO UPDATE SET kind = EXCLUDED.kind, sub_account_id = EXCLUDED.sub_account_id, removed_at = NULL
       RETURNING host
     )
     INSERT INTO identity.clients (account_id, brand_id, host, surface, client_id, audience)
     SELECT $1::uuid, $2::uuid, u.host, c.surface, c.client_id, c.audience
     FROM upsert u, jsonb_to_recordset($5::jsonb) AS c(surface text, client_id text, audience text)
     ON CONFLICT (account_id, brand_id, host, surface) WHERE surface <> 'app' DO UPDATE SET client_id = EXCLUDED.client_id, audience = EXCLUDED.audience`,
    [accountId, brandId, host, kind, clients, subAccountId],
  );
  const { rows } = await migrator.query<{ ok: boolean }>(
    'SELECT EXISTS (SELECT 1 FROM identity.hosts WHERE account_id = $1::uuid AND brand_id = $2::uuid AND host = $3 AND removed_at IS NULL) AS ok',
    [accountId, brandId, host],
  );
  if (rows[0]?.ok !== true) throw new Error(`${host} already answers for another Brand`);
}

export async function retireBrandHost(migrator: Queryable, brandHost: Pick<BrandHost, 'accountId' | 'brandId' | 'host'>): Promise<boolean> {
  const { accountId, brandId, host } = brandHost;
  if (!isUuid(accountId) || !isUuid(brandId)) return false;
  const { rows } = await migrator.query<{ host: string }>(
    `WITH gone AS (DELETE FROM identity.clients WHERE account_id = $1::uuid AND brand_id = $2::uuid AND host = $3),
          assistants AS (DELETE FROM identity.mcp_clients WHERE account_id = $1::uuid AND host = $3)
     UPDATE identity.hosts SET removed_at = now()
     WHERE account_id = $1::uuid AND brand_id = $2::uuid AND host = $3 AND removed_at IS NULL RETURNING host`,
    [accountId, brandId, host],
  );
  return rows.length > 0;
}
