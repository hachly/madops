// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { randomUUID } from 'node:crypto';
import { readdirSync, readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import { acceptanceTemplate } from '../src/acceptance/index.ts';
import { boot, type Driver, type Harness, type Outcome } from '../src/index.ts';
import type { BrowserPage } from '../src/browser.ts';
import { asRole } from './attack-records.ts';

const OWNER = 'Owner of Harbor';
const ACME_ADMIN = 'Acme Admin';
const WAIT = 30_000;
const WIDE = { width: 1440, height: 900 };
const PHONE = { width: 390, height: 844 };
const ASIDE = 'aside[data-menu]';
const SEARCH = 'input[role="combobox"][aria-controls]';

let h: Harness;
beforeAll(async () => {
  h = await boot({ template: await acceptanceTemplate() });
}, 10 * 60_000);
afterAll(async () => {
  await h?.close();
});

const sub = (name: string): string => h.world.subAccount(name).id;
const rest = (who: string, place: string | null): Driver => h.as(who, { subAccount: place }).driver('rest');
const code = (outcome: Outcome): string => (outcome.ok ? 'ok' : outcome.error.code);
const why = (outcome: Outcome): string => (outcome.ok ? `ok ${JSON.stringify(outcome.data).slice(0, 200)}` : `${outcome.error.code}: ${outcome.error.message}`);
const tag = (): string => randomUUID().slice(0, 6);
function ok<T = Record<string, unknown>>(outcome: Outcome, what: string): T {
  if (!outcome.ok) throw new Error(`${what}: ${JSON.stringify(outcome.error)}`);
  return outcome.data as T;
}

const WORDS: Record<string, string> = (() => {
  const dir = fileURLToPath(new URL('../../apps/web/src/locales/en/', import.meta.url));
  const all: Record<string, string> = {};
  for (const file of readdirSync(dir).filter((f) => f.endsWith('.json'))) Object.assign(all, JSON.parse(readFileSync(dir + file, 'utf8')) as Record<string, string>);
  return all;
})();
const word = (key: string): string => {
  const w = WORDS[key];
  if (w === undefined) throw new Error(`no English words for ${key}`);
  return w;
};

async function until(check: () => boolean | Promise<boolean>, ms = WAIT): Promise<boolean> {
  const end = Date.now() + ms;
  while (Date.now() < end) {
    if (await Promise.resolve().then(check).catch(() => false)) return true;
    await new Promise((resolve) => setTimeout(resolve, 250));
  }
  return false;
}
const pause = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms));

interface Reach {
  command: string;
  words: string;
  path: string;
  marker?: string;
}

const p = (command: string, words: string, path: string, marker?: string): Reach => ({ command, words: word(words), path, ...(marker ? { marker } : {}) });

const MARKETING: Reach[] = [
  p('area-marketing-all', 'marketing.type.all', 'marketing', 'marketing-page'),
  p('area-marketing-social', 'marketing.command.social', 'marketing?type=social', 'marketing-page'),
  p('area-marketing-queues', 'marketing.type.queues', 'marketing?type=queues', 'marketing-page'),
  p('area-marketing-feeds', 'marketing.type.feeds', 'marketing?type=feeds', 'marketing-page'),
  p('area-marketing-templates', 'marketing.type.templates', 'marketing?type=templates', 'marketing-page'),
  p('area-marketing-statistics', 'marketing.command.statistics', 'marketing?type=statistics', 'marketing-page'),
  p('area-marketing-emails', 'marketing.command.emails', 'marketing?type=email', 'marketing-page'),
  p('area-marketing-email-rss', 'marketing.type.email-rss', 'marketing?type=email-rss', 'marketing-page'),
  p('area-marketing-ads', 'ads.command', 'marketing/ads'),
  p('area-marketing-ad-calendar', 'marketing.command.adCalendar', 'marketing?type=ad', 'marketing-page'),
  p('area-marketing-audiences', 'marketing.type.audiences', 'marketing?type=audiences', 'marketing-page'),
  p('area-marketing-trigger-links', 'marketing.type.trigger-links', 'marketing?type=trigger-links', 'marketing-page'),
  p('area-marketing-affiliates', 'marketing.command.affiliates', 'marketing?type=affiliates', 'marketing-page'),
  p('area-marketing-prospecting', 'marketing.command.prospecting', 'marketing?type=prospecting', 'marketing-page'),
];
const MARKETING_APPROVALS = p('area-marketing-approvals', 'marketing.command.approvals', 'marketing?mine=true&view=list', 'marketing-page');
const PARTS = ['courses', 'offers', 'members', 'communities', 'events', 'certificates', 'pages', 'videos', 'reviews', 'reports', 'points'] as const;
const MEMBERSHIPS: Reach[] = PARTS.map((part) => p(`area-portal-${part}`, `portal.part.${part}`, part === 'courses' ? 'memberships' : `memberships/${part}`, `portal-part-${part}`));
const PAYMENTS: Reach[] = [
  p('area-money-invoices', 'money.command.invoices', 'payments', 'payments-page'),
  ...(['recurring', 'estimates', 'documents', 'orders', 'checkouts', 'subscriptions', 'links', 'transactions', 'products', 'coupons'] as const).map((type) =>
    p(`area-money-${type}`, `money.command.${type}`, `payments?type=${type}`, 'payments-page'),
  ),
  p('area-money-document-templates', 'money.command.documentTemplates', 'payments?type=document-templates', 'payments-page'),
  p('area-money-gift-cards', 'money.command.giftCards', 'payments?type=gift-cards', 'payments-page'),
  p('area-money-payments-settings', 'money.command.paymentsSettings', 'payments/settings/payment-invoices'),
  p('area-money-integrations', 'money.command.integrations', 'payments/settings/payment-accounts'),
];
const REPORTING: Reach[] = [p('area-money-reports', 'money.command.reports', 'reporting', 'reporting-page')];
const AI: Reach[] = [
  p('ai-agents', 'module.ai-agents', 'ai-agents', 'ai-agents-list'),
  p('area-ai-knowledge', 'ai.command.knowledge', 'ai-agents?type=knowledge'),
  p('area-ai-routines', 'ai.command.routines', 'ai-agents?type=routine'),
];
const MOVED: Reach[] = [p('settings-assistant', 'settings.section.assistant', 'settings/assistant')];
const AUTOMATION: Reach[] = [p('automation', 'module.automation', 'automation')];
const MODULES: Record<string, Reach[]> = { marketing: MARKETING, memberships: MEMBERSHIPS, payments: PAYMENTS, reporting: REPORTING, 'ai-agents': AI, automation: AUTOMATION };

