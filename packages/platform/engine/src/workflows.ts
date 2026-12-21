// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { isBuiltInRole, type RoleRef, type Source, type WorkflowAiStep, type WorkflowIdentity } from '@mados/roles';
import { isPrincipalKind, isUuid, newId, type PrincipalKind } from '@mados/shared';
import type pg from 'pg';
import { checkout } from './checkout.ts';
import { compile, WorkflowDefinition, type Program, type WorkflowDefinitionInput } from './definition.ts';

export interface WorkflowVersion {
  id: string;
  workflowId: string;
  version: number;
  accountId: string;
  subAccountId: string | null;
  definition: WorkflowDefinition;
  program: Program;
  publisherRole: RoleRef;
  publisherUserId: string | null;
  publisherGrant: PublisherGrant | null;
}

export interface PublisherGrant {
  kind: PrincipalKind;
  id: string;
}

export interface PublishInput {
  workflowId?: string;
  definition: WorkflowDefinitionInput;
  publisherRole: RoleRef;
  publisherUserId?: string | null;
  publisherGrant?: PublisherGrant | null;
}

export interface SystemPublishInput extends PublishInput {
  accountId: string;
  subAccountId: string | null;
}

function isPool(target: pg.Pool | pg.ClientBase): target is pg.Pool {
  return 'totalCount' in target;
}

export async function publishWorkflowVersion(target: pg.ClientBase, input: PublishInput): Promise<WorkflowVersion>;
export async function publishWorkflowVersion(target: pg.Pool, input: SystemPublishInput): Promise<WorkflowVersion>;
export async function publishWorkflowVersion(target: pg.Pool | pg.ClientBase, input: PublishInput | SystemPublishInput): Promise<WorkflowVersion> {
  const definition = WorkflowDefinition.parse(input.definition);
  const workflowId = input.workflowId ?? newId();
  const id = newId();
  const authority = input.publisherGrant ? { ...input.publisherRole, grant: input.publisherGrant } : input.publisherRole;
  const values = [workflowId, id, JSON.stringify(definition), definition.trigger?.event ?? null, JSON.stringify(authority), input.publisherUserId ?? null];
  const made = (row: { version: number; account_id: string; sub_account_id: string | null } | undefined): WorkflowVersion => {
    if (!row) throw new Error('the engine made no version');
    return {
      id,
      workflowId,
      version: row.version,
      accountId: row.account_id,
      subAccountId: row.sub_account_id,
      definition,
      program: compile(definition),
      publisherRole: input.publisherRole,
      publisherUserId: input.publisherUserId ?? null,
      publisherGrant: input.publisherGrant ?? null,
    };
  };
  if (!isPool(target)) {
    const { rows } = await target.query<{ version: number; account_id: string; sub_account_id: string | null }>(
      'SELECT engine.publish_version($1, $2, $3, $4, $5, $6) AS version, tenancy.account_id() AS account_id, tenancy.sub_account_id() AS sub_account_id',
      values,
    );
    return made(rows[0]);
  }
  if (!('accountId' in input)) throw new Error('publishing on the migration role names the Account and Sub-account');
  const { client, done } = await checkout(target);
  try {
    await client.query('BEGIN');
    const { rows } = await client.query<{ version: number }>('SELECT engine.publish($1, $2, $3, $4, $5, $6, $7, $8) AS version', [
      input.subAccountId,
      input.accountId,
      ...values,
    ]);
    await client.query('COMMIT');
    return made(rows[0] && { version: rows[0].version, account_id: input.accountId, sub_account_id: input.subAccountId });
  } catch (error) {
    await client.query('ROLLBACK').catch(() => undefined);
    throw error;
  } finally {
    done();
  }
}

interface VersionRow {
  id: string;
  workflow_id: string;
  version: number;
  account_id: string;
  sub_account_id: string | null;
  definition: unknown;
  publisher_role: unknown;
  publisher_user_id: string | null;
}

function roleRef(value: unknown): RoleRef {
  if (value !== null && typeof value === 'object') {
    const ref = value as { builtIn?: unknown; roleId?: unknown };
    if (isBuiltInRole(ref.builtIn)) return { builtIn: ref.builtIn };
    if (isUuid(ref.roleId)) return { roleId: ref.roleId };
  }
  throw new Error(`not a Role reference: ${JSON.stringify(value)}`);
}

function publisherGrantOf(value: unknown): PublisherGrant | null {
  if (value === null || typeof value !== 'object') return null;
  const grant = (value as { grant?: unknown }).grant;
  if (grant === null || typeof grant !== 'object') return null;
  const { kind, id } = grant as { kind?: unknown; id?: unknown };
  if (!isPrincipalKind(kind) || typeof id !== 'string' || id === '') throw new Error(`not a Grant reference: ${JSON.stringify(grant)}`);
  return { kind, id };
}

function fromRow(row: VersionRow): WorkflowVersion {
  const definition = WorkflowDefinition.parse(row.definition);
  return {
    id: row.id,
    workflowId: row.workflow_id,
    version: row.version,
    accountId: row.account_id,
    subAccountId: row.sub_account_id,
    definition,
    program: compile(definition),
    publisherRole: roleRef(row.publisher_role),
    publisherUserId: row.publisher_user_id,
    publisherGrant: publisherGrantOf(row.publisher_role),
  };
}

