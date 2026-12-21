// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { JsonObject } from '@mados/outbox';
import { ToolError, type PrincipalKind, type TenantContext, type ToolContext } from '@mados/tools';
import type { ClientBase, QueryResultRow } from 'pg';

export const PRINCIPALS: readonly PrincipalKind[] = ['user', 'connected-assistant', 'in-app-assistant', 'routine', 'workflow', 'app'];

export const RECORD_DATA = {
  snapshots: 'not-applicable',
  sharedItems: 'not-applicable',
  reason: 'Record data, not configuration.',
} as const;

export const EXAMPLE_ID = '0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b';

export function notFound(): ToolError {
  return new ToolError({ code: 'not_found', message: 'Not found.' });
}

export function invalid(path: string, message: string): ToolError {
  return new ToolError({ code: 'invalid_input', message, fields: [{ path, message }] });
}

export { kept } from '@mados/tools';

export function dbOf(context: ToolContext): ClientBase {
  if (!context.db) throw new Error('Records tools run on the database; give the runtime one.');
  return context.db;
}

export interface Place {
  subAccountId: string;
  accountId: string;
}

export function placeOf(tenant: TenantContext): Place {
  if (tenant.subAccountId === null) throw new ToolError({ code: 'invalid_input', message: 'Records live in a Sub-account; choose one.' });
  return { subAccountId: tenant.subAccountId, accountId: tenant.accountId };
}

export async function rows<R extends QueryResultRow>(db: ClientBase, text: string, values: unknown[] = [], name?: string): Promise<R[]> {
  const result = name ? await db.query<R>({ name, text, values }) : await db.query<R>(text, values);
  return result.rows;
}

export async function one<R extends QueryResultRow>(db: ClientBase, text: string, values: unknown[] = []): Promise<R | undefined> {
  return (await db.query<R>(text, values)).rows[0];
}

export async function lockKey(db: ClientBase, ...parts: string[]): Promise<void> {
  await db.query('SELECT pg_advisory_xact_lock(hashtextextended($1, 0))', [parts.join(':')]);
}

export function json(value: unknown): JsonObject {
  return JSON.parse(JSON.stringify(value)) as JsonObject;
}

export function changed(
  context: ToolContext,
  recordKind: string,
  recordId: string,
  before: { value: unknown; version: number } | null,
  after: { value: unknown; version: number },
): void {
  context.activity.change({
    recordKind,
    recordId,
    before: before === null ? null : json(before.value),
    after: json(after.value),
    versionBefore: before?.version ?? null,
    versionAfter: after.version,
  });
}

export function slug(name: string): string {
  return name
    .toLowerCase()
    .normalize('NFKD')
    .replace(/[̀-ͯ]/g, '')
    .replace(/[^a-z0-9]+/g, '-')
    .replace(/^-|-$/g, '');
}

export const ACCOUNT_PLAN_LIMIT = 'billing.limits.check';

export type AccountPlanLimit = 'contacts' | 'active-workflows' | 'sites' | 'calendars' | 'brand-domains' | 'branding' | 'rebilling' | 'own-carrier';

const UPGRADE = 'Upgrade the Plan in Settings › Billing (billing.plans.list, then billing.plan.change).';

export async function accountPlanLimit(context: ToolContext, limit: AccountPlanLimit): Promise<{ limit: number | null; message: string }> {
  const asked = await context.tools.call(ACCOUNT_PLAN_LIMIT, { limit });
  if (!asked.ok) {
    if (asked.error.code === 'unknown_tool') return { limit: null, message: '' };
    throw new ToolError(asked.error);
  }
  const answer = asked.data as { limit: number | null; message: string | null };
  return { limit: answer.limit, message: answer.message ?? "The Account's Plan has no room for one more." };
}

export function accountPlanRefusal(path: string, message: string): ToolError {
  return new ToolError({ code: 'invalid_input', message, fields: [{ path, message }], next: UPGRADE });
}

export async function refuseUndoPastAccountPlan(context: ToolContext, place: { accountId: string; subAccountId: string | null }, limit: AccountPlanLimit, back: number, count: () => Promise<number>): Promise<void> {
  if (back === 0) return;
  const found = await accountPlanLimit(context, limit);
  if (found.limit === null) return;
  await lockKey(dbOf(context), 'plan-limit', place.accountId, place.subAccountId ?? 'account', limit);
  if ((await count()) <= found.limit) return;
  throw accountPlanRefusal('id', `${found.message} Nothing was undone.`);
}