async function opened(who: string, place: string, path: string, viewport = WIDE): Promise<BrowserPage> {
  const browser = await h.browser();
  const page = await browser.page({ as: who, subAccount: place });
  await page.setViewportSize(viewport);
  await page.goto(browser.path(place, path));
  if (viewport.width >= 768) await page.locator(`${ASIDE} a[data-module="settings"]`).waitFor({ state: 'visible', timeout: WAIT });
  else await page.getByTestId('menu-toggle').waitFor({ state: 'visible', timeout: WAIT });
  await page.waitForLoadState('networkidle', { timeout: 10_000 }).catch(() => undefined);
  return page;
}

const rel = (place: string, href: string): string => {
  const prefix = `/s/${sub(place)}/`;
  return href.startsWith(prefix) ? href.slice(prefix.length) : href;
};

async function tabReach(page: BrowserPage, place: string): Promise<Set<string>> {
  type El = { getAttribute(name: string): string | null };
  const header = page.getByTestId('module-header');
  await header.waitFor({ state: 'visible', timeout: WAIT });
  await page.waitForLoadState('networkidle').catch(() => undefined);
  await pause(600);
  const found = new Set<string>();
  for (const href of await header.locator('nav > div[data-testid^="module-tab-"] > a').evaluateAll((els: El[]) => els.map((e) => e.getAttribute('href') ?? ''))) found.add(rel(place, href));
  const triggers = header.locator('button[data-testid^="module-tab-menu-"], button[data-testid="module-tab-more"]');
  const n = await triggers.count();
  for (let i = 0; i < n; i++) {
    const trigger = triggers.nth(i);
    if (!(await trigger.isVisible())) continue;
    await trigger.click({ timeout: WAIT });
    const menu = page.getByRole('menu');
    await menu.waitFor({ state: 'visible', timeout: WAIT });
    for (const href of await menu.locator('a[href]').evaluateAll((els: El[]) => els.map((e) => e.getAttribute('href') ?? ''))) found.add(rel(place, href));
    await page.keyboard.press('Escape');
    await menu.waitFor({ state: 'detached', timeout: WAIT });
  }
  return found;
}

function lands(page: BrowserPage, place: string, path: string): boolean {
  const url = new URL(page.url());
  const [bare = '', query = ''] = path.split('?');
  if (url.pathname !== `/s/${sub(place)}/${bare}`) return false;
  return [...new URLSearchParams(query)].every(([k, v]) => url.searchParams.get(k) === v);
}

async function clickTo(page: BrowserPage, place: string, target: Reach): Promise<string> {
  const href = `/s/${sub(place)}/${target.path}`;
  const header = page.getByTestId('module-header');
  await header.waitFor({ state: 'visible', timeout: WAIT });
  await page.waitForLoadState('networkidle', { timeout: 10_000 }).catch(() => undefined);
  await pause(300);
  const direct = header.locator(`nav > div[data-testid^="module-tab-"] > a[href="${href}"]`);
  const tabbed = (await direct.count()) > 0 && (await direct.first().isVisible()) && (await direct.first().click({ timeout: 5_000 }).then(() => true, () => false));
  if (!tabbed) {
    const triggers = header.locator('button[data-testid^="module-tab-menu-"], button[data-testid="module-tab-more"]');
    let clicked = false;
    for (let i = 0; i < (await triggers.count()) && !clicked; i++) {
      const trigger = triggers.nth(i);
      if (!(await trigger.isVisible())) continue;
      await trigger.click({ timeout: WAIT });
      const menu = page.getByRole('menu');
      await menu.waitFor({ state: 'visible', timeout: WAIT });
      const item = menu.locator(`a[href="${href}"]`);
      if ((await item.count()) > 0) {
        await item.first().click();
        clicked = true;
      } else {
        await page.keyboard.press('Escape');
        await menu.waitFor({ state: 'detached', timeout: WAIT });
      }
    }
    if (!clicked) return `no tab, tab menu or More offers ${target.path}: ${await header.innerText().catch(() => '')}`;
  }
  if (!(await until(() => lands(page, place, target.path), 15_000))) return `landed on ${page.url()}`;
  if (target.marker && !(await page.getByTestId(target.marker).first().waitFor({ state: 'visible', timeout: WAIT }).then(() => true, () => false))) return `no ${target.marker} on ${page.url()}`;
  if ((await page.getByText('Page not found').count()) > 0) return `Page not found at ${page.url()}`;
  return 'ok';
}

