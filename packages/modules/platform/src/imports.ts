// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { ImportJob, Source } from '@mados/roles';
import type { TenantContext } from '@mados/tools';
import type { Pool } from 'pg';

export const IMPORT_KIND = 'import';

export function createImportSource(options: { migrator: Pool }): Source<ImportJob> {
  return {
    async find(tenant: TenantContext) {
      if (tenant.principal.kind !== 'import' || !/^[0-9a-f-]{36}$/i.test(tenant.principal.id)) return null;
      const { rows } = await options.migrator.query<{ sub_account_id: string | null; status: unknown }>(
        `SELECT sub_account_id, data->'status' AS status FROM platform_objects WHERE account_id = $1 AND id = $2::uuid AND kind = $3 AND deleted_at IS NULL`,
        [tenant.accountId, tenant.principal.id, IMPORT_KIND],
      );
      const row = rows[0];
      if (!row?.sub_account_id) return null;
      return { subAccountId: row.sub_account_id, running: row.status === 'running', permissionVersion: 1 };
    },
  };
}
