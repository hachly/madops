// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { expect, it } from 'vitest';
import { boot } from '../src/index.ts';
import { OWNER, connectNumber, contact, stored, textIn } from './attack-conversations.ts';

it('a repeated keyboard shortcut submits one comment and the reply keeps the next draft', async () => {
  const h = await boot();
  const release = Promise.withResolvers<void>();
  try {
    const number = await connectNumber(h, 'Acme');
    const sender = await contact(h);
    if (!sender.phone) throw new Error('Expected a phone number');
    const question = 'Can we reschedule the visit?';
    expect(await textIn(h, sender.phone, number.number, question)).toBe(200);
    const [message] = await stored(h, question);
    if (!message) throw new Error('The incoming message was not saved');
    const browser = await h.browser();
    const page = await browser.page({ as: OWNER, subAccount: 'Acme' });
    let calls = 0;
    const adding = (url: URL) => url.pathname === '/api/conversations/comments/add';
    await page.route(adding, async (route) => {
      calls++;
      await release.promise;
      await route.continue();
    });
    await page.goto(browser.path('Acme', 'conversations/' + message.conversation_id));
    await page.getByTestId('mode-comment').click();
    const body = page.getByTestId('composer-body');
    const first = 'Move it to Wednesday.';
    const next = 'Check the arrival time.';
    await body.fill(first);
    const started = page.waitForRequest((r) => adding(new URL(r.url())));
    await body.press('Control+Enter');
    await started;
    await body.press('Control+Enter');
    await body.fill(next);
    release.resolve();
    await page.getByTestId('thread').getByText(first, { exact: true }).first().waitFor();
    expect(calls).toBe(1);
    expect(await body.inputValue()).toBe(next);
  } finally {
    release.resolve();
    await h.close();
  }
}, 120_000);
