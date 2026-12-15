// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { Expect } from '../../tests/src/acceptance/types.ts';
import type { Harness } from '../../tests/src/boot.ts';
import type { BrowserPage } from '../../tests/src/browser.ts';

const WAIT = 20_000;

const OURS = /mados|madops/i;

export interface Look {
  name: string;
  logoUrl: string | null;
  faviconUrl: string | null;
  primary: string;
}

export async function onHost(h: Harness, host: string, path = '/'): Promise<BrowserPage> {
  const page = await (await h.browser()).page({ host });
  await page.goto(`https://${host}${path}`);
  return page;
}

export const accentOf = (page: BrowserPage) =>
  page.evaluate(() => {
    const w = globalThis as unknown as { document: { documentElement: unknown }; getComputedStyle(element: unknown): { getPropertyValue(name: string): string } };
    return w.getComputedStyle(w.document.documentElement).getPropertyValue('--accent').trim().toLowerCase();
  });

const loaded = (page: BrowserPage, selector: string) =>
  page
    .locator(selector)
    .first()
    .evaluate((img) => {
      const shown = img as unknown as { complete: boolean; naturalWidth: number };
      return shown.complete && shown.naturalWidth > 0;
    })
    .catch(() => false);

const titled = (page: BrowserPage, name: string) =>
  page.waitForFunction((n) => (globalThis as unknown as { document: { title: string } }).document.title.includes(n), name, { timeout: WAIT }).then(
    () => undefined,
    () => undefined,
  );

export async function expectSignInShows(h: Harness, expect: Expect, host: string, look: Look, what: string): Promise<BrowserPage> {
  const page = await onHost(h, host);
  const reached = await page.waitForURL(/\/sign-in\?authRequest=/, { timeout: WAIT }).then(() => true, () => false);
  expect.ok(reached, `${what}: signed out, the root of ${host} goes to its sign-in page (/sign-in?authRequest=), got ${page.url()}`);
  await page.locator('#sign-in-email').waitFor({ state: 'visible', timeout: WAIT }).catch(() => undefined);
  await titled(page, look.name);
  const text = await page.locator('main').first().innerText().catch(() => '');
  const title = await page.title();
  expect.ok(text.includes(look.name) && title.includes(look.name), `${what}: the sign-in page names ${look.name} in the page and its title: ${JSON.stringify({ title, text: text.slice(0, 160) })}`);
  expect.ok(!OURS.test(`${text} ${title}`), `${what}: the sign-in page never shows our name: ${JSON.stringify({ title, text: text.slice(0, 160) })}`);
  const logo = await page.locator('main img').first().getAttribute('src', { timeout: WAIT }).catch(() => null);
  expect.equal(logo, look.logoUrl, `${what}: the sign-in page shows ${look.name}'s logo`);
  expect.ok(await loaded(page, 'main img'), `${what}: the logo loads`);
  const icon = await page.locator('link#brand-icon').getAttribute('href', { timeout: WAIT }).catch(() => null);
  expect.equal(icon, look.faviconUrl, `${what}: the tab shows ${look.name}'s favicon`);
  expect.equal(await accentOf(page), look.primary.toLowerCase(), `${what}: the page wears ${look.name}'s main colour`);
  return page;
}

export async function accentAfterReload(page: BrowserPage, name: string): Promise<string> {
  await page.reload();
  await page.locator('#sign-in-email').waitFor({ state: 'visible', timeout: WAIT }).catch(() => undefined);
  await titled(page, name);
  return accentOf(page);
}

export async function expectNotFoundShows(h: Harness, expect: Expect, host: string, look: Look, what: string): Promise<void> {
  const page = await onHost(h, host, '/no-such-page');
  const named = await page.getByTestId('not-found-brand').innerText({ timeout: WAIT }).catch(() => '');
  await titled(page, look.name);
  const title = await page.title();
  const body = await page.locator('body').innerText().catch(() => '');
  expect.ok(named.includes(look.name), `${what}: the not-found page names ${look.name}: ${JSON.stringify(named)}`);
  expect.equal(title, `Page not found · ${look.name}`, `${what}: its title names ${look.name}`);
  expect.ok(!OURS.test(`${body} ${title}`), `${what}: it never shows our name`);
  expect.equal(await page.getByTestId('not-found-home').getAttribute('href', { timeout: WAIT }).catch(() => null), '/sign-in', `${what}: its way on is sign-in`);
}

export async function expectPortalSignInShows(h: Harness, expect: Expect, host: string, slug: string, look: Look, what: string): Promise<void> {
  const page = await onHost(h, host, `/portal/${slug}/sign-in`);
  const mark = page.getByTestId('member-sign-in-brand');
  await mark.waitFor({ state: 'visible', timeout: WAIT }).catch(() => undefined);
  await page.getByTestId('member-email').waitFor({ state: 'visible', timeout: WAIT }).catch(() => undefined);
  await titled(page, look.name);
  const named = await mark.innerText().catch(() => '');
  const logo = await mark.locator('img').first().getAttribute('src', { timeout: WAIT }).catch(() => null);
  const heading = (await page.locator('h1').first().innerText().catch(() => '')).trim();
  const title = await page.title();
  const body = await page.locator('body').innerText().catch(() => '');
  expect.ok(named.includes(look.name), `${what}: the portal's sign-in names ${look.name} by its logo: ${JSON.stringify(named)}`);
  expect.equal(logo, look.logoUrl, `${what}: with ${look.name}'s logo`);
  expect.ok(await loaded(page, '[data-testid="member-sign-in-brand"] img'), `${what}: the logo loads`);
  expect.equal([heading, title], [`Sign in to ${look.name}`, `Sign in to ${look.name}`], `${what}: the heading and the tab read 'Sign in to ${look.name}'`);
  expect.ok(!OURS.test(`${body} ${title}`), `${what}: it never shows our name`);
  const form: string[] = [];
  for (const id of ['member-email', 'member-sign-in-submit', 'member-magic-link', 'member-forgot']) if (await page.getByTestId(id).isVisible()) form.push(id);
  expect.equal(form, ['member-email', 'member-sign-in-submit', 'member-magic-link', 'member-forgot'], `${what}: the page asks the Member to sign in`);
}
