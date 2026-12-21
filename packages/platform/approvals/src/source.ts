// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { TenantDatabase } from '@mados/db';
import type { ClientBase, Pool } from 'pg';
import { appendAction } from '@mados/outbox';
import { idsIn, type ApprovalSource, type ApprovalStatus } from '@mados/roles';
import { newId } from '@mados/shared';
import { ToolError, hashInput, toolLinkPath, type PermissionRequest } from '@mados/tools';
import { APPROVAL_KIND, APPROVAL_TTL_MS, APPROVAL_WORK_KIND, COLUMNS, asRecord, findApproval, statusOf, type ApprovalRow, type Status } from './approval.ts';

export interface ApprovalSourceOptions {
  db: Pick<TenantDatabase, 'withTenantClient'>;
  ttlMs?: number;
  url?: (approvalId: string) => string;
  linkKey?: string | Buffer;
  countOf?: (request: PermissionRequest) => number | null;
  now?: () => number;
}

export const WAITING_CAP = 20;

export const REQUEST_ACTION = 'approvals.request';

export function countFromInput(request: PermissionRequest): number | null {
  if (request.count !== undefined) return request.count;
  const input = request.input;
  if (input === null || typeof input !== 'object') return null;
  for (const key of ['ids', 'recordIds']) {
    const value = (input as Record<string, unknown>)[key];
    if (Array.isArray(value)) return value.length;
  }
  return null;
}

function amountCovers(row: ApprovalRow, cost: PermissionRequest['costEstimate']): boolean {
  if (row.amount_micros === null) return cost === null && row.currency === null;
  if (cost === null) return true;
  return row.currency === cost.currency && cost.amountMicros <= Number(row.amount_micros);
}

function sameAction(row: ApprovalRow, request: PermissionRequest): boolean {
  const { tenant, tool } = request;
  return (
    row.account_id === tenant.accountId &&
    row.sub_account_id === tenant.subAccountId &&
    row.principal_kind === tenant.principal.kind &&
    row.principal_id === tenant.principal.id &&
    row.on_behalf_of === (tenant.principal.onBehalfOf ?? null) &&
    row.through === (request.throughCode ?? null) &&
    row.tool === tool.name &&
    row.input_hash === hashInput(tool.name, request.input)
  );
}

const sameCall = (row: ApprovalRow, request: PermissionRequest): boolean => sameAction(row, request) && amountCovers(row, request.costEstimate);

export async function decisionOf(client: ClientBase | Pool, accountId: string, approvalId: string, now: number): Promise<{ status: Status; decidedBy: string | null; reason: string | null } | null> {
  const { rows } = await client.query<ApprovalRow & { decider: string | null }>(
    `SELECT ${COLUMNS}, (SELECT u.name FROM users u WHERE u.account_id = a.account_id AND u.id = a.decided_by) AS decider
       FROM approvals a WHERE a.account_id = $1 AND a.id = $2`,
    [accountId, approvalId],
  );
  const row = rows[0];
  return row ? { status: statusOf(row, now), decidedBy: row.decider, reason: row.decision_reason } : null;
}

