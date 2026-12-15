// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { afterAll, beforeAll, expect, it } from 'vitest';
import { boot, type Harness } from '../src/index.ts';
import { OWNER } from './attack-account.ts';

let h: Harness;

beforeAll(async () => {
  h = await boot();
}, 240_000);
afterAll(async () => {
  await h?.close();
});

it.each([
  [390, 'dark'],
  [1440, 'light'],
] as const)('names the Inventory page at %i wide (%s)', async (width, theme) => {
  const page = await (await h.browser()).page({ as: OWNER, subAccount: 'Acme' });
  try {
    await page.setViewportSize({ width, height: 844 });
    await page.emulateMedia({ colorScheme: theme });
    await page.context().addInitScript({ content: `(() => { try { const k = 'madops.preferences'; const was = JSON.parse(localStorage.getItem(k) || '{}'); localStorage.setItem(k, JSON.stringify({ ...was, theme: ${JSON.stringify(theme)} })); } catch {} })();` });
    await page.goto(`/s/${h.world.subAccount('Acme').id}/payments?type=inventory`);
    await page.getByTestId('inventory-empty').or(page.getByTestId('inventory-table')).first().waitFor({ timeout: 15_000 });
    const root = page.getByTestId('payments-page');
    const heading = (await root.locator('h1, h2').first().textContent())?.trim() ?? null;
    const about = root.locator('[data-slot="page-header"] p');
    const said = (await about.count()) > 0 ? ((await about.first().textContent())?.trim() ?? '') : null;
    expect(heading).toBe('Inventory');
    expect(said === null || said.length > 0, 'a description, when the page shows one, says something').toBe(true);
  } finally {
    await page.context().close();
  }
}, 120_000);
