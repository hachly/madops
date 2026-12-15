// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { mkdirSync, readdirSync, statSync } from 'node:fs';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import { acceptanceTemplate } from '../src/acceptance/index.ts';
import type { BrowserPage } from '../src/browser.ts';
import { boot, type Harness } from '../src/index.ts';
import { code, ok, rest } from './attack-records.ts';

let h: Harness;
const LONG = 10 * 60_000;
const MINUTE = 60_000;
const SAM = 'Sam';
const ADMIN = 'Acme Admin';

type Net = 'fake-social' | 'fake-photos';
interface Account {
  id: string;
  name: string;
  label: string;
  ref: string;
  network: Net;
}
const kitchen: Account = { id: '', name: 'Harbourside Ramen Kitchen', label: 'Fake Social', ref: '', network: 'fake-social' };
const profile: Account = { id: '', name: 'Harbourside Ramen', label: 'Fake Photos', ref: '', network: 'fake-photos' };
const fakeOf = (a: Account) => (a.network === 'fake-photos' ? h.fakes.marketing.photos : h.fakes.marketing.social);
const named = (a: Account) => `${a.name} (${a.label})`;

beforeAll(async () => {
  h = await boot({ template: await acceptanceTemplate(), engine: true });
  h.currentStep = 'attack-social-reconnect-notice';
  for (const a of [kitchen, profile]) {
    const made = fakeOf(a).account({ name: a.name });
    const out = ok<{ accounts: { id: string }[] }>(await rest(h, ADMIN).call('social-accounts.connect', { network: a.network, code: made.code }), `connecting ${a.name}`);
    const id = out.accounts[0]?.id;
    if (!id) throw new Error(`no account connected for ${a.name}`);
    a.id = id;
    a.ref = made.ref;
  }
}, LONG);
afterAll(async () => {
  await h?.close();
});

const statusOf = async (a: Account) => ok<{ status: string }>(await rest(h, ADMIN).call('social-accounts.get', { id: a.id }), `reading ${a.name}`).status;

async function takenBack(...accounts: Account[]): Promise<void> {
  const waiting = [];
  for (const a of accounts) if ((await statusOf(a)) !== 'needs-reconnect') waiting.push(a);
  if (waiting.length === 0) return;
  for (const a of waiting) fakeOf(a).revoke(a.ref);
  await h.clock.advance(15 * MINUTE + 5_000);
  for (const a of accounts) expect(await statusOf(a), `guard: ${a.name} needs reconnecting once its read saw the access taken back`).toBe('needs-reconnect');
}

async function reconnected(a: Account): Promise<void> {
  ok(await rest(h, ADMIN).call('social-accounts.connect', { network: a.network, code: fakeOf(a).approve([a.ref]).code }), `connecting ${a.name} again`);
  expect(await statusOf(a), `guard: ${a.name} is connected again`).toBe('connected');
}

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
  const dir = join(logs, newest, 'social-reconnect-notice');
  mkdirSync(dir, { recursive: true });
  return dir;
}

type Theme = 'light' | 'dark';
const WIDTHS = { desktop: { width: 1440, height: 1000 }, phone: { width: 390, height: 844 } } as const;
type Width = keyof typeof WIDTHS;

const mayAnswered = new WeakSet<BrowserPage>();

async function planner(who: string, theme: Theme, width: Width): Promise<BrowserPage> {
  const browser = await h.browser();
  const page = await browser.page({ as: who, subAccount: 'Acme' });
  await page.setViewportSize(WIDTHS[width]);
  await page.addInitScript({ content: `localStorage.setItem('madops.preferences', JSON.stringify({ theme: ${JSON.stringify(theme)} }))` });
  const listed = page.waitForResponse((r) => r.url().includes('/api/social-accounts/list') && r.ok(), { timeout: 60_000 });
  page.on('response', (r) => {
    if (r.url().includes('/api/session/get') && decodeURIComponent(r.url()).includes('social-accounts.connect')) mayAnswered.add(page);
  });
  await page.goto(browser.path('Acme', 'marketing'));
  await listed;
  await page.waitForFunction((t) => (globalThis as unknown as { document: { documentElement: { classList: { contains(c: string): boolean } } } }).document.documentElement.classList.contains(t), theme, { timeout: 30_000 });
  await page.getByRole('heading').first().waitFor({ timeout: 30_000 });
  await page.waitForTimeout(800);
  return page;
}

async function notice(page: BrowserPage) {
  const box = page.getByTestId('social-reconnect-notice');
  if ((await box.count()) === 0) return null;
  for (let i = 0; i < 150 && !mayAnswered.has(page); i++) await page.waitForTimeout(200);
  await page.waitForTimeout(300);
  const paragraphs = box.locator('p');
  return {
    title: ((await paragraphs.nth(0).textContent()) ?? '').trim(),
    description: ((await paragraphs.nth(1).textContent()) ?? '').trim(),
    reconnect: await page.getByTestId('social-reconnect-go').isVisible().catch(() => false),
  };
}

