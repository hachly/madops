// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { expect, it } from 'vitest';
import { boot } from '../src/index.ts';
import { contact, OWNER } from './attack-contacts.ts';

it('keeps the chosen recipient visible when the Contact cannot be reloaded', async () => {
  const h = await boot();
  try {
    const firstName = 'Risa';
    const choice = await contact(h, { firstName, lastName: 'Branchford' });
    const browser = await h.browser();
    const page = await browser.page({ as: OWNER, subAccount: 'Acme' });
    await page.goto(browser.path('Acme', 'conversations'));
    await page.getByTestId('new-message-open').click();
    const to = page.locator('#new-message-to');
    await to.press('ArrowDown');
    let failed = false;
    await page.route((url) => url.pathname === '/api/contacts/get' && url.searchParams.get('id') === choice.id, async (route) => {
      await route.fulfill({ status: 503, body: '' });
      failed = true;
    });
    await page.getByRole('option', { name: /Risa Branchford/ }).click();
    await expect.poll(() => failed).toBe(true);
    await page.waitForLoadState('networkidle');
    expect(await to.textContent()).toContain(firstName);
  } finally {
    await h.close();
  }
});
