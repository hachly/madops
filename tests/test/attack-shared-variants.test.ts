// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { uuidv7, type AnyTool } from '@mados/tools';
import { afterEach, describe, expect, it } from 'vitest';
import { boot, defaultTools, type Harness, type ToolDeps } from '../src/index.ts';
import { applyStaysInReach, applyTwiceCopiesOnce, closedLinksOpenNothing, overridesSurvivePush, protectedStaysProtected, undoTakesApplyBack } from './attack-shared.ts';

let open: Harness | null = null;
afterEach(async () => {
  await open?.close();
  open = null;
});

type Break = (tool: AnyTool, deps: ToolDeps) => AnyTool;

async function bootBroken(breaks: Record<string, Break>): Promise<Harness> {
  open = await boot({ tools: (deps) => defaultTools(deps).map((tool) => breaks[tool.name]?.(tool, deps) ?? tool) });
  return open;
}

const skipsOutsideReach: Break = (tool) => ({
  ...tool,
  handler: async (input, context) => {
    const { subAccountIds, ...rest } = input as { subAccountIds: string[] };
    let last: Record<string, unknown> = {};
    for (const id of subAccountIds) {
      try {
        last = await tool.handler({ ...rest, subAccountIds: [id] }, context);
      } catch {
      }
    }
    return last;
  },
});

const forgetsPlacements: Break = (tool, deps) => ({
  ...tool,
  handler: async (input, context) => {
    await deps.pools.migrator.query('UPDATE snapshot_applied SET removed = true WHERE snapshot_id = $1', [(input as { id?: string }).id ?? null]);
    return tool.handler(input, context);
  },
});

const ignoresLinkState: Break = (tool, deps) => ({
  ...tool,
  handler: async (input, context) => {
    await deps.pools.migrator.query(`UPDATE snapshot_share_links SET status = 'active', expires_at = NULL WHERE token = $1`, [(input as { token: string }).token]);
    return tool.handler(input, context);
  },
});

const ignoresProtection: Break = (tool, deps) => ({
  ...tool,
  handler: async (input, context) => {
    await deps.pools.migrator.query('UPDATE snapshots SET protected = false WHERE id = $1', [(input as { id: string }).id]);
    return tool.handler(input, context);
  },
});


const ignoresOverrides: Break = (tool, deps) => ({
  ...tool,
  handler: async (input, context) => {
    await deps.pools.migrator.query(`UPDATE shared_item_copies SET state = 'following' WHERE item_id = $1 AND state = 'overridden'`, [(input as { id: string }).id]);
    return tool.handler(input, context);
  },
});

const undoesNothing: Break = (tool) => ({
  ...tool,
  handler: (input, context) => {
    context.activity.event({ type: 'activity-log.undone', schemaVersion: 1, data: {} });
    return Promise.resolve({ entryId: uuidv7(), undoOf: (input as { entryId: string }).entryId, conflicts: [] });
  },
});

interface Variant {
  check: string;
  run: (h: Harness) => Promise<void>;
  broken: string;
  breaks: Record<string, Break>;
  caught: RegExp;
}

const VARIANTS: Variant[] = [
  { check: 'apply stays in reach', run: applyStaysInReach, broken: 'an apply that passes over Sub-accounts outside reach', breaks: { 'snapshots.apply': skipsOutsideReach }, caught: /Lee applying to Birch and Acme: ok/ },
  { check: 'apply twice copies once', run: applyTwiceCopiesOnce, broken: 'an apply that forgets its placements', breaks: { 'snapshots.apply': forgetsPlacements }, caught: /the second apply copied or kept .*"kept":\[\{"kind":"tag"/ },
  { check: 'closed links open nothing', run: closedLinksOpenNothing, broken: 'an import that ignores revoked and expired links', breaks: { 'snapshots.import': ignoresLinkState }, caught: /Kestrel imported through a revoked link/ },
  { check: 'protected stays protected', run: protectedStaysProtected, broken: 'a share link that ignores protection', breaks: { 'snapshots.share-links.create': ignoresProtection }, caught: /sharing a protected copy on: ok/ },
  { check: 'overrides survive a push', run: overridesSurvivePush, broken: 'a publish that ignores overrides', breaks: { 'shared-items.publish': ignoresOverrides }, caught: /the push reached Birch's overridden copy/ },
  { check: 'undo takes an apply back', run: undoTakesApplyBack, broken: 'an undo that puts nothing back', breaks: { 'activity-log.undo': undoesNothing }, caught: /Birch still holds .* after the undo/ },
];

describe('the Shared items and Snapshots checks catch their broken variants', () => {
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
