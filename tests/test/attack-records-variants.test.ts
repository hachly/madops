// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { DEFAULT_FILE_ORIGIN, fileLinks } from '@mados/records';
import { ToolError, uuidv7, type AnyTool, type PermissionCheck } from '@mados/tools';
import { afterEach, describe, expect, it } from 'vitest';
import { boot, defaultTools, type BootOptions, type Harness, type ToolDeps } from '../src/index.ts';
import { checkTool, type InvariantId } from '../src/invariants/index.ts';
import { FILE_SECRET, activeFilesDownload, hiddenFieldStaysUnknown } from './attack-records.ts';

let open: Harness | null = null;
afterEach(async () => {
  await open?.close();
  open = null;
});

type Break = (tool: AnyTool, deps: ToolDeps) => AnyTool;

async function bootBroken(breaks: Record<string, Break>, options: Omit<BootOptions, 'tools'> = {}): Promise<Harness> {
  open = await boot({
    tools: (deps) => defaultTools(deps).map((tool) => breaks[tool.name]?.(tool, deps) ?? tool),
    ...options,
    records: {
      fileSecret: FILE_SECRET,
      wrap: (records) => {
        records.bulk.stop();
        return records;
      },
      ...options.records,
    },
  });
  return open;
}

const ownTransaction: Break = (tool, deps) => ({
  ...tool,
  handler: (input, context) => deps.db.withTenantClient(context.tenant, (client) => tool.handler(input, { ...context, db: client })),
});

const undoesNothing: Break = (tool) => ({
  ...tool,
  handler: (input, context) => {
    context.activity.event({ type: 'activity-log.undone', schemaVersion: 1, data: {} });
    const entryId = (input as { entryId: string }).entryId;
    return Promise.resolve({ entryId: uuidv7(), undoOf: entryId, conflicts: [] });
  },
});

const linksAnyFile: Break = (tool, deps) => ({
  ...tool,
  handler: async (input) => {
    const fileId = (input as { fileId: string }).fileId;
    const { rows } = await deps.pools.migrator.query<{ sub_account_id: string; account_id: string }>('SELECT sub_account_id, account_id FROM record_files WHERE id = $1', [fileId]);
    const row = rows[0];
    if (!row) throw new ToolError({ code: 'not_found', message: 'Not found.' });
    return fileLinks({ origin: DEFAULT_FILE_ORIGIN, secret: FILE_SECRET }).issue({ subAccountId: row.sub_account_id, accountId: row.account_id }, fileId);
  },
});

const reachOnly = (check: PermissionCheck): PermissionCheck => ({
  async check(request) {
    const decision = await check.check(request);
    return decision.outcome === 'deny' && decision.as !== 'not-found' ? { outcome: 'allow', visibility: { viewerId: null, onlyAssigned: false, hiddenFields: [] } } : decision;
  },
});

const showsHiddenFields = (check: PermissionCheck): PermissionCheck => ({
  async check(request) {
    const decision = await check.check(request);
    return decision.outcome === 'allow' && decision.visibility ? { ...decision, visibility: { ...decision.visibility, hiddenFields: [] } } : decision;
  },
});


interface Variant {
  check: InvariantId | 'hidden fields' | 'active files';
  broken: string;
  tool?: string;
  breaks?: Record<string, Break>;
  options?: Omit<BootOptions, 'tools'>;
  caught: RegExp;
}

const VARIANTS: Variant[] = [
  {
    check: 'isolation',
    broken: 'a file link issued without the tenant',
    tool: 'records.files.link',
    breaks: { 'records.files.link': linksAnyFile },
    caught: /named Acme's object: it must look exactly like a missing one/,
  },
  {
    check: 'activity-log',
    broken: 'a tag change committed in a transaction of its own',
    tool: 'records.tags.add',
    breaks: { 'records.tags.add': ownTransaction },
    caught: /its change was kept, so the change and its entry are not one transaction/,
  },
  {
    check: 'undo',
    broken: 'an undo that puts nothing back',
    tool: 'records.tags.add',
    breaks: { 'activity-log.undo': undoesNothing },
    caught: /then its undo activity-log.undo must leave the object as it was/,
  },
  {
    check: 'refusal',
    broken: 'a permission check that enforces reach but not the Role',
    tool: 'records.owner.set',
    options: { permissions: reachOnly },
    caught: /Role without edit in contacts\) over rest: expected the error forbidden/,
  },
  {
    check: 'replay',
    broken: 'an operation store that never finds an earlier call',
    tool: 'records.notes.create',
    options: { runtimeFault: 'forget-operations' },
    caught: /sent again with its operation id, must return the saved result/,
  },
  {
    check: 'hidden fields',
    broken: "an allow that forgets the fields a Role hides",
    options: { permissions: showsHiddenFields },
    caught: /a filter on a hidden field over rest: \{"code":"invalid_input","message":"No Records are selected/,
  },
];

describe('the Records suites catch their broken variants', () => {
  for (const variant of VARIANTS) {
    it(`${variant.check} catches ${variant.broken}${variant.tool ? ` (${variant.tool})` : ''}`, async () => {
      const h = await bootBroken(variant.breaks ?? {}, variant.options);
      const run =
        variant.check === 'hidden fields'
          ? hiddenFieldStaysUnknown(h)
          : variant.check === 'active files'
            ? activeFilesDownload(h)
            : checkTool(h, variant.check, variant.tool ?? '');
      const failure = await run.then(
        () => null,
        (error: unknown) => error,
      );
      expect(failure, `${variant.check} passed on ${variant.broken}`).toBeInstanceOf(Error);
      expect(String((failure as Error & { cause?: unknown }).cause ?? failure)).toMatch(variant.caught);
    });
  }
});
