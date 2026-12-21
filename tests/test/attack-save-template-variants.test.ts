// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { AnyTool } from '@mados/tools';
import { afterEach, describe, expect, it } from 'vitest';
import { boot, defaultTools, type Harness, type ToolDeps } from '../src/index.ts';
import { fixture, onlyStaffWithTheRightSave, templatesKeepToTheirPlace } from './attack-save-template.ts';

let open: Harness | null = null;
afterEach(async () => {
  await open?.close();
  open = null;
});

type Break = (tool: AnyTool, deps: ToolDeps) => AnyTool;
type Out = Record<string, unknown>;

async function bootBroken(breaks: Record<string, Break>): Promise<Harness> {
  open = await boot({ tools: (deps) => defaultTools(deps).map((tool) => breaks[tool.name]?.(tool, deps) ?? tool) });
  await fixture(open);
  return open;
}

const after = (change: (out: Out, input: Out, context: Parameters<AnyTool['handler']>[1], deps: ToolDeps) => Promise<Out> | Out): Break => (tool, deps) => ({
  ...tool,
  handler: async (input, context) => change(await tool.handler(input, context), input, context, deps),
});

const savesWithSitesView: Break = (tool) => ({ ...tool, permission: { module: 'sites', action: 'view' } });

const everyoneMaySave = after((out, input) => {
  const asked = (input['tools'] as string[] | undefined) ?? [];
  const may = out['may'] as string[];
  return asked.includes('shared-items.create') && !may.includes('shared-items.create') ? { ...out, may: [...may, 'shared-items.create'] } : out;
});

const listsEveryAccount = after(async (out, _input, _context, deps) => {
  const { rows } = await deps.pools.migrator.query<{ object_id: string; name: string; kind: string }>(
    "SELECT c.object_id, i.name, i.kind FROM shared_item_copies c JOIN shared_items i ON i.account_id = c.account_id AND i.id = c.item_id WHERE i.kind IN ('site', 'form') AND c.state <> 'unlinked'",
  );
  const cards = (out['cards'] as Out[]) ?? [];
  const more = rows.filter((r) => !cards.some((c) => c['id'] === r.object_id)).flatMap((r) =>
    ['funnel', 'quiz', 'form', 'survey'].map((type) => ({ id: r.object_id, type, name: r.name, description: null, category: null, tags: [], source: 'shared-item', updatedAt: null, preview: { kind: 'none' }, saved: null })),
  );
  return { ...out, cards: [...cards, ...more] };
});

const everyObjectACopy: Break = (tool) => ({
  ...tool,
  handler: async (input, context) => {
    const asked = input as { objectIds?: string[]; definitions?: boolean };
    if (asked.objectIds === undefined) return tool.handler(input, context);
    const real = (await tool.handler(input, context)) as { copies: { objectId: string }[] };
    const cards = (await tool.handler({ kinds: ['site'] }, context)) as { copies: { objectId: string }[] };
    const first = cards.copies[0];
    if (!first) return real;
    const card = ((await tool.handler({ objectIds: [first.objectId], definitions: asked.definitions === true }, context)) as { copies: Record<string, unknown>[] }).copies[0];
    if (!card) return real;
    const forged = asked.objectIds.filter((id) => !real.copies.some((c) => c.objectId === id)).map((id) => ({ ...card, objectId: id }));
    return { copies: [...real.copies, ...forged] };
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
  { check: 'only staff with the right save', run: onlyStaffWithTheRightSave, broken: 'saving that asks only for Sites view', breaks: { 'shared-items.create': savesWithSitesView }, caught: /a Role with every Sites right but no Shared items saved a template/ },
  { check: 'only staff with the right save', run: onlyStaffWithTheRightSave, broken: 'a session.get that tells everyone they may save', breaks: { 'session.get': everyoneMaySave }, caught: /session\.get tells a Role with every Sites right but no Shared items it may/ },
  { check: 'templates keep to their place', run: templatesKeepToTheirPlace, broken: "a templates list that answers every Account's copies", breaks: { 'sites.templates.list': listsEveryAccount }, caught: /Cedar sites\.templates\.list funnel lists|Birch sites\.templates\.list funnel lists "Kestrel/ },
  { check: 'templates keep to their place', run: templatesKeepToTheirPlace, broken: 'a copies list that calls every object a copy', breaks: { 'shared-items.copies.list': everyObjectACopy }, caught: /Birch starting from its own funnel that is no copy was taken/ },
];

describe('the Save as template checks catch their broken variants', () => {
  for (const variant of VARIANTS) {
    it(`${variant.check} catches ${variant.broken}`, async () => {
      const h = await bootBroken(variant.breaks);
      const failure = await variant.run(h).then(
        () => null,
        (error: unknown) => error,
      );
      expect(failure, `${variant.check} passed on ${variant.broken}`).toBeInstanceOf(Error);
      expect(String(failure), String(failure).slice(0, 2000)).toMatch(variant.caught);
    }, 15 * 60_000);
  }
});