const COLUMNS = 'id, workflow_id, version, account_id, sub_account_id, definition, publisher_role, publisher_user_id';
const CACHE_LIMIT = 10_000;
const CURRENT_MS = 1_000;

export class WorkflowVersions {
  readonly #system: pg.Pool;
  readonly #now: () => number;
  readonly #cache = new Map<string, WorkflowVersion>();
  readonly #current = new Map<string, { at: number; id: string | null }>();

  constructor(system: pg.Pool, now: () => number = Date.now) {
    this.#system = system;
    this.#now = now;
  }

  async load(ids: Iterable<string>): Promise<Map<string, WorkflowVersion>> {
    const out = new Map<string, WorkflowVersion>();
    const missing: string[] = [];
    for (const id of new Set(ids)) {
      const cached = this.#cache.get(id);
      if (cached) out.set(id, cached);
      else missing.push(id);
    }
    if (missing.length) {
      const { rows } = await this.#system.query<VersionRow>(`SELECT ${COLUMNS} FROM engine.workflow_version WHERE id = ANY($1::uuid[])`, [missing]);
      for (const row of rows) out.set(row.id, this.#remember(fromRow(row)));
    }
    return out;
  }

  async refreshCurrent(accountId: string, workflowIds: Iterable<string>): Promise<Map<string, WorkflowVersion>> {
    const ids = [...new Set(workflowIds)];
    const out = new Map<string, WorkflowVersion>();
    if (ids.length === 0) return out;
    const { rows } = await this.#system.query<VersionRow>(
      `SELECT DISTINCT ON (workflow_id) ${COLUMNS} FROM engine.workflow_version
        WHERE account_id = $1 AND workflow_id = ANY($2::uuid[]) ORDER BY workflow_id, version DESC`,
      [accountId, ids],
    );
    const at = this.#now();
    for (const id of ids) this.#current.set(`${accountId}/${id}`, { at, id: null });
    for (const row of rows) {
      const version = this.#cache.get(row.id) ?? this.#remember(fromRow(row));
      this.#current.set(`${accountId}/${row.workflow_id}`, { at, id: version.id });
      out.set(row.workflow_id, version);
    }
    return out;
  }

  async current(accountId: string, workflowId: string): Promise<WorkflowVersion | null> {
    if (!isUuid(workflowId)) return null;
    const known = this.#current.get(`${accountId}/${workflowId}`);
    if (known && this.#now() - known.at < CURRENT_MS) {
      const cached = known.id === null ? null : this.#cache.get(known.id);
      if (cached !== undefined) return cached;
    }
    return (await this.refreshCurrent(accountId, [workflowId])).get(workflowId) ?? null;
  }

  #remember(version: WorkflowVersion): WorkflowVersion {
    if (this.#cache.size >= CACHE_LIMIT) this.#cache.clear();
    this.#cache.set(version.id, version);
    return version;
  }
}

function actsHere(version: WorkflowVersion, subAccountId: string | null): boolean {
  return subAccountId !== null && (version.subAccountId === null || version.subAccountId === subAccountId);
}

function identityOf(version: WorkflowVersion, subAccountId: string | null): WorkflowIdentity {
  const identity = { publisherRole: version.publisherRole, subAccountId: version.subAccountId ?? subAccountId, publisherUserId: version.publisherUserId };
  const grant = version.publisherGrant;
  return grant ? { ...identity, grant: { ...grant, sponsorId: version.publisherUserId } } : identity;
}

export function workflowSource(versions: WorkflowVersions): Source<WorkflowIdentity> {
  return {
    async find(tenant) {
      if (tenant.principal.kind !== 'workflow') return null;
      const version = await versions.current(tenant.accountId, tenant.principal.id);
      if (!version) return null;
      const copy = tenant.workflowContactCopy !== undefined && version.subAccountId === null && tenant.subAccountId === null && tenant.principal.onBehalfOf === version.publisherUserId;
      if (!copy && !actsHere(version, tenant.subAccountId)) return null;
      return identityOf(version, tenant.subAccountId);
    },
  };
}

export function workflowAiStepSource(versions: WorkflowVersions): Source<WorkflowAiStep> {
  return {
    async find(tenant) {
      if (tenant.principal.kind !== 'workflow-ai-step') return null;
      const match = /^([0-9a-f-]{36})\/([A-Za-z0-9_-]{1,64})$/.exec(tenant.principal.id);
      if (!match?.[1] || match[2] === undefined) return null;
      const version = await versions.current(tenant.accountId, match[1]);
      const index = version?.program.indexOf(match[2]);
      const step = index === undefined ? undefined : version?.program.steps[index];
      if (!version || !actsHere(version, tenant.subAccountId) || step?.kind !== 'tool' || !step.agent) return null;
      const workflow = identityOf(version, tenant.subAccountId);
      const { subAccountId } = workflow;
      return {
        workflow,
        grant: {
          id: tenant.principal.id,
          subAccounts: subAccountId === null ? [] : [subAccountId],
          tools: step.agent.tools,
          expiresAt: null,
          revoked: false,
          spendingLeftMicros: step.agent.spendingCapMicros,
        },
      };
    },
  };
}
