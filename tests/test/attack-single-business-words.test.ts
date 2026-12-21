// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { randomBytes } from 'node:crypto';
import { afterAll, beforeAll, expect, it } from 'vitest';
import type { Page } from '@playwright/test';
import { acceptanceTemplate } from '../src/acceptance/index.ts';
import { NEUTRAL_HOST, boot, restDriver, type Driver, type Harness, type Outcome } from '../src/index.ts';
import { signIn } from '../src/sign-in.ts';
import { signUpWithCard } from '../src/sign-up.ts';

let h: Harness;
const PASSWORD = 'correct horse battery staple 2026';

beforeAll(async () => {
  h = await boot({ template: await acceptanceTemplate() });
}, 10 * 60_000);
afterAll(async () => {
  await h?.close();
});

const settle = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms));
function ok<T>(outcome: Outcome, what: string): T {
  if (!outcome.ok) throw new Error(`${what}: ${outcome.error.code}: ${outcome.error.message}`);
  return outcome.data as T;
}

const AGENCY_WORDS: [string, RegExp][] = [
  ['Agency view', /agency view/i],
  ['Account scope', /account scope/i],
  ['Sub-account', /sub-?accounts?/i],
  ['clients', /\bclients\b/i],
];

const EXEMPT: [RegExp, RegExp][] = [
  [/\/settings\/agency-switch$/, /[\s\S]*/],
  [/\/settings\/imports$/, /[\s\S]*/],
];
const CLOSE_ACCOUNT = /\/settings\/close-account$/;

async function signedUp(): Promise<{ email: string; host: string }> {
  const email = `owner.${Date.now().toString(36)}@business-words.example`;
  const visitor: Driver = restDriver({
    registry: h.registry,
    client: h.client,
    fetch: (url, init) => h.fetch(url, { ...init, headers: { ...init.headers, 'x-forwarded-for': '198.18.80.7' } }),
    host: NEUTRAL_HOST,
    subAccountId: null,
    token: () => Promise.resolve(null),
  });
  const made = await signUpWithCard(h, visitor, { name: 'Robin', accountName: `Corner Bakery ${randomBytes(3).toString('hex')}`, email, kind: 'single-business' });
  signIn(h).setPasswordFor(made.id, made.email, PASSWORD);
  return { email: made.email, host: made.host };
}

async function signedInTab(s: { email: string; host: string }): Promise<Page> {
  const browser = await h.browser();
  const page = await browser.page({ host: s.host });
  await page.goto(`https://${s.host}/`);
  await page.locator('#sign-in-password').waitFor({ state: 'visible', timeout: 60_000 });
  await page.locator('#sign-in-email').fill(s.email);
  await page.locator('#sign-in-password').fill(PASSWORD);
  await page.locator('[data-testid="sign-in-submit"]').click();
  await page.waitForURL((url) => url.host === s.host && !url.pathname.startsWith('/sign-in') && !url.pathname.startsWith('/oauth/'), { timeout: 60_000 });
  return page;
}

async function textAt(page: Page, path?: string): Promise<string> {
  if (path !== undefined) await page.goto(path);
  await page.locator('main h1, main h2').first().waitFor({ state: 'visible', timeout: 60_000 }).catch(() => undefined);
  await settle(2_500);
  return (await page.locator('body').innerText()).replace(/\s+/g, ' ');
}

async function agencyWordsOn(page: Page, host: string, also: string[] = []): Promise<{ seen: Record<string, string[]>; visited: string[] }> {
  const seen: Record<string, string[]> = {};
  const visited: string[] = [];
  const look = async (path?: string) => {
    let text = await textAt(page, path);
    const at = new URL(page.url()).pathname;
    visited.push(at);
    for (const [where, words] of EXEMPT) if (where.test(at)) text = text.replace(words, '');
    const words = AGENCY_WORDS.filter(([, re]) => re.test(text)).map(([w]) => w);
    if (words.length > 0) seen[at] = words.map((w) => `${w}: …${excerpt(text, AGENCY_WORDS.find(([x]) => x === w)?.[1] ?? /$^/)}…`);
  };
  await look();
  const links = async () =>
    (await Promise.all((await page.locator('a[href]').all()).map(async (a) => new URL((await a.getAttribute('href')) ?? '', page.url()).href))).filter((href) => {
      const url = new URL(href);
      return url.host === host && /settings|billing/.test(url.pathname);
    }).filter((href, i, all) => all.findIndex((other) => new URL(other).pathname === new URL(href).pathname) === i);
  const queue = [...new Set([...also.map((path) => `https://${host}${path}`), ...(await links())])];
  for (let i = 0; i < queue.length && i < 30; i++) {
    const href = queue[i] ?? '';
    if (visited.includes(new URL(href).pathname)) continue;
    await look(href);
    for (const more of await links()) if (!queue.some((q) => new URL(q).pathname === new URL(more).pathname)) queue.push(more);
  }
  return { seen, visited };
}

const excerpt = (text: string, re: RegExp): string => {
  const at = text.search(re);
  return at === -1 ? '' : text.slice(Math.max(0, at - 40), at + 40);
};

let trialSeen: Record<string, string[]> = {};

it('regression: a single business sees no agency words on its sidebar, billing and settings pages, on Free and on its trial', async () => {
  const s = await signedUp();
  const page = await signedInTab(s);
  const noCardSub = /\/s\/([^/]+)/.exec(new URL(page.url()).pathname)?.[1];
  const noCard = await agencyWordsOn(page, s.host, ['/agency/settings/billing', '/agency/settings', ...(noCardSub ? [`/s/${noCardSub}/settings`] : [])]);

  const owner = (await h.signedIn(s.email)).driver('rest');
  ok(await owner.call('billing.subscription.start', { planId: 'studio', paymentMethodToken: 'fake_pm_visa_4242' }), 'starting the Studio Plan with a card');
  const b = ok<{ status: string }>(await owner.call('billing.get', {}), 'reading billing');
  const trialPage = await signedInTab(s);
  const sub = /\/s\/([^/]+)/.exec(new URL(trialPage.url()).pathname)?.[1];
  const trial = await agencyWordsOn(trialPage, s.host, ['/agency/settings/billing', '/agency/settings', ...(sub ? [`/s/${sub}/settings/close-account`] : [])]);

  trialSeen = trial.seen;
  const others = Object.fromEntries(Object.entries(trial.seen).filter(([at]) => !CLOSE_ACCOUNT.test(at)));
  expect({ noCard: noCard.seen, trial: others }, `${JSON.stringify({ noCard: noCard.seen, trial: trial.seen })}; billing ${b.status}; no card visited ${noCard.visited.join(', ')}; trial visited ${trial.visited.join(', ')}`).toEqual({ noCard: {}, trial: {} });
  expect(trial.visited.some((p) => CLOSE_ACCOUNT.test(p)), 'the trial visited the close-account page').toBe(true);
  expect(b.status, 'the trial is running').toMatch(/trial/);
  expect(noCard.visited.some((p) => p.includes('billing')), `no card visited billing: ${noCard.visited.join(', ')}`).toBe(true);
  expect(trial.visited.filter((p) => /settings|billing/.test(p)).length, `trial visited settings and billing: ${trial.visited.join(', ')}`).toBeGreaterThan(1);
}, 8 * 60_000);

it("regression: a single business's close-account page says nothing of clients (\"your clients' Members\")", () => {
  const at = Object.entries(trialSeen).find(([path]) => CLOSE_ACCOUNT.test(path));
  expect(at?.[1] ?? [], JSON.stringify(at)).toEqual([]);
});
