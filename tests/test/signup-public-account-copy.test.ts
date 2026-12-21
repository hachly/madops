// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { readFileSync } from 'node:fs';
import path from 'node:path';
import { workspaceRoot } from '@mados/db';
import { afterAll, beforeAll, expect, it } from 'vitest';
import { acceptanceTemplate } from '../src/acceptance/index.ts';
import { boot, type Harness } from '../src/index.ts';

const { plans } = JSON.parse(readFileSync(path.join(workspaceRoot(), 'packages', 'modules', 'billing', 'plans.json'), 'utf8')) as { plans: { id: string; trialDays: number }[] };

let h: Harness;
beforeAll(async () => { h = await boot({ template: await acceptanceTemplate() }); }, 600_000);
afterAll(async () => { await h?.close(); });

it('the paid Plan choices show the free trial the shipped Plans give', async () => {
  const page = await (await h.browser()).page({ as: 'Owner of Harbor', subAccount: null });
  await page.goto('/agency/settings/billing?plans=1');
  const choices = page.getByTestId('billing-plan-options');
  for (const { id, trialDays: days } of plans.filter((p) => p.trialDays > 0)) {
    const offer = choices.locator(`[data-plan="${id}"]`);
    await offer.waitFor({ state: 'visible' });
    expect(await offer.innerText()).toMatch(new RegExp(`${days}.day free trial`, 'i'));
  }
});
