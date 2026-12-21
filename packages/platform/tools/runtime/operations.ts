// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { createHash } from 'node:crypto';
import type { TenantContext } from '../src/shared-shapes.ts';
import { canonicalJson, sameValue } from '@mados/shared';

export interface OperationKey {
  accountId: string;
  subAccountId: string | null;
  principalKind: string;
  principalId: string;
  operationId: string;
}

export function operationKey(tenant: TenantContext, operationId: string): OperationKey {
  return {
    accountId: tenant.accountId,
    subAccountId: tenant.subAccountId,
    principalKind: tenant.principal.kind,
    principalId: tenant.principal.id,
    operationId,
  };
}

export function operationToken(tenant: TenantContext, operationId: string): string {
  const key = operationKey(tenant, operationId);
  return `madops/${sha256(canonicalJson([key.accountId, key.subAccountId, key.principalKind, key.principalId, key.operationId]))}`;
}

export { canonicalJson, sameValue };

export function hashInput(tool: string, input: unknown): string {
  return sha256(`${tool}\n${canonicalJson(input)}`);
}

function sha256(text: string): string {
  return createHash('sha256').update(text).digest('hex');
}
