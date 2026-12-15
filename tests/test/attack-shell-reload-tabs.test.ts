// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import type { BrowserPage, HarnessBrowser } from '../src/browser.ts';
import type { Harness } from '../src/index.ts';
import { OWNER, clientTree, prose, template } from './attack-documents-fields.ts';
import { bootPayments } from './attack-payments.ts';

let h: Harness;
let browser: HarnessBrowser;
beforeAll(async () => {
  h = await bootPayments();
  browser = await h.browser();
}, 600_000);
afterAll(async () => {
  await h?.close();
});

const REFUSE_SESSION_STORAGE = `(() => {
  const proto = Storage.prototype;
  const original = { getItem: proto.getItem, setItem: proto.setItem, removeItem: proto.removeItem };
  for (const name of ['getItem', 'setItem', 'removeItem']) {
    proto[name] = function (key, ...rest) {
      if (this === window.sessionStorage && key !== 'madops.session') throw new DOMException('The operation is insecure.', 'SecurityError');
      return original[name].call(this, key, ...rest);
    };
  }
})();`;

async function withPartsGone(refuseStorage: boolean): Promise<{ page: BrowserPage; loads: () => number }> {
  const page = await browser.page({ as: OWNER, subAccount: 'Acme' });
  if (refuseStorage) await page.addInitScript({ content: REFUSE_SESSION_STORAGE });
  const seen = new Set<string>();
  let gone = false;
  await page.route('**/*', async (route) => {
    const request = route.request();
    if (request.resourceType() !== 'script') return route.fallback();
    if (gone && !seen.has(request.url())) return route.abort('failed');
    seen.add(request.url());
    return route.fallback();
  });
  await page.goto(browser.path('Acme', 'contacts'));
  await page.waitForLoadState('networkidle');
  gone = true;
  let documents = 0;
  page.on('request', (request) => {
    if (request.isNavigationRequest() && request.resourceType() === 'document' && request.frame() === page.mainFrame()) documents++;
  });
  return { page, loads: () => documents };
}

async function openPayments(page: BrowserPage): Promise<void> {
  await page.locator(`a[href$="/s/${h.world.subAccount('Acme').id}/payments"]`).first().click();
}

async function afterPartGone(refuseStorage: boolean): Promise<{ reloads: number; broken: boolean; reload: boolean; title: string }> {
  const { page, loads } = await withPartsGone(refuseStorage);
  await openPayments(page);
  await page.waitForTimeout(8_000);
  const reloads = loads();
  const broken = await page.getByTestId('broken-page').isVisible().catch(() => false);
  const reload = await page.getByTestId('broken-page-reload').isVisible().catch(() => false);
  const title = broken ? ((await page.getByTestId('broken-page').innerText().catch(() => '')).split('\n')[0] ?? '') : '';
  return { reloads, broken, reload, title };
}

describe('a part of the app that stays missing', () => {
  it('regression: with session storage refused, the page reloads at most once, then shows BrokenPage with Reload', async () => {
    const seen = await afterPartGone(true);
    expect({ atMostOneReload: seen.reloads <= 1, broken: seen.broken, reload: seen.reload }, `reloads: ${seen.reloads}`).toEqual({ atMostOneReload: true, broken: true, reload: true });
  }, 3 * 60_000);

  it('regression: with session storage refused, BrokenPage says the page was updated, not that it stopped working', async () => {
    const seen = await afterPartGone(true);
    expect(seen.title).toBe('This page was updated');
  }, 3 * 60_000);

  it('with session storage working, the page reloads to mend it, at most twice, then shows BrokenPage saying the page was updated', async () => {
    const seen = await afterPartGone(false);
    expect({ reloaded: seen.reloads >= 1 && seen.reloads <= 2, broken: seen.broken, reload: seen.reload, title: seen.title }, `reloads: ${seen.reloads}`).toEqual({
      reloaded: true,
      broken: true,
      reload: true,
      title: 'This page was updated',
    });
  }, 3 * 60_000);
});

describe("the module's tabs", () => {
  async function lit(path: string): Promise<string[]> {
    const page = await browser.page({ as: OWNER, subAccount: 'Acme' });
    await page.setViewportSize({ width: 1920, height: 1000 });
    await page.goto(browser.path('Acme', path));
    await page.getByTestId('module-header').first().waitFor({ state: 'visible', timeout: 20_000 });
    await page.getByTestId('module-tab-money-documents').waitFor({ state: 'visible', timeout: 20_000 });
    await page.waitForLoadState('networkidle');
    return page
      .locator('[data-testid^="module-tab-"]:has(> a[aria-current="page"])')
      .evaluateAll((tabs) => tabs.map((tab) => (tab as unknown as { getAttribute(n: string): string | null }).getAttribute('data-testid') ?? ''));
  }

  it("regression: a document template's own page lights Documents & contracts, and only it", async () => {
    const t = await template(h, { body: prose(clientTree()) });
    expect(await lit(`payments/documents/templates/${t.id}`)).toEqual(['module-tab-money-documents']);
  }, 3 * 60_000);

  it('a new document template, an address under Documents & contracts, lights that tab alone', async () => {
    expect(await lit('payments/documents/templates/new')).toEqual(['module-tab-money-documents']);
  }, 3 * 60_000);

  it('an exact match lights its own tab: Orders on payments?type=orders, Invoices on payments', async () => {
    expect(await lit('payments?type=orders')).toEqual(['module-tab-money-orders']);
    expect(await lit('payments')).toEqual(['module-tab-payments']);
  }, 3 * 60_000);
});
