// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { ClientBase, Pool, PoolClient } from 'pg';
import type { TenantContext } from './shared-shapes.ts';
import { inTransaction } from './transaction.ts';
import type { ActionInput, ChangeLine, Json, RecordedAction } from './types.ts';
import { uuidv7 } from './uuidv7.ts';

export const WORK_REFERENCE = 'work-reference';

export class ActionError extends Error {
  constructor(message: string) {
    super(message);
    this.name = 'ActionError';
  }
}

export async function runAction<T>(
  pool: Pool,
  ctx: TenantContext,
  change: (tx: PoolClient) => Promise<{ result: T; action: ActionInput }>,
): Promise<{ result: T; recorded: RecordedAction }> {
  return inTransaction(pool, async (tx) => {
    const { result, action } = await change(tx);
    const recorded = await appendAction(tx, ctx, action);
    return { result, recorded };
  });
}

export async function appendAction(
  tx: ClientBase,
  ctx: TenantContext,
  action: ActionInput,
  options: AppendOptions = {},
): Promise<RecordedAction> {
  const events = action.events ?? [];
  if (action.lines.length === 0 && events.length === 0) {
    throw new ActionError(`${action.action}: an action records at least one changed Record or business event`);
  }
  const lines = action.lines.map((line) => ({ ...line, subAccountId: tenantOf(ctx, line.subAccountId, action.action) }));
  const eventPlace = (subAccountId: string | null): string | null => (ctx.subAccountId !== null ? ctx.subAccountId : subAccountId);

  if (options.continues !== undefined) return continueEntry(tx, ctx, options.continues, action, lines, eventPlace, options.tenantEntered === true);
  const entryId = action.entryId ?? uuidv7();
  const needs = neededOf(action);
  const stored = lines.map((line, i) => lineRow(line, i, needs));
  const work = ctx.work;
  if (work && !lines.some((line) => line.recordId === work.id)) {
    stored.push(lineRow({
      recordKind: WORK_REFERENCE, recordId: work.id, subAccountId: ctx.subAccountId,
      before: null, after: { kind: work.kind }, versionBefore: null, versionAfter: 0,
    }, stored.length, null));
  }
  const chunks = jsonChunks(stored);
  await tx.query({
    name: 'outbox.append_entry',
    text: `WITH entry AS (
         INSERT INTO activity_log (account_id, sub_account_id, id, principal_kind, principal_id, on_behalf_of, action, action_class, reason, undo_of)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)
       )
       INSERT INTO activity_log_lines (account_id, entry_id, line, sub_account_id, record_kind, record_id, before, after, version_before, version_after, needs)
       SELECT $1, $3, x.line, x.sub_account_id, x.record_kind, x.record_id, x.before, x.after, x.version_before, x.version_after, x.needs
       FROM jsonb_to_recordset($11::jsonb) AS x(line integer, sub_account_id uuid, record_kind text, record_id uuid,
         before jsonb, after jsonb, version_before bigint, version_after bigint, needs jsonb)`,
    values: [
      ctx.accountId,
      ctx.subAccountId,
      entryId,
      ctx.principal.kind,
      ctx.principal.id,
      ctx.principal.onBehalfOf ?? null,
      action.action,
      action.actionClass,
      action.reason ?? null,
      action.undoOf ?? null,
      chunks[0] ?? '[]',
    ],
  });
  for (const chunk of chunks.slice(1)) {
    await tx.query({
      name: 'outbox.append_lines',
      text: `INSERT INTO activity_log_lines (account_id, entry_id, line, sub_account_id, record_kind, record_id, before, after, version_before, version_after, needs)
       SELECT $1, $2, x.line, x.sub_account_id, x.record_kind, x.record_id, x.before, x.after, x.version_before, x.version_after, x.needs
       FROM jsonb_to_recordset($3::jsonb) AS x(line integer, sub_account_id uuid, record_kind text, record_id uuid,
         before jsonb, after jsonb, version_before bigint, version_after bigint, needs jsonb)`,
      values: [ctx.accountId, entryId, chunk],
    });
  }

  const rows: OutboxRow[] = [];
  for (const line of lines) {
    rows.push({
      event_id: uuidv7(),
      sub_account_id: eventPlace(line.subAccountId),
      kind: 'change',
      record_kind: line.recordKind,
      record_id: line.recordId,
      record_version: line.versionAfter,
      tombstone: line.after === null,
      event_type: null,
      schema_version: null,
      data: null,
    });
  }
  for (const event of events) {
    rows.push({
      event_id: uuidv7(),
      sub_account_id: eventPlace(tenantOf(ctx, event.subAccountId, action.action)),
      kind: 'business',
      record_kind: event.recordKind ?? null,
      record_id: event.recordId ?? null,
      record_version: null,
      tombstone: false,
      event_type: event.type,
      schema_version: event.schemaVersion,
      data: event.data,
    });
  }
  await insertEvents(tx, ctx, entryId, rows, action.action, options.tenantEntered === true);
  return { entryId, eventIds: rows.map((row) => row.event_id) };
}

