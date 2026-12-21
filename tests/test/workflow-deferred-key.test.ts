// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { afterAll, beforeAll, expect, it } from 'vitest';
import { boot, type Harness } from '../src/index.ts';
import { draft, manual, OWNER, read, tag } from './attack-workflows.ts';

let h: Harness;
beforeAll(async () => { h = await boot(); }, 180_000);
afterAll(async () => { await h?.close(); });

it.each(['keep', 'cancel'] as const)('handles Backspace during the workflow permission read (%s)', async (intent) => {
  const target = tag('Lead');
  const other = tag('Follow up');
  const workflow = await draft(h, manual([other, target]));
  const browser = await h.browser();
  const page = await browser.page({ as: OWNER, subAccount: 'Acme' });
  const release = Promise.withResolvers<void>();
  const started = Promise.withResolvers<void>();
  let writes = 0;
  try {
    page.on('request', request => {
      if (new URL(request.url()).pathname === '/api/workflows/update') writes++;
    });
    await page.route(url => url.pathname === '/api/session/get' && url.searchParams.getAll('tools').some(value => value.includes('workflows.update')), async route => {
      started.resolve();
      await release.promise;
      await route.continue();
    });
    await page.goto(browser.path('Acme', 'automation/workflows/' + workflow.id), { waitUntil: 'domcontentloaded' });
    const node = page.getByTestId('step-' + target.id);
    const editor = page.getByTestId('workflow-editor');
    await node.waitFor();
    await started.promise;
    await node.focus();
    await page.keyboard.press('Backspace');
    if (intent === 'cancel') await page.keyboard.press('Escape');
    expect(await editor.getAttribute('data-read-only')).toBe('true');
    expect(await node.count()).toBe(1);
    expect(writes).toBe(0);
    release.resolve();
    await expect.poll(() => editor.getAttribute('data-read-only')).toBeNull();
    if (intent === 'keep') {
      await expect.poll(async () => (await read(h, workflow.id)).draft.steps.map(s => s.id), { timeout: 5000 }).toEqual([other.id]);
      expect(writes).toBe(1);
    } else {
      await page.getByTestId('step-' + other.id).focus();
      expect(await node.count()).toBe(1);
      expect(writes).toBe(0);
    }
  } finally {
    release.resolve();
    await page.context().close();
  }
}, 120_000);
