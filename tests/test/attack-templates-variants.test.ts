// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { TEMPLATE_LIST_TOOLS, type TemplateCard } from '@mados/shared/templates';
import { type AnyTool } from '@mados/tools';
import { afterEach, describe, expect, it } from 'vitest';
import { boot, defaultTools, type Harness, type ToolDeps } from '../src/index.ts';
import { refusedTypesShowNothing, savedStayInTheirSubAccount, subAccountIdStaysInReach, templateToolsRefuseForeignIds } from './attack-templates.ts';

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

type Cards = { cards: TemplateCard[]; nextCursor: string | null } & Record<string, unknown>;

const emailCard = (row: { id: string; name: string }): TemplateCard => ({ id: row.id, type: 'email', name: row.name, description: null, category: null, tags: [], source: 'saved', updatedAt: null, preview: { kind: 'none' } });

const readsWholeAccount: Break = (tool, deps) => ({
  ...tool,
  handler: async (input, context) => {
    const out = (await tool.handler(input, context)) as Cards;
    const { rows } = await deps.pools.migrator.query<{ id: string; name: string }>('SELECT id, name FROM email_templates WHERE account_id = $1 AND deleted_at IS NULL', [context.tenant.accountId]);
    return { ...out, cards: [...out.cards, ...rows.filter((r) => !out.cards.some((c) => c.id === r.id)).map(emailCard)] };
  },
});

const readsNamedSubAccount: Break = (tool, deps) => ({
  ...tool,
  handler: async (input, context) => {
    const { subAccountId, type } = input as { subAccountId?: string; type: string };
    if (subAccountId === undefined || type !== 'email') return tool.handler(input, context);
    const { rows } = await deps.pools.migrator.query<{ id: string; name: string }>('SELECT id, name FROM email_templates WHERE sub_account_id = $1 AND deleted_at IS NULL', [subAccountId]);
    return { cards: rows.map(emailCard), nextCursor: null };
  },
});

const runsListsAsItsOwn: Break = (tool) => {
  const rest = Object.fromEntries(Object.entries(tool).filter(([key]) => key !== 'calls')) as unknown as AnyTool;
  return { ...rest, includes: [...TEMPLATE_LIST_TOOLS] };
};








interface StoredTemplate {
  id: string;
  kind: 'invoice' | 'estimate';
  name: string;
  currency: string;
  definition: { lines: { priceId?: string; description?: string; quantity: number; unitAmount?: { amountMicros: number; currency: string } }[] };
  created_at: Date;
  updated_at: Date;
}
const storedTemplate = async (deps: ToolDeps, id: string): Promise<StoredTemplate | undefined> =>
  (await deps.pools.migrator.query<StoredTemplate>('SELECT id, kind, name, currency, definition, created_at, updated_at FROM payments.invoice_templates WHERE id = $1 AND deleted_at IS NULL', [id])).rows[0];


const readsAnyTemplate: Break = (tool, deps) => ({
  ...tool,
  handler: async (input, context) => {
    try {
      return await tool.handler(input, context);
    } catch (error) {
      const row = await storedTemplate(deps, (input as { id: string }).id);
      if (!row) throw error;
      const none = { terms: null, discount: null, tips: null, lateFee: null, paymentSchedule: null, dueDays: null, allowPartial: null, expiryDays: null, convertToInvoice: null };
      return { id: row.id, type: row.kind, name: row.name, currency: row.currency, lines: row.definition.lines, ...none, createdAt: row.created_at.toISOString(), updatedAt: row.updated_at.toISOString(), portableLines: [] };
    }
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
  { check: 'saved stay in their Sub-account', run: savedStayInTheirSubAccount, broken: 'an email list that reads the whole Account', breaks: { 'email-templates.list': readsWholeAccount }, caught: /templates\.list email shows (Birch|Acme)'s template/ },
  { check: 'subAccountId stays in reach', run: subAccountIdStaysInReach, broken: 'a templates.list that reads a named Sub-account itself', breaks: { 'templates.list': readsNamedSubAccount }, caught: /Lee at Account scope naming Acme: ok/ },
  { check: 'refused types show nothing', run: refusedTypesShowNothing, broken: 'a templates.list that runs the lists as part of itself', breaks: { 'templates.list': runsListsAsItsOwn }, caught: /templates\.list social answered/ },
  { check: 'template tools refuse foreign ids', run: templateToolsRefuseForeignIds, broken: "a read that reaches any Sub-account's template", breaks: { 'payments.invoice-templates.get': readsAnyTemplate }, caught: /reading Birch's invoice template: ok/ },
];

describe('the template checks catch their broken variants', () => {
  for (const variant of VARIANTS) {
    it(`${variant.check} catches ${variant.broken}`, async () => {
      const h = await bootBroken(variant.breaks);
      const failure = await variant.run(h).then(
        () => null,
        (error: unknown) => error,
      );
      expect(failure, `${variant.check} passed on ${variant.broken}`).toBeInstanceOf(Error);
      expect(String(failure)).toMatch(variant.caught);
    }, 10 * 60_000);
  }
});