async function viaSearch(page: BrowserPage, place: string, target: Reach): Promise<string> {
  await page.keyboard.press('ControlOrMeta+k');
  const box = page.locator(SEARCH);
  await box.waitFor({ state: 'visible', timeout: WAIT });
  await box.fill(target.words);
  const option = page.locator(`[role="option"][id$="-${target.command}"]`);
  if (!(await option.first().waitFor({ state: 'visible', timeout: 10_000 }).then(() => true, () => false))) {
    const listed = await page.getByRole('listbox').innerText().catch(() => '');
    await page.keyboard.press('Escape');
    return `⌘K lists no ${target.command} for "${target.words}": ${listed.replace(/\s+/g, ' ').slice(0, 300)}`;
  }
  await option.first().click();
  if (!(await until(() => lands(page, place, target.path), 15_000))) return `landed on ${page.url()}`;
  if (target.marker && !(await page.getByTestId(target.marker).first().waitFor({ state: 'visible', timeout: WAIT }).then(() => true, () => false))) return `no ${target.marker} on ${page.url()}`;
  return 'ok';
}

async function litRows(page: BrowserPage): Promise<string[]> {
  type El = { getAttribute(name: string): string | null };
  return page
    .locator(`${ASIDE} [data-testid="menu-scroll"] [aria-current="page"]:not([data-recent])`)
    .evaluateAll((els: El[]) => els.map((e) => e.getAttribute('data-module') ?? e.getAttribute('data-menu-link') ?? `?${e.getAttribute('href') ?? ''}`));
}

async function crumbMenu(page: BrowserPage, testId: 'module-group-crumb' | 'module-crumb'): Promise<{ places: string[]; pages: string[]; text: string }> {
  type El = { getAttribute(name: string): string | null };
  await page.getByTestId(testId).click({ timeout: WAIT });
  const menu = page.getByRole('menu');
  await menu.waitFor({ state: 'visible', timeout: WAIT });
  const places = await menu.locator('[data-crumb-place]').evaluateAll((els: El[]) => els.map((e) => e.getAttribute('data-crumb-place') ?? ''));
  const pages = await menu.locator('[data-crumb-page]').evaluateAll((els: El[]) => els.map((e) => e.getAttribute('data-crumb-page') ?? ''));
  const text = (await menu.innerText()).replace(/\s+/g, ' ');
  await page.keyboard.press('Escape');
  await menu.waitFor({ state: 'detached', timeout: WAIT });
  return { places, pages, text };
}

interface Item {
  key: string;
  hidden?: boolean;
}
type Entry = { type: 'item'; key: string; hidden?: boolean } | { type: 'group'; id: string; label: string; hidden?: boolean; items: Item[] };

function defaultEntries(): Entry[] {
  const items = (...keys: string[]): Item[] => keys.map((key) => ({ key, hidden: false }));
  return [
    { type: 'item', key: 'home', hidden: false },
    { type: 'item', key: 'conversations', hidden: false },
    { type: 'group', id: 'crm', label: 'CRM', hidden: false, items: items('contacts', 'companies', 'opportunities', 'tasks', 'calendars') },
    { type: 'group', id: 'ai', label: 'AI', hidden: false, items: items('ai-agents') },
    { type: 'group', id: 'automation', label: 'Automation', hidden: false, items: items('automation') },
    { type: 'group', id: 'marketing', label: 'Marketing', hidden: false, items: items('marketing') },
    { type: 'item', key: 'reputation', hidden: false },
    { type: 'group', id: 'sites', label: 'Sites', hidden: false, items: items('sites') },
    { type: 'item', key: 'media', hidden: false },
    { type: 'group', id: 'reporting', label: 'Reporting', hidden: false, items: items('reporting') },
    { type: 'group', id: 'commerce', label: 'Commerce', hidden: false, items: items('payments') },
    { type: 'group', id: 'client-apps', label: 'Client Apps', hidden: false, items: items('memberships') },
    { type: 'item', key: 'marketplace', hidden: false },
  ];
}
const withGroupItems = (id: string, keys: string[]): Entry[] => defaultEntries().map((e) => (e.type === 'group' && e.id === id ? { ...e, items: keys.map((key) => ({ key, hidden: false })) } : e));
const DEFAULT_PLACES = ['home', 'conversations', 'crm', 'ai', 'automation', 'marketing', 'reputation', 'sites', 'media', 'reporting', 'commerce', 'client-apps', 'marketplace'];

async function withLayout(entries: Entry[], place: string, fn: () => Promise<void>): Promise<void> {
  const harbor = rest(OWNER, null);
  const layout = ok<{ id: string }>(await harbor.call('menu.layouts.create', { name: `One home ${tag()}`, entries }), 'adding a layout');
  ok(await harbor.call('menu.layouts.assign', { layoutId: layout.id, subAccountIds: [sub(place)] }), `assigning the layout to ${place}`);
  try {
    await fn();
  } finally {
    ok(await harbor.call('menu.layouts.assign', { layoutId: null, subAccountIds: [sub(place)] }), `${place} back on the Default layout`);
  }
}