const ONE = {
  title: 'A social account needs signing in again',
  description: `The network took back our access to ${named(kitchen)}. Its scheduled posts wait and go out once it is connected again.`,
};

describe('the Social Planner names the accounts that need signing in again', () => {
  it('nothing shows while every account is connected', async () => {
    expect({ kitchen: await statusOf(kitchen), profile: await statusOf(profile) }, 'guard: both accounts are connected').toEqual({ kitchen: 'connected', profile: 'connected' });
    const page = await planner(ADMIN, 'light', 'desktop');
    try {
      expect(await notice(page), 'no notice while every account is connected').toBeNull();
    } finally {
      await page.close().catch(() => undefined);
    }
  }, LONG);

  for (const theme of ['light', 'dark'] as const) {
    for (const width of ['desktop', 'phone'] as const) {
      it(`${theme}, ${width}: once the network takes our access back, the notice names that page and its network, not the profile still connected, with Reconnect for the Admin`, async () => {
        await takenBack(kitchen);
        const page = await planner(ADMIN, theme, width);
        try {
          await page.getByTestId('social-reconnect-notice').waitFor({ timeout: 30_000 });
          const said = await notice(page);
          console.log(`SOCIAL-RECONNECT ${theme} ${width} ${JSON.stringify(said)}`);
          expect(said, `the notice (${theme}, ${width})`).toEqual({ ...ONE, reconnect: true });
          expect(said?.description, 'the profile still connected is not named').not.toContain(profile.label);
          if (width === 'phone') {
            const box = await page.getByTestId('social-reconnect-notice').boundingBox();
            expect(box !== null && box.x >= 0 && box.x + box.width <= WIDTHS.phone.width + 1, `the notice fits the 390px screen (${JSON.stringify(box)})`).toBe(true);
          }
          await page.screenshot({ path: join(shotDir(), `notice-${theme}-${width}.png`) }).catch(() => undefined);
        } finally {
          await page.close().catch(() => undefined);
        }
      }, LONG);
    }
  }

  it('with both accounts taken back the notice names both, in the plural; one connected again leaves the other named alone', async () => {
    await takenBack(kitchen, profile);
    let page = await planner(ADMIN, 'dark', 'desktop');
    try {
      await page.getByTestId('social-reconnect-notice').waitFor({ timeout: 30_000 });
      const both = await notice(page);
      console.log(`SOCIAL-RECONNECT both ${JSON.stringify(both)}`);
      expect(both?.title, 'the title counts two accounts').toBe('2 social accounts need signing in again');
      const plural = (names: string) => `The networks took back our access to ${names}. Their scheduled posts wait and go out once each is connected again.`;
      expect([plural(`${named(kitchen)}, ${named(profile)}`), plural(`${named(profile)}, ${named(kitchen)}`)], 'the description names both, each with its network').toContain(both?.description);
      await page.screenshot({ path: join(shotDir(), 'notice-both-dark-desktop.png') }).catch(() => undefined);
    } finally {
      await page.close().catch(() => undefined);
    }
    await reconnected(profile);
    page = await planner(ADMIN, 'light', 'desktop');
    try {
      await page.getByTestId('social-reconnect-notice').waitFor({ timeout: 30_000 });
      expect(await notice(page), 'only the page still taken back is named').toEqual({ ...ONE, reconnect: true });
    } finally {
      await page.close().catch(() => undefined);
    }
  }, LONG);

  it("Sam, whose User Role may not manage settings, sees the notice naming the page, and his reconnect call is refused", async () => {
    await takenBack(kitchen);
    const page = await planner(SAM, 'light', 'desktop');
    try {
      await page.getByTestId('social-reconnect-notice').waitFor({ timeout: 30_000 });
      const said = await notice(page);
      console.log(`SOCIAL-RECONNECT Sam ${JSON.stringify(said)}`);
      expect({ title: said?.title, description: said?.description }, 'Sam sees the notice naming the page').toEqual(ONE);
      await page.screenshot({ path: join(shotDir(), 'notice-sam-light-desktop.png') }).catch(() => undefined);
    } finally {
      await page.close().catch(() => undefined);
    }
    const refused = await rest(h, SAM).call('social-accounts.connect', { network: kitchen.network, code: fakeOf(kitchen).approve([kitchen.ref]).code });
    expect(code(refused), "Sam's reconnect call is refused").toBe('forbidden');
    expect(await statusOf(kitchen), 'the page still needs reconnecting').toBe('needs-reconnect');
  }, LONG);

  it('the Admin reconnects through the notice, Settings › Social accounts and the sign-in code, and the notice is gone', async () => {
    await takenBack(kitchen);
    const browser = await h.browser();
    const page = await planner(ADMIN, 'light', 'desktop');
    try {
      await page.getByTestId('social-reconnect-go').click();
      await page.waitForURL((url) => url.pathname.endsWith('/settings/social-accounts'), { timeout: 30_000 });
      const row = page.getByTestId(`social-account-${kitchen.name}`);
      await row.getByRole('button', { name: 'Reconnect', exact: true }).click();
      const dialog = page.getByTestId('connect-dialog');
      await dialog.waitFor({ timeout: 30_000 });
      await dialog.getByTestId('connect-sign-in').click();
      await dialog.getByTestId('connect-code').fill(fakeOf(kitchen).approve([kitchen.ref]).code);
      await dialog.getByTestId('connect-finish').click();
      await dialog.waitFor({ state: 'hidden', timeout: 30_000 });
      expect(await statusOf(kitchen), 'the page is connected again').toBe('connected');
      const listed = page.waitForResponse((r) => r.url().includes('/api/social-accounts/list') && r.ok(), { timeout: 60_000 });
      await page.goto(browser.path('Acme', 'marketing'));
      await listed;
      await page.getByRole('heading').first().waitFor({ timeout: 30_000 });
      await page.waitForTimeout(800);
      expect(await notice(page), 'the notice is gone once every account is connected').toBeNull();
      await page.screenshot({ path: join(shotDir(), 'notice-gone-light-desktop.png') }).catch(() => undefined);
    } finally {
      await page.close().catch(() => undefined);
    }
  }, LONG);
});

