// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { refreshChains } from './chains.ts';
import type { Pool } from 'pg';
import type { OidcProvider } from '../provider.ts';
import { zitadelClient, type ZitadelClient, type ZitadelOptions } from './client.ts';
import { zitadelAppClients, type AppClientSecrets, type ZitadelAppClients } from './apps.ts';
import { zitadelInstances, type Instances } from './instances.ts';
import { zitadelKeys } from './keys.ts';
import { signInPassThrough, type AppAudit, type ReuseLine, type SignInPassThrough } from './passthrough.ts';
import { zitadelMemberPasswords, zitadelPasswords, type OutsideRead, type ZitadelMemberPasswords, type ZitadelPasswordOptions, type ZitadelSignIn } from './passwords.ts';
import { mcpClients, type McpClients } from './mcp-clients.ts';

export interface ZitadelSignInService {
  client: ZitadelClient;
  keys: OidcProvider;
  hosts: Instances;
  passwords: ZitadelSignIn;
  members: ZitadelMemberPasswords;
  apps: ZitadelAppClients | null;
  mcp: McpClients | null;
  passThrough: SignInPassThrough;
}

const LOCK_WAIT = '60s';

export function zitadelSignIn(options: ZitadelOptions & { pool: Pool; outside?: OutsideRead; floorMs?: number; sealKey?: Buffer; appSecrets?: AppClientSecrets; social?: ZitadelPasswordOptions['social']; onAudit?: (line: AppAudit) => void; onReuse?: (line: ReuseLine) => void; now?: () => number }): ZitadelSignInService {
  const client = zitadelClient(options);
  const { pool } = options;
  const lock = async <T>(key: string, fn: () => Promise<T>): Promise<T> => {
    const held = await pool.connect();
    let broken: Error | undefined;
    const breaks = (error: unknown) => {
      broken = error instanceof Error ? error : new Error(String(error));
    };
    try {
      await held.query(`SET lock_timeout = '${LOCK_WAIT}'`);
      await held.query('SELECT pg_advisory_lock(hashtextextended($1, 0))', [key]);
      try {
        return await fn();
      } finally {
        await held.query('SELECT pg_advisory_unlock(hashtextextended($1, 0))', [key]).catch(breaks);
      }
    } finally {
      if (broken === undefined) await held.query('RESET lock_timeout').catch(breaks);
      held.release(broken);
    }
  };
  const hosts = zitadelInstances(client, { lock });
  const brandOf = async (host: string) => {
    const { rows } = await pool.query<{ account_id: string; kind: string }>('SELECT account_id, kind FROM identity.host_brand($1)', [host]);
    return rows[0] ?? null;
  };
  const passwords = zitadelPasswords({
    zitadel: client,
    instances: hosts,
    async place(host) {
      const found = await brandOf(host);
      return found === null ? null : { accountId: found.account_id, kind: found.kind === 'portal' ? 'portal' : 'app' };
    },
    ...(options.outside ? { outside: options.outside } : {}),
    ...(options.floorMs === undefined ? {} : { floorMs: options.floorMs }),
    ...(options.sealKey === undefined ? {} : { sealKey: options.sealKey }),
    ...(options.social === undefined ? {} : { social: options.social }),
    lock,
  });
  const members = zitadelMemberPasswords({
    zitadel: client,
    instances: hosts,
    async portalClient(accountId, brandId, clientId) {
      const { rows } = await pool.query<{ ok: boolean }>(
        `SELECT EXISTS (
           SELECT 1 FROM identity.clients c JOIN identity.hosts h ON h.account_id = c.account_id AND h.brand_id = c.brand_id AND h.host = c.host
            WHERE c.account_id = $1::uuid AND c.brand_id = $2::uuid AND c.client_id = $3 AND c.surface = 'portal' AND h.kind = 'portal' AND h.removed_at IS NULL) AS ok`,
        [accountId, brandId, clientId],
      );
      return rows[0]?.ok === true;
    },
    ...(options.floorMs === undefined ? {} : { floorMs: options.floorMs }),
  });
  const apps = options.appSecrets ? zitadelAppClients({ zitadel: client, instances: hosts, pool, secrets: options.appSecrets }) : null;
  const mcp = options.sealKey === undefined ? null : mcpClients({ pool, instances: hosts, sealKey: options.sealKey, ...(options.outside ? { outside: options.outside } : {}) });
  const passThrough = signInPassThrough({
    url: options.url,
    activeHost: async (host) => (await brandOf(host)) !== null,
    ...(apps ? { apps } : {}),
    ...(mcp ? { mcp } : {}),
    async firstParty(host, clientId) {
      const { rowCount } = await pool.query('SELECT 1 FROM identity.host_client($1, $2)', [host, clientId]);
      return (rowCount ?? 0) > 0;
    },
    ...(options.onAudit ? { onAudit: options.onAudit } : {}),
    ...(options.onReuse ? { onReuse: options.onReuse } : {}),
    ...(options.sealKey === undefined ? {} : { chains: refreshChains({ pool, sealKey: options.sealKey, ...(options.now === undefined ? {} : { now: options.now }) }) }),
  });
  return { client, keys: zitadelKeys(options.url), hosts, passwords, members, apps, mcp, passThrough };
}
export { signInPassThrough, type AppAudit, type SignInPassThrough } from './passthrough.ts';
export { type OutsideRead } from './passwords.ts';
