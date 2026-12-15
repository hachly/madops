// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { mkdirSync, readdirSync, statSync } from 'node:fs';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import type { Page } from '@playwright/test';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import type { Harness } from '../src/index.ts';
import { OWNER, bootPayments, deliver, ok, rest } from './attack-payments.ts';

const WAIT = 30_000;
const ONBOARDING_HOST = 'connect.fake.example';
const SETTINGS = 'payments/settings/payment-accounts';
const PHONE = { width: 390, height: 844 };

let h: Harness;
beforeAll(async () => {
  h = await bootPayments();
}, 10 * 60_000);
afterAll(async () => {
  await h?.close();
});

interface Listed {
  id: string;
  providerAccountId: string;
  status: string;
  name: string | null;
  country: string | null;
}
const listed = async (subAccount: string): Promise<Listed[]> => ok<{ accounts: Listed[] }>(await rest(h, OWNER, subAccount).call('payments.accounts.list', {}), 'the Payment accounts').accounts;

function shotDir(): string {
  const logs = fileURLToPath(new URL('../../.check/logs/', import.meta.url));
  let newest = '';
  let at = 0;
  try {
    for (const name of readdirSync(logs)) {
      const s = statSync(join(logs, name));
      if (s.isDirectory() && s.mtimeMs > at) {
        at = s.mtimeMs;
        newest = name;
      }
    }
  } catch {
  }
  const dir = join(logs, newest, 'payment-accounts-screen');
  mkdirSync(dir, { recursive: true });
  return dir;
}

async function paymentsPage(subAccount: string, options: { phone?: boolean; theme?: 'light' | 'dark' } = {}): Promise<Page> {
  const browser = await h.browser();
  const page = await browser.page({ as: OWNER, subAccount, ...(options.phone ? { phone: PHONE } : {}) });
  if (!options.phone) await page.setViewportSize({ width: 1440, height: 900 });
  const theme = options.theme ?? 'light';
  await page.addInitScript({ content: `localStorage.setItem('madops.preferences', JSON.stringify({ theme: ${JSON.stringify(theme)} }))` });
  await page.route(`https://${ONBOARDING_HOST}/**`, (route) => route.fulfill({ status: 200, contentType: 'text/html', body: '<p>Onboarding</p>' }));
  await page.goto(browser.path(subAccount, SETTINGS));
  await page.waitForFunction(`document.documentElement.classList.contains(${JSON.stringify(theme)})`, undefined, { timeout: WAIT });
  await page.getByTestId('payment-providers').waitFor({ state: 'visible', timeout: WAIT });
  return page;
}

function connectBodies(page: Page): unknown[] {
  const bodies: unknown[] = [];
  page.on('request', (request) => {
    if (request.method() === 'POST' && new URL(request.url()).pathname.endsWith('/payments/accounts/connect')) bodies.push(request.postDataJSON());
  });
  return bodies;
}

async function connectThroughDialog(page: Page, country: string | null): Promise<URL> {
  await page.getByTestId('connect-payment-account').click({ timeout: WAIT });
  await page.getByTestId('connect-dialog').waitFor({ state: 'visible', timeout: WAIT });
  const picker = page.locator('#connect-country');
  expect(await picker.textContent(), 'the country starts on the business profile').toContain("Business profile's country");
  if (country !== null) {
    await picker.click();
    await page.keyboard.type(country);
    await page.getByRole('option', { name: new RegExp(country) }).first().click({ timeout: WAIT });
    expect(await picker.textContent(), 'the picker shows the country by name').toContain(country);
  }
  const leaving = page.waitForURL((url) => url.host === ONBOARDING_HOST, { timeout: WAIT });
  await page.getByTestId('connect-submit').click({ timeout: WAIT });
  await leaving;
  return new URL(page.url());
}

describe('Connect a Payment account', () => {
  it('a country chosen by its name is sent as its code, and the page goes straight on to the onboarding with its way back', async () => {
    const page = await paymentsPage('Acme');
    try {
      const bodies = connectBodies(page);
      const settingsAt = page.url();
      const landed = await connectThroughDialog(page, 'United Kingdom');
      expect(bodies, 'one connect, with the code of the country chosen').toEqual([{ provider: 'fake', country: 'GB' }]);
      expect(landed.pathname, "the fake provider's onboarding").toMatch(/^\/onboarding\/acct_fake_/);
      expect(landed.searchParams.get('back'), 'with the link back to the page it left').toBe(settingsAt);
      const opened = (await listed('Acme')).find((a) => landed.pathname.endsWith(a.providerAccountId));
      expect([opened?.status, opened?.country], 'the account opened, unfinished, in GB').toEqual(['onboarding', 'GB']);
    } finally {
      await page.close();
    }
  }, 5 * 60_000);

  it('left on "Business profile\'s country", no country is sent, and it still goes straight on to the onboarding', async () => {
    const page = await paymentsPage('Acme');
    try {
      const bodies = connectBodies(page);
      const landed = await connectThroughDialog(page, null);
      expect(bodies, 'one connect, with no country').toEqual([{ provider: 'fake' }]);
      expect(landed.pathname).toMatch(/^\/onboarding\/acct_fake_/);
      expect(landed.searchParams.get('back'), 'with the link back').toContain(`/${SETTINGS}`);
    } finally {
      await page.close();
    }
  }, 5 * 60_000);
});

