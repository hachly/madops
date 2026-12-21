// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { expect, it } from 'vitest';
import { NEUTRAL_HOST, boot } from '../src/index.ts';

it('lets a first agency discover account creation from the public root and keeps operator sign-in available', async () => {
  const h = await boot();
  try {
    const browser = await h.browser();
    const page = await browser.page({ host: NEUTRAL_HOST });
    try {
      await page.goto('https://' + NEUTRAL_HOST + '/');
      await page.getByRole('button', { name: /sign in with a passkey/i }).waitFor();
      const create = page.getByRole('link', { name: /create.*account|sign up/i });
      await create.waitFor({ timeout: 5_000 });
      await create.click();
      expect(new URL(page.url()).hostname).toBe(NEUTRAL_HOST);
      await page.getByRole('heading', { name: 'Create your Account' }).waitFor();
      await page.getByTestId('sign-up-email').waitFor();
    } finally { await page.context().close(); }
    const host = h.world.brand('Harbor Digital').host;
    const branded = await browser.page({ host });
    try {
      await branded.goto('https://' + host + '/');
      await branded.locator('input[type=password]').waitFor();
      expect(await branded.getByRole('link', { name: /create.*account|sign up/i }).count()).toBe(0);
    } finally { await branded.context().close(); }
  } finally { await h.close(); }
}, 120_000);

it('keeps the neutral passkey entry usable when public account creation is disabled', async () => {
  const h = await boot({ empty: true });
  try {
    const page = await (await h.browser()).page({ host: NEUTRAL_HOST });
    try {
      await page.goto('https://' + NEUTRAL_HOST + '/');
      await page.getByRole('button', { name: /sign in with a passkey/i }).waitFor();
      await page.waitForLoadState('networkidle');
      expect(await page.getByRole('link', { name: /create.*account|sign up/i }).count()).toBe(0);
    } finally { await page.context().close(); }
  } finally { await h.close(); }
}, 120_000);
