// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { expect, it } from 'vitest';
import { boot } from '../src/index.ts';
import { draft, manual, note, OWNER, read } from './attack-workflows.ts';

it.each(['rename', 'settings'])('keeps Undo in save order when the %s response arrives last', async (first) => {
  const h = await boot();
  const release = Promise.withResolvers<void>();
  try {
    const workflow = await draft(h, manual([note()]));
    const browser = await h.browser();
    const page = await browser.page({ as: OWNER, subAccount: 'Acme' });
    await page.goto(browser.path('Acme', `automation/workflows/${workflow.id}?tab=settings`));
    const name = page.locator('#workflow-name-input');
    const setting = page.locator('#setting-reentry');
    const heading = page.getByTestId('workflow-name');
    const initial = await setting.getAttribute('aria-checked');
    const changed = initial === 'true' ? 'false' : 'true';
    const next = 'Welcome reminder';
    let requests = 0;
    await page.route((url) => url.pathname === '/api/workflows/update', async (route) => {
      const response = await route.fetch();
      if (++requests === 1) await release.promise;
      await route.fulfill({ response });
    });
    const rename = async () => {
      await name.fill(next);
      await name.press('Tab');
    };
    if (first === 'rename') await rename();
    else await setting.click();
    await expect.poll(() => requests).toBe(1);
    const saved = page.waitForResponse((r) => new URL(r.url()).pathname === '/api/workflows/update');
    if (first === 'rename') await setting.click();
    else await rename();
    expect((await saved).status()).toBe(200);
    release.resolve();
    await page.waitForLoadState('networkidle');
    const check = async (title: string, reentry: string | null) => {
      await expect.poll(() => heading.textContent()).toBe(title);
      await expect.poll(() => name.inputValue()).toBe(title);
      await expect.poll(() => setting.getAttribute('aria-checked')).toBe(reentry);
      expect((await read(h, workflow.id)).name).toBe(title);
    };
    await check(next, changed);
    const undo = page.getByTestId('undo-change');
    await undo.click();
    if (first === 'rename') await check(next, initial);
    else await check(workflow.name, changed);
    await undo.click();
    await check(workflow.name, initial);
    const redo = page.getByTestId('redo-change');
    await redo.click();
    if (first === 'rename') await check(next, initial);
    else await check(workflow.name, changed);
    await redo.click();
    await check(next, changed);
    expect(requests).toBe(2);
  } finally {
    release.resolve();
    await h.close();
  }
});