const OVERFLOW = `(() => {
  const out = [];
  const doc = document.documentElement;
  if (doc.scrollWidth > doc.clientWidth + 1) out.push('the page scrolls sideways: ' + doc.scrollWidth + ' > ' + doc.clientWidth);
  for (const row of document.querySelectorAll('[data-testid="payment-accounts-list"] > li')) {
    const box = row.getBoundingClientRect();
    if (row.scrollWidth > row.clientWidth + 1) out.push('a row is wider than its box: ' + row.textContent);
    for (const part of row.querySelectorAll('button, [data-testid="payment-account-name"], [data-testid="payment-account-state"]')) {
      const r = part.getBoundingClientRect();
      if (r.left < box.left - 1 || r.right > box.right + 1) out.push('"' + part.textContent + '" sticks out of its row');
      if (r.left < 0 || r.right > window.innerWidth + 1) out.push('"' + part.textContent + '" is cut by the window');
    }
  }
  return out;
})()`;

describe('the connected accounts', () => {
  let ready = '';
  let unfinished = '';
  let title = '';

  beforeAll(async () => {
    const cedar = rest(h, OWNER, 'Cedar');
    title = ok<{ providers: { id: string; title: string }[] }>(await cedar.call('payments.providers.list', {}), 'the providers').providers.find((p) => p.id === 'fake')?.title ?? '';
    ready = ok<{ account: { id: string } }>(await cedar.call('payments.accounts.connect', { provider: 'fake', label: 'Cedar Dental Ltd', country: 'GB' }), 'connecting Cedar Dental').account.id;
    ok(await deliver(h, ready, { type: 'account.updated', data: { ready: true, requirements: [], lossesCarriedBy: 'provider' } }), 'its ready event');
    unfinished = ok<{ account: { id: string } }>(await cedar.call('payments.accounts.connect', { provider: 'fake' }), 'connecting again').account.id;
  }, 2 * 60_000);

  for (const theme of ['light', 'dark'] as const) {
    for (const phone of [false, true]) {
      it(`at ${phone ? "a phone's" : "a desktop's"} width in ${theme}: each account named, said in words with one next step, nothing cut off`, async () => {
        const page = await paymentsPage('Cedar', { phone, theme });
        try {
          const rows = page.getByTestId('payment-accounts-list').locator(':scope > li');
          await rows.nth(1).waitFor({ state: 'visible', timeout: WAIT });
          expect(await rows.count(), 'the two accounts').toBe(2);
          const business = page.locator(`[data-testid="payment-accounts-list"] > li[data-account="${ready}"]`);
          const second = page.locator(`[data-testid="payment-accounts-list"] > li[data-account="${unfinished}"]`);
          expect(await business.getByTestId('payment-account-name').textContent(), 'named as the provider holds it').toBe('Cedar Dental Ltd');
          expect(await business.textContent(), 'with its provider and country').toMatch(new RegExp(`${title} · United Kingdom`));
          expect(await business.getByText('Default', { exact: true }).count(), 'marked the default').toBe(1);
          expect(await business.getByTestId('payment-account-state').textContent()).toBe('Ready to take payments');
          expect([await business.getByTestId('payment-account-make-default').count(), await business.getByTestId('continue-payment-account').count(), await business.getByTestId('payment-account-more').count()], 'no step left for the default: only its menu').toEqual([0, 0, 1]);
          expect(await second.getByTestId('payment-account-name').textContent(), 'an unnamed one by its provider').toBe(`${title} account`);
          expect(await second.getByTestId('payment-account-state').textContent(), 'said to be unfinished beside the ready one').toBe('Not finished, and Cedar Dental Ltd already takes payments. Remove this one if it was started by mistake.');
          expect((await second.getByRole('button').allTextContents()).map((s) => s.trim()), 'Remove, beside finishing it').toEqual(['Remove', 'Finish setup']);
          expect(await page.getByText(/still needs \d+ details/).count(), 'no count of the provider’s fields').toBe(0);
          expect(await page.evaluate<string[]>(OVERFLOW), 'nothing overflows').toEqual([]);
          await page.screenshot({ path: join(shotDir(), `accounts-${phone ? 'phone' : 'desktop'}-${theme}.png`), fullPage: true }).catch(() => undefined);
        } finally {
          await page.close();
        }
      }, 5 * 60_000);
    }
  }

  it('Remove asks first, then disconnects only the unfinished account, which moves out of the list', async () => {
    const page = await paymentsPage('Cedar');
    try {
      const disconnects: unknown[] = [];
      page.on('request', (request) => {
        if (request.method() === 'POST' && new URL(request.url()).pathname.endsWith('/payments/accounts/disconnect')) disconnects.push(request.postDataJSON());
      });
      const second = page.locator(`[data-testid="payment-accounts-list"] > li[data-account="${unfinished}"]`);
      await second.getByTestId('payment-account-remove').click({ timeout: WAIT });
      const asked = page.getByTestId('payment-account-disconnect');
      await asked.waitFor({ state: 'visible', timeout: WAIT });
      expect(await asked.getByRole('heading').first().textContent()).toBe(`Remove this unfinished ${title} account?`);
      expect(disconnects, 'nothing sent before it is confirmed').toEqual([]);
      await asked.getByTestId('payment-account-disconnect-confirm').click();
      await second.waitFor({ state: 'detached', timeout: WAIT });
      expect(disconnects, 'one disconnect, of the unfinished account').toEqual([{ id: unfinished }]);
      const now = await listed('Cedar');
      expect(now.map((a) => [a.id, a.status]).sort(), 'the business still ready, the unfinished one disconnected').toEqual([[ready, 'ready'], [unfinished, 'disconnected']].sort());
      expect(await page.getByTestId('payment-accounts-list').locator(':scope > li').count(), 'one account left in the list').toBe(1);
      await page.getByTestId('payment-accounts-gone-toggle').click();
      expect(await page.getByTestId('payment-accounts-gone').locator(':scope > li').count(), 'the disconnected one, apart').toBe(1);
    } finally {
      await page.close();
    }
  }, 5 * 60_000);
});
