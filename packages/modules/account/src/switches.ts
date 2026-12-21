// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { ModuleSwitches } from '@mados/roles';
import type { Pool } from 'pg';
import { MODULES } from './shapes.ts';

type Queryable = Pick<Pool, 'query'>;

type Switches = Record<string, { on?: boolean; setBy?: string } | undefined>;

export function createModuleSwitches(db: Queryable): ModuleSwitches {
  return {
    async off(tenant) {
      if (tenant.subAccountId === null) return [];
      return (await offIn(db, tenant.accountId, [tenant.subAccountId])).get(tenant.subAccountId) ?? [];
    },
    offAcross: (accountId, subAccountIds) => offIn(db, accountId, subAccountIds),
  };
}

async function offIn(db: Queryable, accountId: string, subAccountIds: readonly string[]): Promise<Map<string, readonly string[]>> {
  const out = new Map<string, readonly string[]>();
  if (subAccountIds.length === 0) return out;
  const { rows } = await db.query<{ id: string; features: Switches | null; modules: string[] | null }>({
    name: 'account.modules_off.1',
    text: `SELECT ids.id::text AS id,
            (SELECT c.features FROM client_settings c WHERE c.account_id = $1 AND c.sub_account_id = ids.id) AS features,
            (SELECT p.modules FROM plan_subscriptions s JOIN client_plans p ON p.account_id = s.account_id AND p.id = s.client_plan_id
              WHERE s.account_id = $1 AND s.sub_account_id = ids.id AND s.status <> 'ended' ORDER BY s.created_at DESC LIMIT 1) AS modules
     FROM unnest($2::uuid[]) AS ids(id)`,
    values: [accountId, [...new Set(subAccountIds)]],
  });
  for (const row of rows) {
    const features = row.features ?? {};
    const plan = row.modules ?? [];
    out.set(
      row.id,
      MODULES.filter((module) => {
        const own = features[module];
        if (own?.setBy === 'account') return own.on === false;
        if (plan.length > 0) return !plan.includes(module);
        return own?.on === false;
      }),
    );
  }
  return out;
}
