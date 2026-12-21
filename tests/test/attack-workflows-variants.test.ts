// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { AnyTool } from '@mados/tools';
import type { ClientBase } from 'pg';
import { afterEach, describe, expect, it } from 'vitest';
import { boot, defaultTools, type Harness, type ToolDeps } from '../src/index.ts';
import { FILE_SECRET } from './attack-records.ts';
import { concurrentPatchRefused, enrolOnceUnderRace, enrolUndoAfterStepsRefused, onlyNamedApproverDecides, otherTenantsSeeNothing, publishNeedsPublishRight, publishWhileDiscard, rotateRetiresOldAddress, twoPublishesNumbered } from './attack-workflows.ts';

let open: Harness | null = null;
afterEach(async () => {
  await open?.close();
  open = null;
});

type Break = (tool: AnyTool, deps: ToolDeps) => AnyTool;

async function bootBroken(breaks: Record<string, Break>): Promise<Harness> {
  open = await boot({
    tools: (deps) => defaultTools(deps).map((tool) => breaks[tool.name]?.(tool, deps) ?? tool),
    records: { fileSecret: FILE_SECRET },
  });
  return open;
}

const dbOf = (context: { db: ClientBase | null }): ClientBase => {
  if (!context.db) throw new Error('no database');
  return context.db;
};

const publishesWithEdit: Break = (tool) => ({ ...tool, permission: { module: 'workflows', action: 'edit' } });

const listsAnyVersions: Break = (tool, deps) => ({
  ...tool,
  handler: async (input) => {
    const { workflowId } = input as { workflowId: string };
    const { rows } = await deps.pools.migrator.query<{ number: number; kind: string; copied_from: number | null; published_at: Date; published_by_kind: string; published_by_id: string; on_behalf_of: string | null }>(
      'SELECT number, kind, copied_from, published_at, published_by_kind, published_by_id, on_behalf_of FROM workflow_versions WHERE workflow_id = $1 ORDER BY number DESC',
      [workflowId],
    );
    return {
      versions: rows.map((r) => ({ number: r.number, publishedAt: r.published_at.toISOString(), publishedBy: { kind: r.published_by_kind, id: r.published_by_id }, onBehalfOf: r.on_behalf_of, kind: r.kind, copiedFrom: r.copied_from })),
      live: rows[0]?.number ?? null,
    };
  },
});


const forgetsActive: Break = (tool) => ({
  ...tool,
  handler: async (input, context) => {
    const { workflowId, recordIds } = input as { workflowId: string; recordIds: string[] };
    const db = dbOf(context);
    await db.query('SELECT 1 FROM workflows WHERE id = $1 FOR UPDATE', [workflowId]);
    await db.query("UPDATE workflow_enrollments SET status = 'ended' WHERE workflow_id = $1 AND record_id = ANY($2::uuid[]) AND status = 'active'", [workflowId, recordIds]);
    return tool.handler(input, context);
  },
});

const forgetsStepsRun: Break = (tool) => ({
  ...tool,
  handler: async (input, context) => {
    await dbOf(context).query("UPDATE workflow_enrollments SET log = '[]'::jsonb WHERE account_id = tenancy.account_id()");
    return tool.handler(input, context);
  },
});

const anyoneDecides: Break = (tool) => ({
  ...tool,
  handler: async (input, context) => {
    const { id } = input as { id: string };
    await dbOf(context).query('UPDATE workflow_approval_requests SET approver_ids = array_append(approver_ids, $2::uuid) WHERE id = $1', [id, context.tenant.principal.id]);
    return tool.handler(input, context);
  },
});

const rotatesNothing: Break = (tool) => ({
  ...tool,
  handler: async (input, context) => {
    const db = dbOf(context);
    const { workflowId } = input as { workflowId: string };
    const { rows } = await db.query<{ inbound: unknown }>('SELECT inbound FROM workflows WHERE id = $1', [workflowId]);
    const out = await tool.handler(input, context);
    await db.query('UPDATE workflows SET inbound = $2 WHERE id = $1', [workflowId, JSON.stringify(rows[0]?.inbound ?? {})]);
    return out;
  },
});

