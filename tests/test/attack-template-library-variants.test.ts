// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { TemplateCard } from '@mados/shared/templates';
import type { AnyTool } from '@mados/tools';
import { afterEach, describe, expect, it } from 'vitest';
import { boot, defaultTools, type Harness, type ToolDeps } from '../src/index.ts';
import { fixture } from './attack-templates.ts';
import { agencyPageKeepsToReach, librariesKeepToTheirSubAccount, noMarketingSeesNoneCleanly } from './attack-template-library.ts';

let open: Harness | null = null;
afterEach(async () => {
  await open?.close();
  open = null;
});

type Break = (tool: AnyTool, deps: ToolDeps) => AnyTool;
type Out = { cards: TemplateCard[]; nextCursor: string | null } & Record<string, unknown>;

async function bootBroken(breaks: Record<string, Break>): Promise<Harness> {
  open = await boot({ tools: (deps) => defaultTools(deps).map((tool) => breaks[tool.name]?.(tool, deps) ?? tool) });
  await fixture(open);
  return open;
}


const emailCard = (row: { id: string; name: string }): TemplateCard => ({ id: row.id, type: 'email', name: row.name, description: null, category: null, tags: [], source: 'saved', updatedAt: null, preview: { kind: 'none' } });



const readsWholeAccount: Break = (tool, deps) => ({
  ...tool,
  handler: async (input, context) => {
    const out = (await tool.handler(input, context)) as Out;
    const { rows } = await deps.pools.migrator.query<{ id: string; name: string }>('SELECT id, name FROM email_templates WHERE account_id = $1 AND deleted_at IS NULL', [context.tenant.accountId]);
    return { ...out, cards: [...out.cards, ...rows.filter((r) => !out.cards.some((c) => c.id === r.id)).map(emailCard)] };
  },
});

const namedReadsWholeAccount: Break = (tool, deps) => ({
  ...tool,
  handler: async (input, context) => {
    const { subAccountId, type } = input as { subAccountId?: string; type: string };
    if (subAccountId === undefined || type !== 'email') return tool.handler(input, context);
    const { rows } = await deps.pools.migrator.query<{ id: string; name: string }>('SELECT id, name FROM email_templates WHERE account_id = $1 AND deleted_at IS NULL', [context.tenant.accountId]);
    return { cards: rows.map(emailCard), nextCursor: null };
  },
});



const socialForAnyone: Break = (tool, deps) => ({
  ...tool,
  handler: async (input, context) => {
    const { subAccountId, type } = input as { subAccountId?: string; type: string };
    if (type !== 'social' || subAccountId === undefined) return tool.handler(input, context);
    const { rows } = await deps.pools.migrator.query<{ id: string; name: string }>('SELECT id, name FROM campaign_templates WHERE sub_account_id = $1 AND deleted_at IS NULL', [subAccountId]);
    return { cards: rows.map((r) => ({ ...emailCard(r), type: 'social' as const })), nextCursor: null };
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
  { check: 'libraries keep to their Sub-account', run: librariesKeepToTheirSubAccount, broken: 'an email list that reads the whole Account', breaks: { 'email-templates.list': readsWholeAccount }, caught: /the email library in Acme shows Birch's/ },
  { check: 'the agency page keeps to reach', run: agencyPageKeepsToReach, broken: 'a templates.list that reads the whole Account for a named Sub-account', breaks: { 'templates.list': namedReadsWholeAccount }, caught: /\?client=Acme shows|switching the client to Birch shows/ },
  { check: 'a Role without Marketing sees none', run: noMarketingSeesNoneCleanly, broken: 'a templates.list that answers a Sub-account\'s social templates whoever asks', breaks: { 'templates.list': socialForAnyone }, caught: /a Role without Marketing saw templates[\s\S]*the screen shows "Acme Spring social/ },
];

describe('the Template library screen checks catch their broken variants', () => {
  for (const variant of VARIANTS) {
    it(`${variant.check} catches ${variant.broken}`, async () => {
      const h = await bootBroken(variant.breaks);
      const failure = await variant.run(h).then(
        () => null,
        (error: unknown) => error,
      );
      expect(failure, `${variant.check} passed on ${variant.broken}`).toBeInstanceOf(Error);
      expect(String(failure), String(failure).slice(0, 1500)).toMatch(variant.caught);
    }, 15 * 60_000);
  }
});
