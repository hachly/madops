// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { uuidv7, type AnyTool, type PermissionCheck } from '@mados/tools';
import type { ClientBase } from 'pg';
import { afterEach, describe, expect, it } from 'vitest';
import { boot, defaultTools, type BootOptions, type Harness, type ToolDeps } from '../src/index.ts';
import { assignedOnlyLeaksNothing, exportHonoursRole, mergeUndoRestoresBoth, otherTenantsSeeNothing, upsertMatchesFormats } from './attack-contacts.ts';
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

const getsAnyContact: Break = (tool, deps) => ({
  ...tool,
  handler: async (input) => {
    const { rows } = await deps.pools.migrator.query<Record<string, unknown>>(
      `SELECT c.*, r.version, r.created_at FROM contacts c JOIN records r ON r.sub_account_id = c.sub_account_id AND r.id = c.id WHERE c.id = $1`,
      [(input as { id: string }).id],
    );
    const c = rows[0];
    if (!c) throw new Error('no such Contact');
    return {
      id: c['id'],
      version: Number(c['version']),
      firstName: c['first_name'],
      lastName: c['last_name'],
      email: c['email'],
      phone: c['phone'],
      emails: c['emails'],
      phones: c['phones'],
      type: c['type'],
      city: c['city'],
      companyName: c['company_name'],
      dateOfBirth: null,
      photoFileId: null,
      address: null,
      timeZone: null,
      source: c['source'],
      dnd: c['dnd'],
      ownerId: null,
      followerIds: [],
      tags: [],
      fields: {},
      createdAt: (c['created_at'] as Date).toISOString(),
      deletedAt: null,
    };
  },
});

const matchesAsTyped: Break = (tool, _deps, all) => {
  const create = all.find((t) => t.name === 'contacts.create');
  if (!create) throw new Error('no contacts.create');
  return {
    ...tool,
    handler: async (input, context) => {
      const given = input as { email?: string; phone?: string };
      const raw = [given.email, given.phone].filter((v): v is string => v !== undefined);
      const found = await dbOf(context).query('SELECT 1 FROM contact_values WHERE value = ANY ($1::text[])', [raw]);
      if (found.rowCount) return tool.handler(input, context);
      const contact = await create.handler({ firstName: 'Typed', ...given }, context);
      return { result: 'created', contact, skipped: [] };
    },
  };
};

const undoesNothing: Break = (tool) => ({
  ...tool,
  handler: (input, context) => {
    context.activity.event({ type: 'activity-log.undone', schemaVersion: 1, data: {} });
    return Promise.resolve({ entryId: uuidv7(), undoOf: (input as { entryId: string }).entryId, conflicts: [] });
  },
});


const seesEveryRecord = (check: PermissionCheck): PermissionCheck => ({
  async check(request) {
    const decision = await check.check(request);
    return decision.outcome === 'allow' && decision.visibility ? { ...decision, visibility: { ...decision.visibility, onlyAssigned: false } } : decision;
  },
});

const showsHiddenFields = (check: PermissionCheck): PermissionCheck => ({
  async check(request) {
    const decision = await check.check(request);
    return decision.outcome === 'allow' && decision.visibility ? { ...decision, visibility: { ...decision.visibility, hiddenFields: [] } } : decision;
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
    broken: 'contacts.get reading by id without the tenant',
    run: otherTenantsSeeNothing,
    breaks: { 'contacts.get': getsAnyContact },
    caught: /contacts\.get on Acme's Contact: ok/,
  },
  {
    check: 'assigned to me only',
    broken: 'a permission check that forgets "assigned to me only"',
    run: assignedOnlyLeaksNothing,
    options: { permissions: seesEveryRecord },
    caught: /adding the hidden email over rest: .*Hidden/,
  },
  {
    check: 'upsert matching',
    broken: 'an upsert that matches values only as typed',
    run: upsertMatchesFormats,
    breaks: { 'contacts.upsert': matchesAsTyped },
    caught: /did not match Ada/,
  },
  {
    check: 'merge undo',
    broken: 'an undo that puts nothing back',
    run: mergeUndoRestoresBoth,
    breaks: { 'activity-log.undo': undoesNothing },
    caught: /the kept Contact after undo/,
  },
  {
    check: 'export and the Role',
    broken: 'a permission check that forgets the fields a Role hides',
    run: exportHonoursRole,
    options: { permissions: showsHiddenFields },
    caught: /exporting the hidden Budget column: ok/,
  },
];

describe('the Contacts attack checks catch their broken variants', () => {
  for (const variant of VARIANTS) {
    it(`${variant.check} catches ${variant.broken}`, async () => {
      const h = await bootBroken(variant.breaks ?? {}, variant.options);
      const failure = await variant.run(h).then(
        () => null,
        (error: unknown) => error,
      );
      expect(failure, `${variant.check} passed on ${variant.broken}`).toBeInstanceOf(Error);
      expect(String(failure)).toMatch(variant.caught);
    });
  }
});