async function continueEntry(
  tx: ClientBase,
  ctx: TenantContext,
  entryId: string,
  action: ActionInput,
  lines: (ChangeLine & { subAccountId: string | null })[],
  eventPlace: (subAccountId: string | null) => string | null,
  tenantEntered: boolean,
): Promise<RecordedAction> {
  if ((tenantEntered ? ctx.accountId : await transactionTenant(tx)) === null) throw new ActionError(`${action.action}: an entry is continued inside a tenant transaction`);
  const called = /^Called (.+)\.$/.exec(action.reason ?? '')?.[1]?.split(', ') ?? [];
  const { rows } = await tx.query<{ last: number }>('SELECT outbox_continue_entry($1::uuid, $2::text[]) AS last', [entryId, [action.action, ...called]]);
  const last = rows[0]?.last ?? 0;
  const needs = neededOf(action);
  for (const chunk of jsonChunks(lines.map((line, i) => lineRow(line, last + i, needs)))) {
    await tx.query({
      name: 'outbox.append_lines',
      text: `INSERT INTO activity_log_lines (account_id, entry_id, line, sub_account_id, record_kind, record_id, before, after, version_before, version_after, needs)
       SELECT $1, $2, x.line, x.sub_account_id, x.record_kind, x.record_id, x.before, x.after, x.version_before, x.version_after, x.needs
       FROM jsonb_to_recordset($3::jsonb) AS x(line integer, sub_account_id uuid, record_kind text, record_id uuid,
         before jsonb, after jsonb, version_before bigint, version_after bigint, needs jsonb)`,
      values: [ctx.accountId, entryId, chunk],
    });
  }
  const rowsOut: OutboxRow[] = [
    ...lines.map((line) => ({
      event_id: uuidv7(),
      sub_account_id: eventPlace(line.subAccountId),
      kind: 'change' as const,
      record_kind: line.recordKind,
      record_id: line.recordId,
      record_version: line.versionAfter,
      tombstone: line.after === null,
      event_type: null,
      schema_version: null,
      data: null,
    })),
    ...(action.events ?? []).map((event) => ({
      event_id: uuidv7(),
      sub_account_id: eventPlace(tenantOf(ctx, event.subAccountId, action.action)),
      kind: 'business' as const,
      record_kind: event.recordKind ?? null,
      record_id: event.recordId ?? null,
      record_version: null,
      tombstone: false,
      event_type: event.type,
      schema_version: event.schemaVersion,
      data: event.data,
    })),
  ];
  await insertEvents(tx, ctx, entryId, rowsOut, action.action, true);
  return { entryId, eventIds: rowsOut.map((row) => row.event_id) };
}

export async function appendRead(tx: ClientBase, ctx: TenantContext, read: { action: string; kind: string; ids: readonly string[]; input: unknown }): Promise<string> {
  const ids = [...new Set(read.ids)];
  const entryId = uuidv7();
  const input = JSON.stringify(read.input ?? {});
  await tx.query({
    name: 'outbox.append_read',
    text: `WITH entry AS (
         INSERT INTO activity_log (account_id, sub_account_id, id, principal_kind, principal_id, on_behalf_of, action, action_class, reason)
         VALUES ($1, $2, $3, $4, $5, $6, $7, 'irreversible', $10)
       )
       INSERT INTO activity_log_lines (account_id, entry_id, line, sub_account_id, record_kind, record_id, before, after, version_before, version_after)
       SELECT $1, $3, (x.n - 1)::integer, $2, coalesce((SELECT r.kind FROM records r WHERE r.account_id = $1 AND r.id = x.id LIMIT 1), $8), x.id, NULL, NULL, NULL, 0
       FROM unnest($9::uuid[]) WITH ORDINALITY AS x(id, n)`,
    values: [ctx.accountId, ctx.subAccountId, entryId, ctx.principal.kind, ctx.principal.id, ctx.principal.onBehalfOf ?? null, read.action, read.kind, ids, `read ${input.length > 4000 ? `${input.slice(0, 4000)}…` : input}`],
  });
  return entryId;
}

