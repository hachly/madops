// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { JsonObject } from '@mados/outbox';
import type { ClientBase } from 'pg';
import * as z from 'zod';
import { BoundedInstant } from '@mados/shared/local-time';

export const APPROVAL_TTL_MS = 7 * 24 * 60 * 60 * 1000;

export const APPROVAL_KIND = 'approval';
export const APPROVAL_WORK_KIND = 'approval-work';

export const STATUSES = ['waiting', 'approved', 'rejected', 'used', 'expired', 'withdrawn'] as const;
export type Status = (typeof STATUSES)[number];

export const Approval = z.object({
  id: z.uuid(),
  status: z.enum(STATUSES),
  tool: z.string(),
  count: z.number().int().nullable(),
  subAccountId: z.uuid().nullable(),
  requestedBy: z.object({ kind: z.string(), id: z.string() }),
  onBehalfOf: z.string().nullable(),
  through: z.string().nullable(),
  input: z.unknown(),
  inputHidden: z.boolean(),
  summary: z.string(),
  reason: z.string(),
  amount: z.object({ amountMicros: z.number().int(), currency: z.string(), description: z.string() }).nullable(),
  covers: z
    .object({
      tool: z.string(),
      amount: z.object({ amountMicros: z.number().int(), currency: z.string(), description: z.string() }).nullable(),
    })
    .nullable(),
  createdAt: BoundedInstant,
  expiresAt: BoundedInstant,
  decidedBy: z.string().nullable(),
  decidedAt: BoundedInstant.nullable(),
  decisionReason: z.string().nullable(),
  usedAt: BoundedInstant.nullable(),
  selection: z
    .object({
      action: z.string().nullable(),
      count: z.number().int(),
      records: z.array(z.object({ id: z.uuid(), kind: z.string(), name: z.string() })),
    })
    .nullable()
    .optional(),
});
export type Approval = z.infer<typeof Approval>;

export interface ApprovalRow {
  account_id: string;
  sub_account_id: string | null;
  id: string;
  principal_kind: string;
  principal_id: string;
  on_behalf_of: string | null;
  through: string | null;
  surface: string;
  tool: string;
  module: string;
  action: string;
  action_class: string;
  input: unknown;
  input_hash: string;
  sensitive: boolean;
  record_count: number | null;
  amount_micros: string | null;
  currency: string | null;
  cost_description: string | null;
  covers: { tool: string; costEstimate: { amountMicros: number; currency: string; description: string } | null } | null;
  reason: string;
  status: 'waiting' | 'approved' | 'rejected' | 'used' | 'withdrawn';
  created_at: Date;
  expires_at: Date;
  decided_by: string | null;
  decided_at: Date | null;
  decision_reason: string | null;
  used_at: Date | null;
  used_by_operation: string | null;
  rights: { module: string; action: string }[];
  version: string;
}

export const COLUMNS = `account_id, sub_account_id, id, principal_kind, principal_id, on_behalf_of, through, surface, tool, module, action,
  action_class, input, input_hash, sensitive, record_count, amount_micros, currency, cost_description, covers, reason, status,
  created_at, expires_at, decided_by, decided_at, decision_reason, used_at, used_by_operation, rights, version`;

export function statusOf(row: ApprovalRow, now: number): Status {
  if ((row.status === 'waiting' || row.status === 'approved') && row.expires_at.getTime() <= now) return 'expired';
  return row.status;
}

export function summaryOf(tool: string, count: number | null): string {
  const words = tool.split('.').join(' ').replace(/-/g, ' ');
  return `Call ${tool} (${words})${count === null ? '' : ` on ${count} ${count === 1 ? 'Record' : 'Records'}`}.`;
}

export function toApproval(row: ApprovalRow, now: number): Approval {
  return {
    id: row.id,
    status: statusOf(row, now),
    tool: row.tool,
    count: row.record_count,
    subAccountId: row.sub_account_id,
    requestedBy: { kind: row.principal_kind, id: row.principal_id },
    onBehalfOf: row.on_behalf_of,
    through: row.through,
    input: row.input,
    inputHidden: false,
    summary: summaryOf(row.tool, row.record_count),
    reason: row.reason,
    amount:
      row.amount_micros === null || row.currency === null
        ? null
        : { amountMicros: Number(row.amount_micros), currency: row.currency, description: row.cost_description ?? '' },
    covers: row.covers === null ? null : { tool: row.covers.tool, amount: row.covers.costEstimate },
    createdAt: row.created_at.toISOString(),
    expiresAt: row.expires_at.toISOString(),
    decidedBy: row.decided_by,
    decidedAt: row.decided_at?.toISOString() ?? null,
    decisionReason: row.decision_reason,
    usedAt: row.used_at?.toISOString() ?? null,
  };
}

export function asRecord(row: ApprovalRow): JsonObject {
  return JSON.parse(JSON.stringify(toApproval(row, row.created_at.getTime()))) as JsonObject;
}

const UUID = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;

export async function findApproval(db: ClientBase, accountId: string, id: string, lock: boolean): Promise<ApprovalRow | null> {
  if (!UUID.test(id)) return null;
  const { rows } = await db.query<ApprovalRow>(
    `SELECT ${COLUMNS} FROM approvals WHERE account_id = $1 AND id = $2${lock ? ' FOR UPDATE' : ''}`,
    [accountId, id],
  );
  return rows[0] ?? null;
}
