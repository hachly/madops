// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { Source, WorkflowIdentity } from '@mados/roles';

const PLAN_PRINCIPAL = /^client-plan:([0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12})$/i;

interface Queryable {
  query<R extends object>(text: string, values?: unknown[]): Promise<{ rows: R[] }>;
}

export function createPlanPrincipals(db: Queryable): Source<WorkflowIdentity> {
  return {
    async find(tenant) {
      const match = tenant.principal.kind === 'workflow' ? PLAN_PRINCIPAL.exec(tenant.principal.id) : null;
      if (!match?.[1]) return null;
      const { rows } = await db.query<{ built_in: 'owner' | 'admin' | 'user' | null; role_id: string | null }>(
        'SELECT set_up_built_in AS built_in, set_up_role_id::text AS role_id FROM client_plans WHERE account_id = $1 AND id = $2',
        [tenant.accountId, match[1]],
      );
      const row = rows[0];
      if (!row) return null;
      const publisherRole = row.built_in !== null ? { builtIn: row.built_in } : row.role_id !== null ? { roleId: row.role_id } : null;
      return publisherRole === null ? null : { publisherRole, subAccountId: tenant.subAccountId };
    },
  };
}