describe('no page lost', () => {
  for (const [module, pages] of Object.entries(MODULES)) {
    for (const [width, viewport] of [
      ['1440px', WIDE],
      ['390px', PHONE],
    ] as const) {
      it(`${module} at ${width}: every page it had before is offered by the tab row and lands where it should when clicked`, async () => {
        const page = await opened(OWNER, 'Acme', module, viewport);
        try {
          const offered = await tabReach(page, 'Acme');
          const wanted = pages.length > 1 ? pages : [];
          expect(wanted.filter((t) => !offered.has(t.path)).map((t) => t.path), `${module} at ${width}: offered ${JSON.stringify([...offered])}`).toEqual([]);
          if (viewport.width < 768) {
            const over = await page.evaluate<number>('document.documentElement.scrollWidth - window.innerWidth');
            expect(over, `${module} at ${width} scrolls sideways by ${over}px`).toBeLessThanOrEqual(1);
          }
          const landed: Record<string, string> = {};
          for (const target of wanted) {
            await page.goto((await h.browser()).path('Acme', module));
            landed[target.path] = await clickTo(page, 'Acme', target);
          }
          expect(Object.entries(landed).filter(([, v]) => v !== 'ok'), `${module} at ${width}`).toEqual([]);
        } finally {
          await page.close();
        }
      }, 10 * 60_000);
    }
  }

  it("Marketing's tab row no longer repeats Campaigns waiting for my approval, and its page keeps the one filter (Waiting for my approval)", async () => {
    const page = await opened(OWNER, 'Acme', 'marketing');
    try {
      const offered = await tabReach(page, 'Acme');
      expect(offered.has(MARKETING_APPROVALS.path), `offered ${JSON.stringify([...offered])}`).toBe(false);
      await page.getByTestId('marketing-mine').waitFor({ state: 'visible', timeout: WAIT });
      await page.getByTestId('marketing-mine').click();
      expect(await until(() => new URL(page.url()).searchParams.get('mine') === 'true', 10_000), `the switch filters: ${page.url()}`).toBe(true);
    } finally {
      await page.close();
    }
  }, 5 * 60_000);

  it('every page it had before is found by ⌘K and lands where it should, Campaigns waiting for my approval included', async () => {
    const page = await opened(OWNER, 'Acme', 'home');
    try {
      const results: Record<string, string> = {};
      for (const target of [...Object.values(MODULES).flat(), MARKETING_APPROVALS, ...MOVED]) results[`${target.command} ${target.path}`] = await viaSearch(page, 'Acme', target);
      expect(Object.entries(results).filter(([, v]) => v !== 'ok')).toEqual([]);
    } finally {
      await page.close();
    }
  }, 10 * 60_000);
});

describe('exactly one row of the menu is lit', () => {
  const LIT: [string, string][] = [
    ['home', 'home'],
    ['conversations', 'conversations'],
    ['contacts', 'contacts'],
    ['calendars/settings', 'calendars'],
    ['payments', 'payments'],
    ['payments?type=products', 'payments'],
    ['payments?type=recurring', 'payments'],
    ['memberships', 'memberships'],
    ['memberships/offers', 'memberships'],
    ['memberships/points', 'memberships'],
    ['marketing', 'marketing'],
    ['marketing?type=queues', 'marketing'],
    ['marketing?type=email', 'marketing'],
    ['marketing/ads', 'marketing'],
    ['marketing?mine=true&view=list', 'marketing'],
    ['reputation/reviews', 'reputation'],
    ['reporting', 'reporting'],
    ['ai-agents', 'ai-agents'],
    ['ai-agents?type=knowledge', 'ai-agents'],
    ['automation', 'automation'],
    ['sites', 'sites'],
    ['reputation', 'reputation'],
  ];

  it("on each module's pages and sub-pages, its own row alone", async () => {
    const page = await opened(OWNER, 'Acme', 'home');
    try {
      const wrong: Record<string, string[]> = {};
      for (const [path, row] of LIT) {
        await page.goto((await h.browser()).path('Acme', path));
        await page.locator(`${ASIDE} a[data-module="settings"]`).waitFor({ state: 'visible', timeout: WAIT });
        const settled = await until(async () => JSON.stringify(await litRows(page)) === JSON.stringify([row]), 8_000);
        if (!settled) wrong[path] = await litRows(page);
      }
      expect(wrong, 'pages whose lit rows are not their module alone').toEqual({});
    } finally {
      await page.close();
    }
  }, 10 * 60_000);

  it('regression: on the Media library (a row of its own) no row of the menu is lit; the Media row should be, alone', async () => {
    const page = await opened(OWNER, 'Acme', 'media');
    try {
      const settled = await until(async () => JSON.stringify(await litRows(page)) === JSON.stringify(['media']), 10_000);
      expect(settled, `lit on Media: ${JSON.stringify(await litRows(page))}`).toBe(true);
    } finally {
      await page.close();
    }
  }, 5 * 60_000);

  it("the Media row shows from Sites, in no group, and opens the Media library (the control for the regression above: the row exists and works)", async () => {
    const page = await opened(OWNER, 'Acme', 'sites');
    try {
      const row = page.locator(`${ASIDE} a[data-menu-link="media"]`);
      await row.waitFor({ state: 'visible', timeout: WAIT });
      expect(await page.locator(`${ASIDE} [data-menu-group] a[data-menu-link="media"]`).count(), 'the Media row sits in no group').toBe(0);
      await row.click();
      expect(await until(() => new URL(page.url()).pathname === `/s/${sub('Acme')}/media`, 10_000), page.url()).toBe(true);
    } finally {
      await page.close();
    }
  }, 5 * 60_000);

  it('regression: a page the layout lists as its own row (Products under Commerce) lights that row, but the Payments row stays lit beside it', async () => {
    await withLayout(withGroupItems('commerce', ['payments', 'p.money-products']), 'Acme', async () => {
      const page = await opened(OWNER, 'Acme', 'payments?type=products');
      try {
        expect(await until(async () => (await litRows(page)).includes('p.money-products')), `Products lit: ${JSON.stringify(await litRows(page))}`).toBe(true);
        await pause(1_000);
        expect(await litRows(page), 'on Products').toEqual(['p.money-products']);
      } finally {
        await page.close();
      }
    });
  }, 5 * 60_000);

  it('with Products listed as its own row, the Payments row alone is lit on the module\'s other pages (Coupons)', async () => {
    await withLayout(withGroupItems('commerce', ['payments', 'p.money-products']), 'Acme', async () => {
      const page = await opened(OWNER, 'Acme', 'payments?type=coupons');
      try {
        expect(await until(async () => JSON.stringify(await litRows(page)) === JSON.stringify(['payments'])), `on Coupons: ${JSON.stringify(await litRows(page))}`).toBe(true);
      } finally {
        await page.close();
      }
    });
  }, 5 * 60_000);
});