const ignoresBasedOn: Break = (tool) => ({
  ...tool,
  handler: (input, context) => {
    return tool.handler(Object.fromEntries(Object.entries(input).filter(([k]) => k !== 'basedOn')), context);
  },
});

const discardsUnlocked: Break = (tool, deps) => ({
  ...tool,
  handler: async (input) => {
    const { id } = input as { id: string };
    await new Promise((resolve) => setTimeout(resolve, 1_000));
    await deps.pools.migrator.query('UPDATE workflows w SET draft = v.definition FROM workflow_versions v WHERE v.workflow_id = w.id AND v.number = 1 AND w.id = $1', [id]);
    throw new Error('the broken discard wrote around the tool layer');
  },
});

const keepsFirstLive: Break = (tool) => ({
  ...tool,
  handler: async (input, context) => {
    const out = await tool.handler(input, context);
    await dbOf(context).query('UPDATE workflows SET live_version = 1 WHERE id = $1', [(input as { id: string }).id]);
    return out;
  },
});

interface Variant {
  check: string;
  broken: string;
  run: (h: Harness) => Promise<void>;
  breaks: Record<string, Break>;
  caught: RegExp;
}

const VARIANTS: Variant[] = [
  { check: 'publish needs publish', broken: 'workflows.publish asking only for edit', run: publishNeedsPublishRight, breaks: { 'workflows.publish': publishesWithEdit }, caught: /without publish in Workflows published/ },
  { check: 'other tenants', broken: 'workflows.versions.list reading by id without the tenant', run: otherTenantsSeeNothing, breaks: { 'workflows.versions.list': listsAnyVersions }, caught: /workflows\.versions\.list reached Acme's workflow from outside: ok/ },
  { check: 'enrol race', broken: 'an enrolment that does not see the active Enrollment', run: enrolOnceUnderRace, breaks: { 'workflows.enrol': forgetsActive }, caught: /Enrollments of one Record after four enrolments at once/ },
  { check: 'undo after steps ran', broken: 'an undo that forgets the steps an Enrollment ran', run: enrolUndoAfterStepsRefused, breaks: { 'activity-log.undo': forgetsStepsRun }, caught: /undoing the enrolment after a step ran succeeded/ },
  { check: 'approvers', broken: 'a decision anyone may make', run: onlyNamedApproverDecides, breaks: { 'workflows.approvals.decide': anyoneDecides }, caught: /Kim, not named decided the request/ },
  { check: 'rotation', broken: 'a rotation that keeps the old address', run: rotateRetiresOldAddress, breaks: { 'workflows.inbound-webhooks.rotate': rotatesNothing }, caught: /does not answer on the new address/ },
  { check: 'concurrent patches', broken: 'an update that ignores basedOn', run: concurrentPatchRefused, breaks: { 'workflows.update': ignoresBasedOn }, caught: /two patches of one step from one revision/ },
  { check: 'publish while discard', broken: 'a discard that puts back version 1 without the lock', run: publishWhileDiscard, breaks: { 'workflows.drafts.discard': discardsUnlocked }, caught: /the draft and the live version differ/ },
  { check: 'two publishes', broken: 'a publish that leaves the first version live', run: twoPublishesNumbered, breaks: { 'workflows.publish': keepsFirstLive }, caught: /versions after two publishes at once/ },
];

describe('the Workflows attack checks catch their broken variants', () => {
  for (const variant of VARIANTS) {
    it(`${variant.check} catches ${variant.broken}`, async () => {
      const h = await bootBroken(variant.breaks);
      const failure = await variant.run(h).then(
        () => null,
        (error: unknown) => error,
      );
      expect(failure, `${variant.check} passed on ${variant.broken}`).toBeInstanceOf(Error);
      expect(String(failure)).toMatch(variant.caught);
    });
  }
});