describe('Reconnect only for a Role that may connect social accounts', () => {
  for (const [theme, width] of [['light', 'desktop'], ['dark', 'phone']] as const) {
    it(`regression: Sam, whose User Role may not manage settings, sees the notice without a Reconnect button (${theme}, ${width})`, async () => {
      await takenBack(kitchen);
      const page = await planner(SAM, theme, width);
      try {
        await page.getByTestId('social-reconnect-notice').waitFor({ timeout: 30_000 });
        const said = await notice(page);
        console.log(`SOCIAL-RECONNECT Sam ${theme} ${width} ${JSON.stringify(said)}`);
        await page.screenshot({ path: join(shotDir(), `notice-sam-${theme}-${width}.png`) }).catch(() => undefined);
        expect({ said, buttons: await page.getByTestId('social-reconnect-go').count() }, `Sam reads the notice alone (${theme}, ${width})`).toEqual({ said: { ...ONE, reconnect: false }, buttons: 0 });
      } finally {
        await page.close().catch(() => undefined);
      }
    }, LONG);
  }

  it('a Role with every Marketing right but managing settings reads the notice without Reconnect, and its reconnect call is refused; the Admin still gets the button', async () => {
    await takenBack(kitchen);
    const owner = await h.tenant('Owner of Harbor', null);
    const actions = ['view', 'create', 'edit', 'delete', 'export', 'send', 'publish', 'manage-settings'];
    const rights: Record<string, string[]> = {};
    for (const module of ['contacts', 'notes', 'conversations', 'media', 'workflows', 'reporting', 'marketing', 'reputation']) rights[module] = actions.filter((a) => !(module === 'marketing' && a === 'manage-settings'));
    const roleId = (await h.roles.create(owner, { name: 'Social media coordinator', rights })).id;
    if (!roleId) throw new Error('the Role has no id');
    const sam = h.world.user(SAM).id;
    await h.roles.assign(owner, sam, { roleId });
    try {
      const page = await planner(SAM, 'dark', 'desktop');
      try {
        await page.getByTestId('social-reconnect-notice').waitFor({ timeout: 30_000 });
        const said = await notice(page);
        console.log(`SOCIAL-RECONNECT coordinator ${JSON.stringify(said)}`);
        await page.screenshot({ path: join(shotDir(), 'notice-coordinator-dark-desktop.png') }).catch(() => undefined);
        expect({ said, buttons: await page.getByTestId('social-reconnect-go').count() }, 'the coordinator reads the notice alone').toEqual({ said: { ...ONE, reconnect: false }, buttons: 0 });
      } finally {
        await page.close().catch(() => undefined);
      }
      const refused = await rest(h, SAM).call('social-accounts.connect', { network: kitchen.network, code: fakeOf(kitchen).approve([kitchen.ref]).code });
      expect(code(refused), "the coordinator's reconnect call is refused").toBe('forbidden');
    } finally {
      await h.roles.assign(await h.tenant('Owner of Harbor', null), sam, { builtIn: 'user' });
    }
    expect(await statusOf(kitchen), 'the page still needs reconnecting').toBe('needs-reconnect');
    const page = await planner(ADMIN, 'light', 'phone');
    try {
      await page.getByTestId('social-reconnect-notice').waitFor({ timeout: 30_000 });
      expect(await notice(page), 'the Admin still gets Reconnect').toEqual({ ...ONE, reconnect: true });
    } finally {
      await page.close().catch(() => undefined);
    }
  }, LONG);
});