export function createApprovalSource(options: ApprovalSourceOptions): ApprovalSource {
  const { db } = options;
  const ttl = options.ttlMs ?? APPROVAL_TTL_MS;
  const now = options.now ?? Date.now;
  const countOf = options.countOf ?? countFromInput;

  function inCall<T>(request: PermissionRequest, fn: (client: ClientBase) => Promise<T>): Promise<T> {
    return request.db ? fn(request.db) : db.withTenantClient(request.tenant, fn);
  }

  async function linkTo(client: ClientBase, key: string | Buffer, row: { id: string; sub_account_id: string | null; expires_at: Date }): Promise<string> {
    const { rows } = await client.query<{ host: string | null }>(`SELECT current_setting('mados.request_host', true) AS host`);
    const host = rows[0]?.host ?? '';
    const path = toolLinkPath(key, { tool: 'approvals.get', input: { id: row.id }, subAccountId: row.sub_account_id, expiresAt: new Date(row.expires_at).getTime() });
    return host ? `https://${host}${path}` : path;
  }

  return {
    async request(request, reason) {
      const { tenant, tool, costEstimate } = request;
      const inputHash = hashInput(tool.name, request.input);
      const at = now();
      const linkKey = options.url ? undefined : options.linkKey;
      const filed = await inCall(request, async (client): Promise<{ approvalId: string; url?: string }> => {
        const offered = async (row: { id: string; sub_account_id: string | null; expires_at: Date }) =>
          linkKey === undefined ? { approvalId: row.id } : { approvalId: row.id, url: await linkTo(client, linkKey, row) };
        const waiting = await client.query<{ id: string; sub_account_id: string | null; expires_at: Date }>(
          `SELECT id, sub_account_id, expires_at FROM approvals
           WHERE account_id = $1 AND sub_account_id IS NOT DISTINCT FROM $2 AND principal_kind = $3 AND principal_id = $4
             AND on_behalf_of IS NOT DISTINCT FROM $5 AND tool = $6 AND input_hash = $7
             AND amount_micros IS NOT DISTINCT FROM $8 AND currency IS NOT DISTINCT FROM $9
             AND status = 'waiting' AND expires_at > $10 AND through IS NOT DISTINCT FROM $11
           ORDER BY created_at DESC LIMIT 1`,
          [
            tenant.accountId,
            tenant.subAccountId,
            tenant.principal.kind,
            tenant.principal.id,
            tenant.principal.onBehalfOf ?? null,
            tool.name,
            inputHash,
            costEstimate?.amountMicros ?? null,
            costEstimate?.currency ?? null,
            new Date(at),
            request.throughCode ?? null,
          ],
        );
        const existing = waiting.rows[0];
        if (existing) return offered(existing);

        await client.query('SELECT pg_advisory_xact_lock(hashtextextended($1, 0))', [
          ['approvals', tenant.accountId, tenant.subAccountId ?? '', tenant.principal.kind, tenant.principal.id].join('|'),
        ]);
        const open = await client.query<{ n: string }>(
          `SELECT count(*) AS n FROM approvals
           WHERE account_id = $1 AND sub_account_id IS NOT DISTINCT FROM $2 AND principal_kind = $3 AND principal_id = $4
             AND status = 'waiting' AND expires_at > $5`,
          [tenant.accountId, tenant.subAccountId, tenant.principal.kind, tenant.principal.id, new Date(at)],
        );
        if (Number(open.rows[0]?.n ?? 0) >= WAITING_CAP) {
          throw new ToolError({
            code: 'quota_exceeded',
            message: `You already have ${WAITING_CAP} requests waiting for a person here. Wait until someone decides some of them, or they expire, before asking again.`,
          });
        }

        const input = request.input;
        const shown = input && typeof input === 'object' && 'credentials' in input ? { ...input, credentials: '[redacted]' } : input;
        const { rows } = await client.query<ApprovalRow>(
          `INSERT INTO approvals (account_id, sub_account_id, id, principal_kind, principal_id, on_behalf_of, surface, tool, module,
             action, action_class, input, input_hash, sensitive, record_count, amount_micros, currency, cost_description, reason,
             created_at, expires_at, rights, through, named_sub_accounts, covers)
           VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17, $18, $19, $20, $21, $22, $23,
             -- The Sub-accounts of the Account its input names, as the filer reaches them (migration 0006).
             ARRAY(SELECT s.id FROM sub_accounts s WHERE s.account_id = $1 AND s.id = ANY ($24::uuid[]) ORDER BY s.id),
             -- The included call it covers (migration 0008).
             $25::jsonb)
           RETURNING ${COLUMNS}`,
          [
            tenant.accountId,
            tenant.subAccountId,
            newId(),
            tenant.principal.kind,
            tenant.principal.id,
            tenant.principal.onBehalfOf ?? null,
            request.surface,
            tool.name,
            tool.permission.module,
            tool.permission.action,
            tool.actionClass,
            JSON.stringify(shown ?? null),
            inputHash,
            request.sensitive,
            countOf(request),
            costEstimate?.amountMicros ?? null,
            costEstimate?.currency ?? null,
            costEstimate?.description ?? null,
            reason,
            new Date(at),
            new Date(at + ttl),
            JSON.stringify(request.takes ?? []),
            request.throughCode ?? null,
            idsIn(request.input),
            request.covers === undefined ? null : JSON.stringify({ tool: request.covers.tool, costEstimate: request.covers.costEstimate }),
          ],
        );
        const row = rows[0];
        if (!row) throw new Error('approvals: the new request was not returned');
        await appendAction(client, tenant, {
          action: REQUEST_ACTION,
          actionClass: 'irreversible',
          reason,
          lines: [
            { recordKind: APPROVAL_KIND, recordId: row.id, subAccountId: row.sub_account_id, before: null, after: asRecord(row), versionBefore: null, versionAfter: Number(row.version) },
            ...(tenant.work === undefined
              ? []
              : [{ recordKind: APPROVAL_WORK_KIND, recordId: tenant.work.id, subAccountId: row.sub_account_id, before: null, after: { approval: row.id, work: tenant.work.kind }, versionBefore: null, versionAfter: 1 }]),
          ],
        });
        return offered(row);
      });
      return options.url ? { approvalId: filed.approvalId, url: options.url(filed.approvalId) } : filed;
    },

    async status(approvalId, request): Promise<ApprovalStatus> {
      const at = now();
      return inCall(request, async (client) => {
        const row = await findApproval(client, request.tenant.accountId, approvalId, true);
        if (!row || !sameAction(row, request)) return 'unknown';
        const status = statusOf(row, at);
        const covers = amountCovers(row, request.costEstimate);
        if (!covers && status !== 'waiting' && status !== 'approved') return 'unknown';
        switch (status) {
          case 'waiting':
            return covers ? 'pending' : 'outgrown';
          case 'rejected':
            return 'declined';
          case 'expired':
            return 'expired';
          case 'withdrawn':
            return 'unknown';
          case 'used':
            return row.used_by_operation !== null && row.used_by_operation === request.operationId ? 'used-by-this-operation' : 'unknown';
          case 'approved': {
            const used = await client.query(
              `UPDATE approvals SET status = 'used', used_at = $3, used_by_operation = $4, version = version + 1
               WHERE account_id = $1 AND id = $2 AND status = 'approved'`,
              [row.account_id, row.id, new Date(at), covers ? request.operationId : null],
            );
            if (used.rowCount !== 1) return 'unknown';
            return covers ? 'approved' : 'outgrown';
          }
        }
      });
    },
    async approvedMicros(approvalId, request) {
      return inCall(request, async (client) => {
        const row = await findApproval(client, request.tenant.accountId, approvalId, false);
        if (!row || !sameCall(row, request) || row.amount_micros === null) return null;
        if (statusOf(row, now()) !== 'used' || row.used_by_operation !== request.operationId) return null;
        return Number(row.amount_micros);
      });
    },
    async decision(approvalId, request) {
      return inCall(request, async (client) => {
        const decided = await decisionOf(client, request.tenant.accountId, approvalId, now());
        return decided === null ? null : { decidedBy: decided.decidedBy, reason: decided.reason };
      });
    },
  };
}
