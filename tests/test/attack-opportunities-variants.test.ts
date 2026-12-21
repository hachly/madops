// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { uuidv7, type AnyTool, type PermissionCheck } from '@mados/tools';
import type { ClientBase } from 'pg';
import { afterEach, describe, expect, it } from 'vitest';
import { boot, defaultTools, type BootOptions, type Harness, type ToolDeps } from '../src/index.ts';
import { assignedOnlyHolds, limitedPipelineHidden, moveUndoRoundTrips, otherTenantsSeeNothing, privateProjectHidden } from './attack-opportunities.ts';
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

const getsAnyOpportunity: Break = (tool, deps) => ({
  ...tool,
  handler: async (input) => {
    const { rows } = await deps.pools.migrator.query<Record<string, unknown>>(
      `SELECT o.*, r.version, r.created_at FROM opportunities o JOIN records r ON r.sub_account_id = o.sub_account_id AND r.id = o.id WHERE o.id = $1`,
      [(input as { id: string }).id],
    );
    const o = rows[0];
    if (!o) throw new Error('no such Opportunity');
    const at = (o['stage_entered_at'] as Date).toISOString();
    return {
      id: o['id'],
      version: Number(o['version']),
      name: o['name'],
      pipelineId: o['pipeline_id'],
      stageId: o['stage_id'],
      stageEnteredAt: at,
      stageHistory: [],
      status: o['status'],
      statusChangedAt: (o['status_changed_at'] as Date).toISOString(),
      lostReason: null,
      value: { amountMicros: Number(o['amount_micros']), currency: o['currency'] },
      ownerId: null,
      followerIds: [],
      contactId: o['contact_id'],
      companyId: o['company_id'],
      expectedCloseDate: null,
      closedOn: null,
      probability: null,
      forecastProbability: null,
      closeDateSlips: Number(o['close_date_slips']),
      closeDateSlipDays: Number(o['close_date_slip_days']),
      daysSinceStageChange: 0,
      daysSinceStatusChange: 0,
      daysSinceUpdate: 0,
      tags: [],
      fields: {},
      createdAt: (o['created_at'] as Date).toISOString(),
      updatedAt: (o['updated_at'] as Date).toISOString(),
      deletedAt: null,
    };
  },
});

const limitsNothing: Break = (tool) => ({
  ...tool,
  handler: async (input, context) => {
    const { id, userIds } = input as { id: string; userIds: string[] | null };
    const { rows } = await dbOf(context).query<{ name: string; stages: { id: string; name: string; color: string | null; probability: number | null }[]; position: number; own_probability: boolean; version: string }>(
      'SELECT name, stages, position, own_probability, version FROM pipelines WHERE id = $1',
      [id],
    );
    const p = rows[0];
    if (!p) throw new Error('no such pipeline');
    context.activity.event({ type: 'pipelines.visibility-changed', schemaVersion: 1, data: { pipelineId: id } });
    return { id, version: Number(p.version), name: p.name, position: p.position, stages: p.stages.map((s, i) => ({ ...s, position: i })), visibleTo: userIds, ownProbability: p.own_probability, deletedAt: null };
  },
});

const neverPrivate: Break = (tool) => ({ ...tool, handler: (input, context) => tool.handler({ ...(input as object), private: false }, context) });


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
    broken: 'opportunities.get reading by id without the tenant',
    run: otherTenantsSeeNothing,
    breaks: { 'opportunities.get': getsAnyOpportunity },
    caught: /opportunities\.get on Acme's object: ok/,
  },
  {
    check: 'limited pipelines',
    broken: 'pipelines.visibility.set that limits nothing',
    run: limitedPipelineHidden,
    breaks: { 'pipelines.visibility.set': limitsNothing },
    caught: /Sam: pipelines\.get on the limited pipeline: ok/,
  },
  {
    check: 'assigned to me only',
    broken: 'a permission check that forgets "assigned to me only"',
    run: assignedOnlyHolds,
    options: { permissions: seesEveryRecord },
    caught: /Kim: opportunities\.get on another's over rest: ok/,
  },
  {
    check: 'private Projects',
    broken: 'projects.create that drops "private"',
    run: privateProjectHidden,
    breaks: { 'projects.create': neverPrivate },
    caught: /Sam: projects\.get in the private Project: ok/,
  },
  {
    check: 'move undo',
    broken: 'an undo that puts nothing back',
    run: moveUndoRoundTrips,
    breaks: { 'activity-log.undo': undoesNothing },
    caught: /the undo left the Opportunity in Proposal/,
  },
];

describe('the Opportunities and Tasks attack checks catch their broken variants', () => {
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