export interface AppendOptions {
  tenantEntered?: boolean;
  continues?: string;
}

const changes = new WeakMap<ClientBase, number>();

export function changeVersion(client: ClientBase): number {
  return changes.get(client) ?? 0;
}

async function insertEvents(tx: ClientBase, ctx: TenantContext, entryId: string, rows: OutboxRow[], action: string, tenantEntered: boolean): Promise<void> {
  if (rows.length === 0) return;
  if (rows.some((row) => row.kind === 'change')) changes.set(tx, changeVersion(tx) + 1);
  const tenant = tenantEntered ? ctx.accountId : await transactionTenant(tx);
  if (tenant !== null) {
    if (tenant !== ctx.accountId) throw new ActionError(`${action}: the context's Account is not the transaction's tenant`);
    for (const chunk of jsonChunks(rows)) await tx.query('SELECT outbox_append_events($1::uuid, $2::jsonb)', [entryId, chunk]);
    return;
  }
  for (const chunk of jsonChunks(rows)) await tx.query(
    `INSERT INTO outbox_events (event_id, account_id, sub_account_id, kind, record_kind, record_id, record_version,
       tombstone, event_type, schema_version, data, activity_id)
     SELECT x.event_id, $1, x.sub_account_id, x.kind, x.record_kind, x.record_id, x.record_version,
       x.tombstone, x.event_type, x.schema_version, x.data, $2
     FROM jsonb_array_elements($3::jsonb) WITH ORDINALITY AS e(doc, n),
       jsonb_to_record(e.doc) AS x(event_id uuid, sub_account_id uuid, kind text, record_kind text, record_id uuid,
         record_version bigint, tombstone boolean, event_type text, schema_version integer, data jsonb)
     ORDER BY e.n`,
    [ctx.accountId, entryId, chunk],
  );
}

const CHUNK_CHARS = 8 * 1024 * 1024;

function jsonChunks(items: readonly Json[]): string[] {
  const chunks: string[] = [];
  let parts: string[] = [];
  let size = 0;
  for (const item of items) {
    const text = JSON.stringify(item);
    if (parts.length > 0 && size + text.length > CHUNK_CHARS) {
      chunks.push(`[${parts.join(',')}]`);
      parts = [];
      size = 0;
    }
    parts.push(text);
    size += text.length + 1;
  }
  if (parts.length > 0) chunks.push(`[${parts.join(',')}]`);
  return chunks;
}

export async function transactionTenant(tx: ClientBase): Promise<string | null> {
  const { rows } = await tx.query<{ account_id: string | null }>('SELECT tenancy.account_id() AS account_id');
  return rows[0]?.account_id ?? null;
}

interface OutboxRow {
  [key: string]: Json;
  event_id: string;
  sub_account_id: string | null;
  kind: 'change' | 'business';
}

function neededOf(action: ActionInput): Json {
  const seen = new Map<string, Json>();
  for (const need of action.needs ?? []) seen.set(`${need.subAccountId ?? ''}:${need.module}:${need.action}`, { module: need.module, action: need.action, subAccountId: need.subAccountId });
  return seen.size === 0 ? null : [...seen.values()];
}

function lineRow(line: ChangeLine & { subAccountId: string | null }, i: number, needs: Json): Json {
  return {
    needs,
    line: i + 1,
    sub_account_id: line.subAccountId,
    record_kind: line.recordKind,
    record_id: line.recordId,
    before: line.before,
    after: line.after,
    version_before: line.versionBefore,
    version_after: line.versionAfter,
  };
}

function tenantOf(ctx: TenantContext, given: string | null | undefined, action: string): string | null {
  if (given === undefined) return ctx.subAccountId;
  if (given !== null && ctx.subAccountId !== null && given !== ctx.subAccountId) {
    throw new ActionError(`${action}: a Sub-account scope action cannot write to another Sub-account`);
  }
  return given;
}