describe("the crumb's menus", () => {
  const AGENCY_WORDS = /Agency report|Agency view|Account scope|Sub-accounts|Client plans|Snapshots|Reselling|Rebilling/;

  it("offer a Sub-account's own Admin only places of the menu and the group's modules, never an agency page", async () => {
    const page = await opened(ACME_ADMIN, 'Acme', 'contacts');
    try {
      const seen: Record<string, { places: string[]; pages: string[]; text: string }> = {};
      for (const path of ['contacts', 'marketing', 'payments', 'reporting', 'memberships/offers']) {
        await page.goto((await h.browser()).path('Acme', path));
        await page.getByTestId('module-group-crumb').waitFor({ state: 'visible', timeout: WAIT });
        await pause(1_500);
        seen[`${path} group`] = await crumbMenu(page, 'module-group-crumb');
        if ((await page.getByTestId('module-crumb').count()) > 0) seen[`${path} module`] = await crumbMenu(page, 'module-crumb');
      }
      for (const [where, menu] of Object.entries(seen)) {
        expect(menu.places.filter((id) => !DEFAULT_PLACES.includes(id)), `${where}: places outside the menu: ${menu.text}`).toEqual([]);
        expect(menu.pages.filter((key) => key.startsWith('p.')), `${where}: a page in the module list: ${menu.text}`).toEqual([]);
        expect(menu.text, `${where}`).not.toMatch(AGENCY_WORDS);
      }
      expect(seen['contacts module']?.pages, 'CRM lists its modules').toEqual(['contacts', 'companies', 'opportunities', 'tasks', 'calendars']);
    } finally {
      await page.close();
    }
  }, 5 * 60_000);

  it('in the Default layout Marketing and Sites read as one crumb each (their group and module merged, no module list), and Reputation and the Media library, rows of their own, read as their name alone', async () => {
    const page = await opened(OWNER, 'Acme', 'marketing');
    try {
      const seen: Record<string, { group: string | null; module: number; header: string }> = {};
      for (const path of ['marketing', 'sites', 'reputation', 'media']) {
        await page.goto((await h.browser()).path('Acme', path));
        const header = page.getByTestId('module-header');
        await header.waitFor({ state: 'visible', timeout: WAIT });
        await page.waitForLoadState('networkidle', { timeout: 10_000 }).catch(() => undefined);
        await pause(1_000);
        const crumb = page.getByTestId('module-group-crumb');
        seen[path] = {
          group: (await crumb.count()) > 0 ? (await crumb.innerText()).trim() : null,
          module: await page.getByTestId('module-crumb').count(),
          header: (await header.innerText()).split('\n')[0]?.trim() ?? '',
        };
      }
      expect(seen).toEqual({
        marketing: { group: 'Marketing', module: 0, header: 'Marketing' },
        sites: { group: 'Sites', module: 0, header: 'Sites' },
        reputation: { group: null, module: 0, header: word('module.reputation') },
        media: { group: null, module: 0, header: word('money.command.media') },
      });
      await page.goto((await h.browser()).path('Acme', 'marketing'));
      await page.getByTestId('module-group-crumb').waitFor({ state: 'visible', timeout: WAIT });
      const menu = await crumbMenu(page, 'module-group-crumb');
      expect({ pages: menu.pages, places: menu.places }, menu.text).toEqual({ pages: [], places: DEFAULT_PLACES });
    } finally {
      await page.close();
    }
  }, 5 * 60_000);

  const AGENCY_GROUP = 'Reports desk';
  const AGENCY_LAYOUT = (): Entry[] =>
    withGroupItems('reporting', ['reporting', 'p.money-agency-report']).map((e) => (e.type === 'group' && e.id === 'reporting' ? { ...e, label: AGENCY_GROUP } : e));

  it("a layout may list the Agency report beside Reporting, yet even the agency's Owner never sees it in Acme's menu or crumb, and Reporting's tab row hides it from Acme's own Admin (the controls for the regressions below)", async () => {
    await withLayout(AGENCY_LAYOUT(), 'Acme', async () => {
      const owner = await opened(OWNER, 'Acme', 'reporting');
      try {
        expect(await until(async () => (await owner.locator(ASIDE).innerText()).includes(AGENCY_GROUP)), `the layout reached Acme's menu: ${await owner.locator(ASIDE).innerText()}`).toBe(true);
        await pause(2_000);
        expect(await owner.locator(`${ASIDE} a[data-menu-link="p.money-agency-report"]`).count(), `the Owner's menu in Acme: ${await owner.locator(ASIDE).innerText()}`).toBe(0);
        const group = await crumbMenu(owner, 'module-group-crumb');
        const module = (await owner.getByTestId('module-crumb').count()) > 0 ? await crumbMenu(owner, 'module-crumb') : { places: [], pages: [], text: '' };
        expect([...group.pages, ...module.pages], `the Owner's crumb in Acme: ${group.text} | ${module.text}`).not.toContain('p.money-agency-report');
        expect(`${group.text} | ${module.text}`).not.toMatch(AGENCY_WORDS);
      } finally {
        await owner.close();
      }
      const page = await opened(ACME_ADMIN, 'Acme', 'reporting');
      try {
        const offered = await tabReach(page, 'Acme');
        expect(offered.has('reporting?view=agency'), `the tab row offers ${JSON.stringify([...offered])}`).toBe(false);
      } finally {
        await page.close();
      }
    });
  }, 5 * 60_000);

  it("regression: a layout listing the Agency report beside Reporting offers it to a Sub-account-only Admin in Reporting's crumb menu", async () => {
    await withLayout(AGENCY_LAYOUT(), 'Acme', async () => {
      const page = await opened(ACME_ADMIN, 'Acme', 'reporting');
      try {
        await page.getByTestId('module-group-crumb').waitFor({ state: 'visible', timeout: WAIT });
        await pause(3_000);
        const group = await crumbMenu(page, 'module-group-crumb');
        const module = (await page.getByTestId('module-crumb').count()) > 0 ? await crumbMenu(page, 'module-crumb') : { places: [], pages: [], text: '' };
        expect([...group.pages, ...module.pages], `${group.text} | ${module.text}`).not.toContain('p.money-agency-report');
        expect(`${group.text} | ${module.text}`).not.toMatch(AGENCY_WORDS);
      } finally {
        await page.close();
      }
    });
  }, 5 * 60_000);

  it("regression: a layout listing the Agency report beside Reporting offers it to a Sub-account-only Admin in the menu", async () => {
    await withLayout(AGENCY_LAYOUT(), 'Acme', async () => {
      const page = await opened(ACME_ADMIN, 'Acme', 'reporting');
      try {
        await pause(3_000);
        expect(await page.locator(`${ASIDE} a[data-menu-link="p.money-agency-report"]`).count(), `the menu offers the Agency report: ${await page.locator(ASIDE).innerText()}`).toBe(0);
      } finally {
        await page.close();
      }
    });
  }, 5 * 60_000);

  it("a Role with Contacts, Opportunities and Payments only sees those in the crumb's menus, never the modules it may not open", async () => {
    await asRole(h, 'Sam', { rights: { contacts: ['view'], opportunities: ['view'], payments: ['view'] } }, async () => {
      const premise = await rest('Sam', 'Acme').call('reviews.list', {});
      expect(code(premise), `the premise: the Role refuses Reputation: ${why(premise)}`).toBe('forbidden');
      const page = await opened('Sam', 'Acme', 'contacts');
      try {
        expect(await until(async () => (await page.locator(`${ASIDE} [data-menu-group="ai"]`).count()) === 0), `may answered: ${await page.locator(ASIDE).innerText()}`).toBe(true);
        await pause(1_000);
        const module = await crumbMenu(page, 'module-crumb');
        expect(module.pages, `CRM's modules for the Role: ${module.text}`).toEqual(['contacts', 'opportunities']);
        const group = await crumbMenu(page, 'module-group-crumb');
        expect(group.places.filter((id) => ['conversations', 'ai', 'automation', 'marketing', 'sites', 'reporting', 'client-apps'].includes(id)), `places the Role may not open: ${group.text}`).toEqual([]);
        expect(group.places, `places: ${group.text}`).toEqual(expect.arrayContaining(['crm', 'commerce']));
      } finally {
        await page.close();
      }
    });
  }, 5 * 60_000);

  it('every page the Payments tab row offers that Role opens without a refusal', async () => {
    await asRole(h, 'Sam', { rights: { contacts: ['view'], opportunities: ['view'], payments: ['view'] } }, async () => {
      const page = await opened('Sam', 'Acme', 'payments');
      try {
        expect(await until(async () => (await page.locator(`${ASIDE} [data-menu-group="ai"]`).count()) === 0), 'may answered').toBe(true);
        const offered = [...(await tabReach(page, 'Acme'))];
        const refused: Record<string, string> = {};
        for (const path of offered) {
          await page.goto(`/s/${sub('Acme')}/${path}`);
          await page.waitForLoadState('networkidle').catch(() => undefined);
          await pause(1_500);
          const noAccess = await page.getByTestId('read-no-access').count();
          const notFound = await page.getByText('Page not found').count();
          if (noAccess + notFound > 0) refused[path] = `${noAccess ? 'refused' : 'not found'}: ${(await page.locator('main').first().innerText().catch(() => '')).replace(/\s+/g, ' ').slice(0, 160)}`;
        }
        expect(refused, `offered: ${JSON.stringify(offered)}`).toEqual({});
      } finally {
        await page.close();
      }
    });
  }, 5 * 60_000);
});

