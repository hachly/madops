// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { afterAll, beforeAll, describe, it, type TestContext } from 'vitest';
import { acceptanceTemplate } from '../src/acceptance/index.ts';
import { attackCheck } from '../src/acceptance/attacks.ts';
import { boot, type Harness } from '../src/index.ts';
import { acceptanceExpect } from './attack-acceptance.ts';

let h: Harness;
beforeAll(async () => {
  h = await boot({ template: await acceptanceTemplate(), engine: true });
}, 10 * 60_000);
afterAll(async () => {
  await h?.close();
});

function needs(ctx: TestContext, ...tools: string[]): void {
  const missing = tools.filter((tool) => !h.registry.get(tool));
  if (missing.length) ctx.skip(`not built yet: ${missing.join(', ')}`);
  if (!(h.fakes as unknown as Record<string, unknown>)['prospects']) ctx.skip('not built yet: the fake data provider for prospects (h.fakes.prospects)');
}

const run = (name: string) => attackCheck('prospects.ts', name, { h, expect: acceptanceExpect });

describe('isolation', () => {
  it("Birch reaches none of Acme's prospects, drafts or audits, each answered as missing", async (ctx) => {
    needs(ctx, 'prospects.create', 'prospects.get', 'prospects.list', 'prospects.audits.run', 'prospects.audits.get');
    await run("another Sub-account sees Acme's prospects and audits as missing");
  }, 300_000);
});

describe('shared audit links', () => {
  it('a shared audit link opens its own report only, and a revoked one stays dead after sharing again', async (ctx) => {
    needs(ctx, 'prospects.create', 'prospects.audits.run', 'prospects.audits.share', 'prospects.audits.revoke', 'prospects.audits.open');
    await run('a shared audit link opens its own report only, and a revoked one stays dead');
  }, 300_000);
});

describe('duplicates', () => {
  it('one search result added twice at once makes one prospect', async (ctx) => {
    needs(ctx, 'prospects.search', 'prospects.create');
    await run('one search result added twice at once makes one prospect');
  }, 300_000);
});
