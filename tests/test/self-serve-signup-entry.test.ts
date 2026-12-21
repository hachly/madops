// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { afterAll, beforeAll, expect, it } from 'vitest';
import { acceptanceTemplate } from '../src/acceptance/index.ts';
import { boot, NEUTRAL_HOST, type Harness } from '../src/index.ts';

let h: Harness;
beforeAll(async () => { h = await boot({ template: await acceptanceTemplate() }); }, 120_000);
afterAll(async () => { await h?.close(); });

it('gives a new or returning customer directions before operator sign-in on the signup host', async () => {
  const page = await (await h.browser()).page({ host: NEUTRAL_HOST, phone: { width: 390, height: 844 } });
  try {
    await page.goto(`https://${NEUTRAL_HOST}/`);
    const signup = page.getByRole('link', { name: 'Create your account' });
    const email = page.getByRole('textbox', { name: 'Email' });
    const passkey = page.getByRole('button', { name: /sign in with a passkey/i });
    await signup.waitFor();
    await email.waitFor();
    await passkey.waitFor();
    const returning = page.getByText(/sign-in link.*(?:welcome email|invitation)/i);
    const entry = await signup.boundingBox();
    const help = await returning.boundingBox({ timeout: 5000 });
    const operator = await email.boundingBox();
    if (!entry || !help || !operator) throw Error('Signup, returning customer help and operator email must be visible');
    expect(Math.max(entry.y + entry.height, help.y + help.height)).toBeLessThanOrEqual(operator.y);
    expect(await email.and(page.locator(':focus')).count()).toBe(0);
    await page.keyboard.press('Tab');
    expect(await signup.and(page.locator(':focus')).count()).toBe(1);
    await page.keyboard.press('Enter');
    await page.getByTestId('sign-up-identity').waitFor();
    expect(new URL(page.url()).pathname).toBe('/sign-up');
  } finally { await page.context().close(); }
});

it('keeps operator passkey sign-in when public signup is disabled on the install host', async () => {
  const closed = await boot({ template: await acceptanceTemplate(), empty: true });
  try {
    const page = await (await closed.browser()).page({ host: NEUTRAL_HOST });
    await page.goto(`https://${NEUTRAL_HOST}/`);
    const email = page.getByRole('textbox', { name: 'Email' });
    const passkey = page.getByRole('button', { name: /sign in with a passkey/i });
    await email.waitFor();
    await passkey.waitFor();
    expect(await page.getByRole('link', { name: 'Create your account' }).count()).toBe(0);
    expect(await page.locator('input[type="password"]').count()).toBe(0);
    await email.fill('operator@closed-install.example');
    await page.keyboard.press('Tab');
    expect(await passkey.and(page.locator(':focus')).count()).toBe(1);
  } finally { await closed.close(); }
});

it('keeps a returning business owner on their branded email and password sign-in', async () => {
  const host = h.world.brand('Harbor Digital').host;
  const page = await (await h.browser()).page({ host });
  try {
    await page.goto(`https://${host}/`);
    const email = page.getByRole('textbox', { name: 'Email' });
    const password = page.locator('#sign-in-password');
    await email.waitFor();
    await password.waitFor();
    expect(new URL(page.url()).hostname).toBe(host);
    expect(await page.getByRole('link', { name: 'Create your account' }).count()).toBe(0);
    await email.focus();
    await page.keyboard.press('Tab');
    expect(await page.getByTestId('sign-in-forgot').and(page.locator(':focus')).count()).toBe(1);
    await page.keyboard.press('Tab');
    expect(await password.and(page.locator(':focus')).count()).toBe(1);
  } finally { await page.context().close(); }
});