describe('by keyboard', () => {
  type Active = { testId: string | null; role: string | null; place: string | null; page: string | null; module: string | null };
  const active = (page: BrowserPage): Promise<Active> =>
    page.evaluate(() => {
      const el = (globalThis as unknown as { document: { activeElement: { getAttribute(n: string): string | null } | null } }).document.activeElement;
      return {
        testId: el?.getAttribute('data-testid') ?? null,
        role: el?.getAttribute('role') ?? null,
        place: el?.getAttribute('data-crumb-place') ?? null,
        page: el?.getAttribute('data-crumb-page') ?? null,
        module: el?.getAttribute('data-module') ?? null,
      };
    });

  const trail: string[] = [];
  async function arrowTo(page: BrowserPage, match: (a: Active) => boolean, max = 30): Promise<boolean> {
    for (let i = 0; i < max; i++) {
      const now = await active(page);
      trail.push(now.place ?? now.page ?? now.testId ?? now.role ?? '?');
      if (match(now)) return true;
      await page.keyboard.press('ArrowDown');
      await pause(150);
    }
    return match(await active(page));
  }

  it('the group crumb opens with Enter and with Space, arrows move through its places, Escape closes it and gives focus back, and Enter on Commerce opens Payments', async () => {
    const page = await opened(OWNER, 'Acme', 'contacts');
    try {
      const crumb = page.getByTestId('module-group-crumb');
      await crumb.waitFor({ state: 'visible', timeout: WAIT });
      for (const key of ['Enter', 'Space']) {
        await crumb.focus();
        await page.keyboard.press(key);
        await page.getByRole('menu').waitFor({ state: 'visible', timeout: 5_000 });
        await pause(300);
        const reached = { crm: await arrowTo(page, (a) => a.place === 'crm', 12), marketing: await arrowTo(page, (a) => a.place === 'marketing', 12) };
        expect({ key, ...reached }, `trail: ${trail.join(" > ")}`).toEqual({ key, crm: true, marketing: true });
        await page.keyboard.press('Escape');
        await page.getByRole('menu').waitFor({ state: 'detached', timeout: 5_000 });
        expect((await active(page)).testId, `focus after Escape (${key})`).toBe('module-group-crumb');
      }
      await crumb.focus();
      await page.keyboard.press('Enter');
      await page.getByRole('menu').waitFor({ state: 'visible', timeout: 5_000 });
      await pause(300);
      expect(await arrowTo(page, (a) => a.place === 'commerce'), `Commerce is reached by arrows: ${trail.join(" > ")}`).toBe(true);
      await page.keyboard.press('Enter');
      expect(await until(() => new URL(page.url()).pathname === `/s/${sub('Acme')}/payments`, 10_000), `Enter on Commerce: ${page.url()}`).toBe(true);
    } finally {
      await page.close();
    }
  }, 5 * 60_000);

  it("the module crumb's menu opens by keyboard and Enter on Opportunities opens it", async () => {
    const page = await opened(OWNER, 'Acme', 'contacts');
    try {
      const crumb = page.getByTestId('module-crumb');
      await crumb.waitFor({ state: 'visible', timeout: WAIT });
      await crumb.focus();
      await page.keyboard.press('Enter');
      await page.getByRole('menu').waitFor({ state: 'visible', timeout: 5_000 });
      expect(await arrowTo(page, (a) => a.page === 'opportunities'), 'Opportunities is reached by arrows').toBe(true);
      await page.keyboard.press('Enter');
      expect(await until(() => new URL(page.url()).pathname === `/s/${sub('Acme')}/opportunities`, 10_000), `Enter on Opportunities: ${page.url()}`).toBe(true);
    } finally {
      await page.close();
    }
  }, 5 * 60_000);

  it("a tab's menu opens with Enter, Escape gives focus back, and Enter on Estimates opens it", async () => {
    const page = await opened(OWNER, 'Acme', 'payments');
    try {
      const trigger = page.getByTestId('module-tab-menu-payments');
      await trigger.waitFor({ state: 'visible', timeout: WAIT });
      await trigger.focus();
      await page.keyboard.press('Enter');
      await page.getByRole('menu').waitFor({ state: 'visible', timeout: 5_000 });
      await page.keyboard.press('Escape');
      await page.getByRole('menu').waitFor({ state: 'detached', timeout: 5_000 });
      expect((await active(page)).testId, 'focus after Escape').toBe('module-tab-menu-payments');
      await page.keyboard.press('Space');
      await page.getByRole('menu').waitFor({ state: 'visible', timeout: 5_000 });
      expect(await arrowTo(page, (a) => a.testId === 'module-page-money-estimates'), 'Estimates is reached by arrows').toBe(true);
      await page.keyboard.press('Enter');
      expect(await until(() => lands(page, 'Acme', 'payments?type=estimates'), 10_000), `Enter on Estimates: ${page.url()}`).toBe(true);
    } finally {
      await page.close();
    }
  }, 5 * 60_000);

  it('at 390px More opens with Enter and Enter on Prospecting opens it', async () => {
    const page = await opened(OWNER, 'Acme', 'marketing', PHONE);
    try {
      const more = page.getByTestId('module-tab-more');
      await more.waitFor({ state: 'visible', timeout: WAIT });
      await more.focus();
      await page.keyboard.press('Enter');
      await page.getByRole('menu').waitFor({ state: 'visible', timeout: 5_000 });
      expect(await arrowTo(page, (a) => a.testId === 'module-page-marketing-prospecting', 40), `Prospecting is reached by arrows: ${trail.join(' > ')}`).toBe(true);
      await page.keyboard.press('Enter');
      expect(await until(() => lands(page, 'Acme', 'marketing?type=prospecting'), 10_000), `Enter on Prospecting: ${page.url()}`).toBe(true);
    } finally {
      await page.close();
    }
  }, 5 * 60_000);

  it('collapsed, Tab moves from the AI link to the Automation link and Enter opens Automation, with no menu beside it', async () => {
    const page = await opened(OWNER, 'Acme', 'contacts');
    await page.getByTestId('menu-collapse').click({ timeout: WAIT });
    await page.waitForSelector(`${ASIDE}[data-collapsed]`, { timeout: WAIT });
    try {
      await page.locator(`${ASIDE} [data-menu-group="ai"] a[data-module="ai-agents"]`).focus();
      await page.keyboard.press('Tab');
      expect((await active(page)).module, 'Tab from AI').toBe('automation');
      await page.keyboard.press('Enter');
      expect(await until(() => new URL(page.url()).pathname === `/s/${sub('Acme')}/automation`, 10_000), `Enter on Automation: ${page.url()}`).toBe(true);
      expect(await page.getByRole('menu').count(), 'no menu opens beside the column').toBe(0);
    } finally {
      await page.getByTestId('menu-collapse').click().catch(() => undefined);
      await page.close();
    }
  }, 5 * 60_000);
});

