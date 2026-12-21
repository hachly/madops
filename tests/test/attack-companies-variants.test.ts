// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { type AnyTool, type PermissionCheck } from '@mados/tools';
import type { ClientBase } from 'pg';
import { afterEach, describe, expect, it } from 'vitest';
import { boot, defaultTools, type BootOptions, type Harness, type ToolDeps } from '../src/index.ts';
import { assignedOnlyHolds, oneCompanyPerDomainAtOnce, otherTenantsSeeNothing, rightsModuleGuardsWrites, uniqueValuesHold } from './attack-companies.ts';
import { FILE_SECRET } from './attack-records.ts';

let open: Harness | null = null;
afterEach(async () => {
  await open?.close();
  open = null;
});

type Break = (tool: AnyTool, deps: ToolDeps, all: readonly AnyTool[]) => AnyTool;

async function bootBroken(breaks: Record<string, Break>, options: Omit<BootOptions, 'tools'> = {}): Promise<Harness> {
  open = await boot({
    tools: (deps) => {
      const all = defaultTools(deps);
      return all.map((tool) => breaks[tool.name]?.(tool, deps, all) ?? tool);
    },
    ...options,
    records: { fileSecret: FILE_SECRET },
  });
  return open;
}

const dbOf = (context: { db: ClientBase | null }): ClientBase => {
  if (!context.db) throw new Error('no database');
  return context.db;
};

function rewired(db: ClientBase, when: (text: string) => boolean, instead: (query: (...args: unknown[]) => Promise<unknown>, args: unknown[]) => Promise<unknown>): ClientBase {
  const wrapped = Object.create(db) as ClientBase;
  const query = db.query.bind(db) as (...args: unknown[]) => Promise<unknown>;
  (wrapped as unknown as { query: (...args: unknown[]) => Promise<unknown> }).query = (...args: unknown[]) =>
    typeof args[0] === 'string' && when(args[0]) ? instead(query, args) : query(...args);
  return wrapped;
}

const getsAnyCompany: Break = (tool, deps) => ({
  ...tool,
  handler: async (input) => {
    const { rows } = await deps.pools.migrator.query<Record<string, unknown>>(
      'SELECT c.*, r.version, r.created_at FROM companies c JOIN records r ON r.sub_account_id = c.sub_account_id AND r.id = c.id WHERE c.id = $1',
      [(input as { id: string }).id],
    );
    const c = rows[0];
    if (!c) throw new Error('no such Company');
    return {
      id: c['id'],
      version: Number(c['version']),
      name: c['name'],
      domain: c['domain'],
      phone: c['phone'],
      email: c['email'],
      city: c['city'],
      address: c['address'],
      ownerId: null,
      followerIds: [],
      tags: [],
      fields: {},
      autoCreated: c['auto_created'],
      contactCount: 0,
      createdAt: (c['created_at'] as Date).toISOString(),
      deletedAt: null,
    };
  },
});

const seesEveryRecord = (check: PermissionCheck): PermissionCheck => ({
  async check(request) {
    const decision = await check.check(request);
    return decision.outcome === 'allow' && decision.visibility ? { ...decision, visibility: { ...decision.visibility, onlyAssigned: false } } : decision;
  },
});


const noDomainLock: Break = (tool) => ({
  ...tool,
  handler: (input, context) => {
    const unlocked = rewired(dbOf(context), (text) => text.includes("'companies.domain:'"), (query) => query('SELECT 1'));
    const slow = rewired(unlocked, (text) => text.includes('c.domain = $3'), async (query, args) => {
      const found = await query(...args);
      await query('SELECT pg_sleep(1.5)');
      return found;
    });
    return tool.handler(input, { ...context, db: slow });
  },
});

const findsNoHolder: Break = (tool) => ({
  ...tool,
  handler: (input, context) =>
    tool.handler(input, { ...context, db: rewired(dbOf(context), (text) => text.includes('NOT (s.record_id = ANY ($6::uuid[]))'), () => Promise.resolve({ rows: [], rowCount: 0 })) }),
});

const deletesWithoutRight: Break = (tool) => ({
  ...tool,
  handler: async (input, context) => {
    const { id } = input as { id: string };
    const { rows } = await dbOf(context).query<{ kind: string; version: string; created_at: Date; deleted_at: Date }>(
      'UPDATE records SET deleted_at = now(), version = version + 1 WHERE id = $1 RETURNING kind, version, created_at, deleted_at',
      [id],
    );
    const row = rows[0];
    if (!row) throw new Error(`no Record ${id}`);
    context.activity.event({ type: 'custom-objects.records.deleted', schemaVersion: 1, data: {} });
    return {
      id,
      objectId: row.kind.slice('custom:'.length),
      kind: row.kind,
      version: Number(row.version),
      name: '',
      ownerId: null,
      followerIds: [],
      tags: [],
      fields: {},
      createdAt: row.created_at.toISOString(),
      deletedAt: row.deleted_at.toISOString(),
    };
  },
});

interface Variant {
  check: string;
  broken: string;
  run: (h: Harness) => Promise<void>;
  breaks?: Record<string, Break>;
  options?: Omit<BootOptions, 'tools'>;
  caught: RegExp;
}

const VARIANTS: Variant[] = [
  {
    check: 'other tenants',
    broken: 'companies.get reading by id without the tenant',
    run: otherTenantsSeeNothing,
    breaks: { 'companies.get': getsAnyCompany },
    caught: /companies\.get on Acme's object: ok/,
  },
  {
    check: 'assigned to me only',
    broken: 'a permission check that forgets "assigned to me only"',
    run: assignedOnlyHolds,
    options: { permissions: seesEveryRecord },
    caught: /Kim: companies\.get on another's over rest: ok/,
  },
  {
    check: 'one Company per domain at once',
    broken: 'companies.contacts.link without its domain lock',
    run: oneCompanyPerDomainAtOnce,
    breaks: { 'companies.contacts.link': noDomainLock },
    options: { runtimeFault: 'unlock-domains' },
    caught: /is held by [2-9] live Companies/,
  },
  {
    check: 'unique values',
    broken: 'custom-objects.records.create that finds no holder of a unique value',
    run: uniqueValuesHold,
    breaks: { 'custom-objects.records.create': findsNoHolder },
    options: { runtimeFault: 'ignore-unique-values' },
    caught: /adding a Record with a taken unique value: ok/,
  },
  {
    check: "the object's rights module",
    broken: 'custom-objects.records.delete that never asks the rights module',
    run: rightsModuleGuardsWrites,
    breaks: { 'custom-objects.records.delete': deletesWithoutRight },
    caught: /custom-objects\.records\.delete: ok/,
  },
];

describe('the Companies and Custom Objects attack checks catch their broken variants', () => {
  for (const variant of VARIANTS) {
    it(`${variant.check} catches ${variant.broken}`, async () => {
      const h = await bootBroken(variant.breaks ?? {}, variant.options);
      const failure = await variant.run(h).then(
        () => null,
        (error: unknown) => error,
      );
      expect(failure, `${variant.check} passed on ${variant.broken}`).toBeInstanceOf(Error);
      if (!variant.caught.test(String(failure))) throw new Error(`${variant.check} failed for another reason: ${String(failure)}`);
    });
  }
});