describe("Needs attention's Decided earlier", () => {
  let approvalId = '';
  let itemTitle = '';
  beforeAll(async () => {
    const contactId = ok<{ id: string }>(await rest(ACME_ADMIN, 'Acme').call('contacts.create', { firstName: 'Philippa', lastName: 'Ormsby', email: `philippa-${tag()}@example.com` }), 'adding Philippa').id;
    const asked = await h.assistant(ACME_ADMIN, { subAccount: 'Acme' }).driver('mcp').call('contacts.erase', { id: contactId });
    approvalId = asked.ok ? '' : (asked.error.approval?.id ?? '');
    if (!approvalId) throw new Error(`the erase asked no person: ${why(asked)}`);
    const found = await until(async () => {
      const items = ok<{ items: { title: string; about: { id: string } | null }[] }>(await rest(ACME_ADMIN, 'Acme').call('needs-attention.list', {}), 'Needs attention').items;
      itemTitle = items.find((i) => i.about?.id === approvalId)?.title ?? '';
      return itemTitle !== '';
    });
    if (!found) throw new Error('the request never reached Needs attention');
  }, 5 * 60_000);

  async function popover(page: BrowserPage, holding?: string) {
    const dialog = page.getByRole('dialog');
    await page.waitForLoadState('networkidle').catch(() => undefined);
    for (let tries = 0; tries < 3; tries += 1) {
      if (!(await dialog.count())) await page.getByTestId('needs-attention').click({ timeout: WAIT });
      await dialog.first().waitFor({ state: 'visible', timeout: WAIT }).catch(() => undefined);
      if (holding) await dialog.locator('li', { hasText: holding }).first().waitFor({ state: 'visible', timeout: WAIT / 2 }).catch(() => undefined);
      await pause(500);
      if ((await dialog.count()) > 0 && (!holding || (await dialog.locator('li', { hasText: holding }).count()) > 0)) break;
    }
    return dialog.first();
  }

  it("in Acme the popover lists the waiting request with its button, and Decided earlier opens Acme's Approvals page and closes the popover", async () => {
    const page = await opened(ACME_ADMIN, 'Acme', 'contacts');
    try {
      const dialog = await popover(page, itemTitle);
      const row = dialog.locator('li', { hasText: itemTitle });
      expect(await row.first().waitFor({ state: 'visible', timeout: WAIT }).then(() => true, () => false), `the request in the popover: ${await dialog.innerText()}`).toBe(true);
      const button = row.first().getByRole('button');
      expect({ buttons: await button.count(), enabled: (await button.count()) > 0 ? await button.first().isEnabled() : false }, await row.first().innerText()).toEqual({ buttons: 1, enabled: true });
      const decided = dialog.getByTestId('needs-attention-decided');
      await decided.waitFor({ state: 'visible', timeout: WAIT });
      expect(await decided.getAttribute('href')).toBe(`/s/${sub('Acme')}/approvals`);
      await decided.click();
      expect(await until(() => new URL(page.url()).pathname === `/s/${sub('Acme')}/approvals`, 10_000), page.url()).toBe(true);
      expect(await page.getByRole('dialog').waitFor({ state: 'detached', timeout: 5_000 }).then(() => true, () => false), 'the popover closes').toBe(true);
    } finally {
      await page.close();
    }
  }, 5 * 60_000);

  it("never opens another place's approvals: after switching from Acme to Birch in the app it opens Birch's page, which lists none of Acme's requests; in the agency view it opens the agency's own page", async () => {
    const page = await opened(OWNER, 'Acme', 'contacts');
    try {
      let dialog = await popover(page);
      expect(await dialog.getByTestId('needs-attention-decided').getAttribute('href', { timeout: WAIT })).toBe(`/s/${sub('Acme')}/approvals`);
      await page.keyboard.press('Escape');
      await page.keyboard.press('ControlOrMeta+k');
      await page.locator(SEARCH).fill('Birch');
      await page.locator(`[role="option"][id$="-switch-${sub('Birch')}"]`).click({ timeout: WAIT });
      expect(await until(() => new URL(page.url()).pathname.startsWith(`/s/${sub('Birch')}/`), 10_000), page.url()).toBe(true);
      dialog = await popover(page);
      const decided = dialog.getByTestId('needs-attention-decided');
      expect(await decided.getAttribute('href', { timeout: WAIT }), 'Decided earlier in Birch').toBe(`/s/${sub('Birch')}/approvals`);
      const listed = page.waitForResponse((r) => r.url().includes('/api/approvals/list'), { timeout: WAIT }).catch(() => null);
      await decided.click();
      expect(await until(() => new URL(page.url()).pathname === `/s/${sub('Birch')}/approvals`, 10_000), page.url()).toBe(true);
      await listed;
      await pause(1_500);
      expect(await page.locator(`[data-approval-id="${approvalId}"]`).count(), "Acme's request on Birch's page").toBe(0);

      await page.goto('/agency');
      dialog = await popover(page);
      expect(await dialog.getByTestId('needs-attention-decided').getAttribute('href', { timeout: WAIT }), 'Decided earlier in the agency view').toBe('/agency/approvals');
    } finally {
      await page.close();
    }
  }, 5 * 60_000);

  it('shows only to a Role that may read approvals (approvals.list): absent without it, present with it', async () => {
    const seen: Record<string, { premise: string; link: number }> = {};
    for (const [name, rights] of [
      ['without', { contacts: ['view'] }],
      ['with', { contacts: ['view'], approvals: ['view'] }],
    ] as const) {
      await asRole(h, 'Sam', { rights }, async () => {
        const premise = code(await rest('Sam', 'Acme').call('approvals.list', {}));
        const page = await opened('Sam', 'Acme', 'contacts');
        try {
          const dialog = await popover(page);
          await pause(4_000);
          seen[name] = { premise, link: await dialog.getByTestId('needs-attention-decided').count() };
        } finally {
          await page.close();
        }
      });
    }
    expect(seen).toEqual({ without: { premise: 'forbidden', link: 0 }, with: { premise: 'ok', link: 1 } });
  }, 5 * 60_000);
});
