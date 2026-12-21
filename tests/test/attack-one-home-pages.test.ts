// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { readdirSync, readFileSync } from 'node:fs';
import path from 'node:path';
import { workspaceRoot } from '@mados/db';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import { acceptanceTemplate } from '../src/acceptance/index.ts';
import { boot, type Driver, type Harness, type Outcome } from '../src/index.ts';
import type { BrowserPage } from '../src/browser.ts';

const OWNER = 'Owner of Harbor';
const ACME_ADMIN = 'Acme Admin';
const ACME_USER = 'Acme User';
const WAIT = 30_000;

const LOCALES = path.join(workspaceRoot(), 'apps', 'web', 'src', 'locales', 'en');
const WORDS: Record<string, string> = Object.fromEntries(
  readdirSync(LOCALES)
    .filter((f) => f.endsWith('.json'))
    .flatMap((f) => Object.entries(JSON.parse(readFileSync(path.join(LOCALES, f), 'utf8')) as Record<string, string>)),
);
function word(key: string): string {
  const said = WORDS[key];
  if (said === undefined) throw new Error(`the web app has no English words for ${key}`);
  return said;
}
const exactly = (text: string): RegExp => new RegExp(`^${text.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')}$`);

let h: Harness;
beforeAll(async () => {
  h = await boot({ template: await acceptanceTemplate() });
}, 10 * 60_000);
afterAll(async () => {
  await h?.close();
});

const rest = (who: string, place: string | null): Driver => h.as(who, { subAccount: place }).driver('rest');
const sub = (name: string): string => h.world.subAccount(name).id;
const acme = (path: string): string => `/s/${sub('Acme')}/${path}`;

function ok<T = Record<string, unknown>>(outcome: Outcome, what: string): T {
  if (!outcome.ok) throw new Error(`${what}: ${JSON.stringify(outcome.error)}`);
  return outcome.data as T;
}

async function opened(who: string, place: string | null, path: string, viewport = { width: 1440, height: 900 }): Promise<BrowserPage> {
  const browser = await h.browser();
  const page = await browser.page({ as: who, subAccount: place });
  await page.setViewportSize(viewport);
  await page.goto(path.startsWith('/') ? path : browser.path(place ?? 'Acme', path));
  return page;
}

async function landsOn(page: BrowserPage, path: string): Promise<string> {
  await page.waitForURL((url) => url.pathname === path, { timeout: WAIT }).catch(() => undefined);
  return new URL(page.url()).pathname;
}

async function settle(page: BrowserPage): Promise<void> {
  await page.waitForLoadState('networkidle', { timeout: WAIT }).catch(() => undefined);
  await page.waitForTimeout(1_000);
}

async function focused(page: BrowserPage): Promise<string | null> {
  return page.evaluate<string | null>('document.activeElement ? document.activeElement.getAttribute("data-testid") : null');
}

async function arrowTo(page: BrowserPage, testId: string): Promise<boolean> {
  for (let i = 0; i < 30; i++) {
    if ((await focused(page)) === testId) return true;
    await page.keyboard.press('ArrowDown');
  }
  return (await focused(page)) === testId;
}

async function tabByKeyboard(page: BrowserPage, id: string, under?: string): Promise<void> {
  await page.getByTestId('module-header').waitFor({ state: 'visible', timeout: WAIT });
  await page.waitForTimeout(500);
  const inRow = under ? page.getByTestId(`module-tab-menu-${under}`) : page.getByTestId(`module-tab-${id}`).locator('a').first();
  if (await inRow.isVisible().catch(() => false)) {
    await inRow.focus();
    await page.keyboard.press('Enter');
    if (!under) return;
  } else {
    await page.getByTestId('module-tab-more').focus();
    await page.keyboard.press('Enter');
  }
  await page.getByRole('menu').last().waitFor({ state: 'visible', timeout: WAIT });
  if (!(await arrowTo(page, `module-page-${id}`))) throw new Error(`the arrows never reach ${id} in the menu: ${await page.getByRole('menu').last().innerText().catch(() => '')}`);
  await page.keyboard.press('Enter');
}

async function offered(page: BrowserPage, id: string): Promise<boolean> {
  await page.getByTestId('module-header').waitFor({ state: 'visible', timeout: WAIT });
  await page.waitForTimeout(1_500);
  if ((await page.getByTestId(`module-tab-${id}`).count()) > 0) return true;
  for (const trigger of await page.locator('[data-testid^="module-tab-menu-"], [data-testid="module-tab-more"]').all()) {
    await trigger.click();
    const found = (await page.getByTestId(`module-page-${id}`).count()) > 0;
    await page.keyboard.press('Escape');
    if (found) return true;
  }
  return false;
}

interface Found {
  heading: string;
  label: string;
}

async function search(page: BrowserPage, query: string): Promise<Found[]> {
  await page.keyboard.press('ControlOrMeta+k');
  const box = page.getByRole('combobox').last();
  await box.waitFor({ state: 'visible', timeout: WAIT });
  await box.fill(query);
  await page.waitForTimeout(1_000);
  return page
    .getByRole('listbox')
    .last()
    .evaluate((list) => {
      type Li = { getAttribute(name: string): string | null; textContent: string | null; querySelector(selector: string): { textContent: string | null } | null };
      const out: { heading: string; label: string }[] = [];
      let heading = '';
      for (const li of Array.from((list as unknown as { children: ArrayLike<Li> }).children)) {
        if (li.getAttribute('role') === 'presentation') heading = (li.textContent ?? '').trim();
        else if (li.getAttribute('role') === 'option') out.push({ heading, label: (li.querySelector('span.min-w-0')?.textContent ?? '').trim() });
      }
      return out;
    });
}

async function chooseInSearch(page: BrowserPage, query: string, label: string): Promise<boolean> {
  const found = await search(page, query);
  const at = found.findIndex((f) => f.label === label);
  if (at === -1) {
    await page.keyboard.press('Escape');
    return false;
  }
  await page.getByRole('listbox').last().getByRole('option').nth(at).click();
  return true;
}

async function opensFromSearch(page: BrowserPage, query: string, path: string): Promise<{ labels: string[]; opens: boolean }> {
  const from = page.url();
  const labels = (await search(page, query)).map((f) => f.label);
  await page.keyboard.press('Escape');
  for (let i = 0; i < Math.min(labels.length, 6); i++) {
    await search(page, query);
    await page.getByRole('listbox').last().getByRole('option').nth(i).click();
    await page.waitForTimeout(1_500);
    if (new URL(page.url()).pathname === path) return { labels, opens: true };
    await page.goto(from);
    await settle(page);
  }
  return { labels, opens: false };
}

async function settingsListed(page: BrowserPage): Promise<string[]> {
  await page.getByTestId('settings-group-you').waitFor({ state: 'attached', timeout: WAIT });
  await settle(page);
  const folded = page.locator('[data-testid^="settings-group-"][aria-expanded="false"]');
  for (let i = 0; i < 20 && (await folded.count()) > 0; i++) {
    const before = await folded.count();
    await folded.first().click();
    await expect.poll(() => folded.count(), { timeout: WAIT }).toBeLessThan(before);
  }
  await page.getByTestId('settings-nav-business-profile').waitFor({ state: 'attached', timeout: WAIT });
  return page.locator('[data-testid^="settings-nav-"]').evaluateAll((els) => els.map((el) => ((el as unknown as { getAttribute(n: string): string | null }).getAttribute('data-testid') ?? '').replace('settings-nav-', '')));
}

async function tabIsCurrent(page: BrowserPage, id: string): Promise<boolean> {
  const inRow = page.getByTestId(`module-tab-${id}`).locator('a').first();
  if ((await inRow.count()) > 0) return (await inRow.getAttribute('aria-current')) === 'page';
  await page.getByTestId('module-tab-more').click();
  const line = page.getByTestId(`module-page-${id}`);
  const current = (await line.getAttribute('aria-current', { timeout: WAIT }).catch(() => null)) === 'page';
  await page.keyboard.press('Escape');
  return current;
}

const CALENDARS = [
  { id: 'calendars', path: 'calendars/settings', show: null },
  { id: 'calendar-sync', path: 'calendars/settings', show: 'connections' },
] as const;

const MOVED = [
  { id: 'payment-invoices', home: 'payments/settings/payment-invoices', body: 'payment-invoices' },
  { id: 'payment-taxes', home: 'payments/settings/payment-taxes', body: 'payment-taxes' },
  { id: 'payment-product-reviews', home: 'payments/settings/payment-product-reviews', body: 'payment-product-reviews' },
  { id: 'payment-shipping', home: 'payments/settings/payment-shipping', body: 'payment-shipping' },
  { id: 'payment-accounts', home: 'payments/settings/payment-accounts', body: 'payment-accounts' },
  { id: 'snippets', home: 'conversations/snippets', body: 'settings-snippets' },
  { id: 'help-centre', home: 'conversations/settings/help-centre', body: 'settings-help-centre' },
].map((s) => ({ ...s, name: word(`settings.section.${s.id}`) }));

describe('each moved section stays reachable', () => {
  it.each(MOVED)("$id: its old Settings address opens it in its module, its own body drawn", async (s) => {
    const page = await opened(ACME_ADMIN, 'Acme', `settings/${s.id}`);
    try {
      expect(await landsOn(page, acme(s.home))).toBe(acme(s.home));
      expect(await page.getByTestId(s.body).waitFor({ state: 'visible', timeout: WAIT }).then(() => true, () => false), `${s.id} draws its section`).toBe(true);
      expect(await page.getByTestId(s.body).getByRole('heading', { name: s.name, exact: true }).count(), 'its heading names it').toBeGreaterThan(0);
    } finally {
      await page.close();
    }
  });

  it('Settings lists none of them any more', async () => {
    const page = await opened(ACME_ADMIN, 'Acme', 'settings');
    try {
      const listed = await settingsListed(page);
      expect(listed.filter((id) => MOVED.some((s) => s.id === id) || CALENDARS.some((s) => s.id === id)), JSON.stringify(listed)).toEqual([]);
    } finally {
      await page.close();
    }
  });

  it.each(CALENDARS)('$id: its old Settings address opens it in Calendars', async (s) => {
    const page = await opened(ACME_ADMIN, 'Acme', `settings/${s.id}`);
    try {
      expect(await landsOn(page, acme(s.path))).toBe(acme(s.path));
      expect(new URL(page.url()).searchParams.get('show'), 'with the part it names').toBe(s.show);
    } finally {
      await page.close();
    }
  });

  it("Payments' Settings tab opens invoice reminders with the row of its seven sections (manual payment methods, checkout theme, processing fees, invoice reminders, taxes, product reviews, shipping), and each opens from the row under the same tab", async () => {
    const page = await opened(ACME_ADMIN, 'Acme', 'payments');
    try {
      await tabByKeyboard(page, 'money-payments-settings');
      expect(await landsOn(page, acme('payments/settings/payment-invoices'))).toBe(acme('payments/settings/payment-invoices'));
      const row = page.getByTestId('module-settings-nav');
      await row.waitFor({ state: 'visible', timeout: WAIT });
      expect(await row.locator('a').evaluateAll((as) => as.map((a) => (a as unknown as { getAttribute(n: string): string | null }).getAttribute('data-testid')))).toEqual([
        'module-settings-nav-payment-manual-methods',
        'module-settings-nav-payment-checkout-theme',
        'module-settings-nav-payment-processing-fees',
        'module-settings-nav-payment-invoices',
        'module-settings-nav-payment-taxes',
        'module-settings-nav-payment-product-reviews',
        'module-settings-nav-payment-shipping',
      ]);
      for (const id of ['payment-manual-methods', 'payment-checkout-theme', 'payment-processing-fees', 'payment-taxes', 'payment-product-reviews', 'payment-shipping', 'payment-invoices']) {
        await page.getByTestId(`module-settings-nav-${id}`).click();
        expect(await landsOn(page, acme(`payments/settings/${id}`))).toBe(acme(`payments/settings/${id}`));
        await page.getByTestId(id).waitFor({ state: 'visible', timeout: WAIT });
        expect(await page.getByTestId(`module-settings-nav-${id}`).getAttribute('aria-current'), `${id} is marked current in the row`).toBe('page');
        expect(await tabIsCurrent(page, 'money-payments-settings'), `the Settings tab stays current on ${id}`).toBe(true);
      }
    } finally {
      await page.close();
    }
  });

  it("Payments' Integrations tab opens the payment accounts", async () => {
    const page = await opened(ACME_ADMIN, 'Acme', 'payments');
    try {
      await tabByKeyboard(page, 'money-integrations');
      expect(await landsOn(page, acme('payments/settings/payment-accounts'))).toBe(acme('payments/settings/payment-accounts'));
      expect(await page.getByTestId('payment-accounts').waitFor({ state: 'visible', timeout: WAIT }).then(() => true, () => false)).toBe(true);
    } finally {
      await page.close();
    }
  });

  it("regression: Payments' Integrations page repeats the module's name as a visible heading under the top bar", async () => {
    const page = await opened(ACME_ADMIN, 'Acme', 'payments/settings/payment-accounts');
    try {
      await page.getByTestId('payment-accounts').waitFor({ state: 'visible', timeout: WAIT });
      const repeated = page.locator('main h2:not(.sr-only)', { hasText: exactly(word('module.payments')) });
      expect(await repeated.count(), await page.locator('main').first().innerText().then((t) => t.slice(0, 200))).toBe(0);
    } finally {
      await page.close();
    }
  });

  it("Conversations' Snippets tab opens the snippets, and the Tickets menu, which holds Help articles, opens the help centre's setup, by keyboard", async () => {
    const page = await opened(ACME_ADMIN, 'Acme', 'conversations/articles');
    try {
      await tabByKeyboard(page, 'help-centre-settings', 'tickets');
      expect(await landsOn(page, acme('conversations/settings/help-centre'))).toBe(acme('conversations/settings/help-centre'));
      expect(await page.getByTestId('settings-help-centre').waitFor({ state: 'visible', timeout: WAIT }).then(() => true, () => false), 'the help centre setup draws').toBe(true);
      await tabByKeyboard(page, 'conversations-snippets');
      expect(await landsOn(page, acme('conversations/snippets'))).toBe(acme('conversations/snippets'));
      expect(await page.getByTestId('settings-snippets').waitFor({ state: 'visible', timeout: WAIT }).then(() => true, () => false), 'the snippets draw').toBe(true);
    } finally {
      await page.close();
    }
  });

  it.each([
    { key: 'settings.section.payment-taxes', home: 'payments/settings/payment-taxes' },
    { key: 'settings.section.payment-shipping', home: 'payments/settings/payment-shipping' },
    { key: 'messaging.tab.snippets', home: 'conversations/snippets' },
    { key: 'settings.section.help-centre', home: 'conversations/settings/help-centre' },
    { key: 'money.command.integrations', home: 'payments/settings/payment-accounts' },
  ])('⌘K, by $key, opens $home', async ({ key, home }) => {
    const label = word(key);
    const page = await opened(ACME_ADMIN, 'Acme', 'home');
    try {
      await settle(page);
      expect(await chooseInSearch(page, label, label), `⌘K lists "${label}" for "${label}"`).toBe(true);
      expect(await landsOn(page, acme(home))).toBe(acme(home));
    } finally {
      await page.close();
    }
  });

  it('regression: ⌘K "Invoice reminders" (or "Late fee") no longer finds invoice reminders', async () => {
    const page = await opened(ACME_ADMIN, 'Acme', 'home');
    try {
      await settle(page);
      const name = word('settings.section.payment-invoices');
      const words = word('settings.section.payment-invoices.keywords').split(/,\s*/);
      const other = words.find((w) => /late fee/i.test(w)) ?? words.find((w) => w !== name) ?? name;
      const found: Record<string, { labels: string[]; opens: boolean }> = {};
      for (const query of [name, other]) found[query] = await opensFromSearch(page, query, acme('payments/settings/payment-invoices'));
      expect(Object.fromEntries(Object.entries(found).map(([q, f]) => [q, f.opens])), JSON.stringify(found)).toEqual({ [name]: true, [other]: true });
    } finally {
      await page.close();
    }
  });

  it("the agency's old Menu layouts address opens Settings › Menu, which holds the Brand's menu layout and the menu layouts", async () => {
    const page = await opened(OWNER, null, '/agency/settings/menu-layouts');
    try {
      expect(await page.getByTestId('menu-layouts-settings').waitFor({ state: 'visible', timeout: WAIT }).then(() => true, () => false), 'the menu layouts show').toBe(true);
      expect(await page.getByTestId('brand-menu-layout').waitFor({ state: 'visible', timeout: WAIT }).then(() => true, () => false), "the Brand's side or top layout shows").toBe(true);
      await page.goto('/agency/settings/brands');
      await page.getByTestId('agency-settings-section-brands').waitFor({ state: 'visible', timeout: WAIT }).catch(() => undefined);
      await settle(page);
      expect(await page.getByTestId('brand-menu-layout').count(), 'Brands no longer holds the menu layout').toBe(0);
      expect(await page.locator('a[href="/agency/settings/menu-layouts"]').count(), 'and no link names Menu layouts apart').toBe(0);
    } finally {
      await page.close();
    }
  });
});

describe("the assistant's settings stay reachable", () => {
  it('Settings › You lists Assistant, which opens its settings', async () => {
    const page = await opened(ACME_ADMIN, 'Acme', 'settings/preferences');
    try {
      const link = page.getByTestId('settings-nav-assistant');
      await link.waitFor({ state: 'visible', timeout: WAIT });
      await link.click();
      expect(await landsOn(page, acme('settings/assistant'))).toBe(acme('settings/assistant'));
      expect(await page.getByTestId('assistant-page').waitFor({ state: 'visible', timeout: WAIT }).then(() => true, () => false)).toBe(true);
    } finally {
      await page.close();
    }
  });

  it('the old AI Agents address opens them, and AI Agents has no assistant tab or button', async () => {
    const page = await opened(ACME_ADMIN, 'Acme', 'ai-agents/assistant');
    try {
      expect(await landsOn(page, acme('settings/assistant'))).toBe(acme('settings/assistant'));
      expect(await page.getByTestId('assistant-page').waitFor({ state: 'visible', timeout: WAIT }).then(() => true, () => false)).toBe(true);
      await page.goto(acme('ai-agents'));
      await page.getByTestId('ai-agents-list').waitFor({ state: 'visible', timeout: WAIT });
      expect({ button: await page.getByTestId('open-assistant').count(), tab: await offered(page, 'ai-assistant') }).toEqual({ button: 0, tab: false });
    } finally {
      await page.close();
    }
  });

  it('⌘K "Assistant" lists its settings under Settings, which open them', async () => {
    const page = await opened(ACME_ADMIN, 'Acme', 'home');
    try {
      await settle(page);
      const name = word('settings.section.assistant');
      const found = await search(page, name);
      const at = found.findIndex((f) => f.label === name && f.heading === word('shell.search.section.settings'));
      expect(at, JSON.stringify(found)).toBeGreaterThanOrEqual(0);
      await page.getByRole('listbox').last().getByRole('option').nth(at).click();
      expect(await landsOn(page, acme('settings/assistant'))).toBe(acme('settings/assistant'));
    } finally {
      await page.close();
    }
  });

  it("its three doors open the assistant: the menu's Assistant, the top bar's icon and ⌘J", async () => {
    const page = await opened(ACME_ADMIN, 'Acme', 'contacts');
    try {
      const panel = page.getByTestId('assistant-panel');
      const shown = async () => panel.waitFor({ state: 'visible', timeout: WAIT }).then(() => true, () => false);
      const hidden = async () => panel.waitFor({ state: 'detached', timeout: WAIT }).then(() => true, () => false);
      const doors: Record<string, boolean> = {};
      await page.getByTestId('menu-assistant').click({ timeout: WAIT });
      doors['menu'] = await shown();
      await page.keyboard.press('ControlOrMeta+j');
      await hidden();
      await page.getByTestId('assistant-toggle').click({ timeout: WAIT });
      doors['topBar'] = await shown();
      await page.keyboard.press('ControlOrMeta+j');
      await hidden();
      await page.keyboard.press('ControlOrMeta+j');
      doors['keys'] = await shown();
      expect(doors).toEqual({ menu: true, topBar: true, keys: true });
    } finally {
      await page.close();
    }
  });
});

describe('dashboards on Home, reports on Reporting', () => {
  it('Reporting starts on Reports, and its head opens the dashboards on Home', async () => {
    const page = await opened(ACME_ADMIN, 'Acme', 'reporting');
    try {
      expect(await page.getByTestId('reports-sub-account').waitFor({ state: 'visible', timeout: WAIT }).then(() => true, () => false), 'Reports show').toBe(true);
      expect(await page.getByTestId('dashboard-grid').count(), 'no dashboard on Reporting').toBe(0);
      await page.getByTestId('reporting-dashboards').click({ timeout: WAIT });
      expect(await landsOn(page, acme('home'))).toBe(acme('home'));
    } finally {
      await page.close();
    }
  });

  it("Reporting's old Reports address still opens Reports", async () => {
    const page = await opened(ACME_ADMIN, 'Acme', 'reporting?view=reports');
    try {
      expect(await page.getByTestId('reports-sub-account').waitFor({ state: 'visible', timeout: WAIT }).then(() => true, () => false)).toBe(true);
    } finally {
      await page.close();
    }
  });

  it('an old Reporting address naming a dashboard opens it on Home with its period and filter', async () => {
    const board = ok<{ id: string }>(await rest(ACME_ADMIN, 'Acme').call('dashboards.create', { name: `Front desk ${Date.now().toString(36)}` }), 'a dashboard in Acme');
    const page = await opened(ACME_ADMIN, 'Acme', `reporting?dashboard=${board.id}&period=last-7-days&source=ads`);
    try {
      expect(await landsOn(page, acme('home'))).toBe(acme('home'));
      const params = new URL(page.url()).searchParams;
      expect({ dashboard: params.get('dashboard'), period: params.get('period'), source: params.get('source') }).toEqual({ dashboard: board.id, period: 'last-7-days', source: 'ads' });
    } finally {
      await page.close();
      await rest(ACME_ADMIN, 'Acme').call('dashboards.delete', { id: board.id });
    }
  });
});

describe("the agency's Reports", () => {
  it('the agency menu holds Reports in Accounts, and ⌘K finds it', async () => {
    const page = await opened(OWNER, null, '/agency');
    try {
      const link = page.locator('[data-agency-group="accounts"] [data-agency-page="reports"]');
      await link.waitFor({ state: 'visible', timeout: WAIT });
      await link.click();
      expect(await landsOn(page, '/agency/reports')).toBe('/agency/reports');
      expect(await page.getByTestId('agency-reports-page').waitFor({ state: 'visible', timeout: WAIT }).then(() => true, () => false)).toBe(true);
      await page.goto('/agency/clients');
      await settle(page);
      const other = word('agency.nav.reports.keywords').split(/,\s*/)[0] ?? '';
      expect(await chooseInSearch(page, other, word('agency.nav.reports')), `⌘K "${other}" lists ${word('agency.nav.reports')}`).toBe(true);
      expect(await landsOn(page, '/agency/reports')).toBe('/agency/reports');
    } finally {
      await page.close();
    }
  });

  it("Reporting's old agency address opens it, for the agency's Owner", async () => {
    const page = await opened(OWNER, 'Acme', 'reporting?view=agency');
    try {
      expect(await landsOn(page, '/agency/reports')).toBe('/agency/reports');
      expect(await page.getByTestId('agency-reports-page').waitFor({ state: 'visible', timeout: WAIT }).then(() => true, () => false)).toBe(true);
    } finally {
      await page.close();
    }
  });

  it("regression: an old Reporting address naming an Account report opens the agency's Reports on the list, not the report", async () => {
    const name = `Booked across clients ${Date.now().toString(36)}`;
    const report = ok<{ id: string }>(
      await rest(OWNER, null).call('reports.create', {
        name,
        sections: [{ kind: 'figure', title: 'Booked appointments', widget: { type: 'number', title: 'Booked appointments', metric: 'calendars.bookings', period: { preset: 'this-month' } } }],
      }),
      'an Account report',
    );
    const page = await opened(OWNER, 'Acme', `reporting?view=agency&report=${report.id}`);
    try {
      expect(await landsOn(page, '/agency/reports')).toBe('/agency/reports');
      const open = page.locator(`[data-testid="report-page"][data-name="${name}"]`);
      expect(await open.waitFor({ state: 'visible', timeout: WAIT }).then(() => true, () => false), 'the report it named is open').toBe(true);
    } finally {
      await page.close();
      await rest(OWNER, null).call('reports.delete', { id: report.id });
    }
  });
});

describe("nothing of the agency's inside an agency's Sub-account", () => {
  const AGENCY_SECTIONS = ['brands', 'sso', 'onboarding-checklist', 'agency-staff', 'agency-switch', 'handovers', 'close-account'];
  const AGENCY_NAMES = [...AGENCY_SECTIONS.filter((id) => id !== 'agency-switch').map((id) => word(`settings.section.${id}`)), word('money.command.agencyReport')];

  async function expectBusinessBilling(page: BrowserPage): Promise<void> {
    expect(await landsOn(page, acme('settings/billing'))).toBe(acme('settings/billing'));
    await page.getByTestId('client-plan-billing').waitFor({ state: 'visible', timeout: WAIT });
    expect(await page.getByTestId('settings-billing').count()).toBe(0);
  }

  it("Settings lists no agency section to the agency's Owner in Acme", async () => {
    const page = await opened(OWNER, 'Acme', 'settings');
    try {
      const listed = await settingsListed(page);
      expect({ agency: listed.filter((id) => AGENCY_SECTIONS.includes(id)), group: await page.getByTestId('settings-group-agency').count() }, JSON.stringify(listed)).toEqual({ agency: [], group: 0 });
      await page.getByTestId('settings-nav-billing').click();
      await expectBusinessBilling(page);
    } finally {
      await page.close();
    }
  });

  it("⌘K in Acme finds no agency setting or agency report for the agency's Owner", async () => {
    const page = await opened(OWNER, 'Acme', 'home');
    try {
      await settle(page);
      const hits: Found[] = [];
      for (const name of AGENCY_NAMES) {
        hits.push(...(await search(page, name)).filter((f) => f.label === name));
        await page.keyboard.press('Escape');
      }
      expect(hits).toEqual([]);
      const billing = word('settings.section.billing');
      const results = await search(page, billing);
      expect(results.filter(hit => hit.label === billing)).toHaveLength(1);
      await page.getByRole('listbox').last().getByRole('option').nth(results.findIndex(hit => hit.label === billing)).click();
      await expectBusinessBilling(page);
    } finally {
      await page.close();
    }
  });

  it("Acme's menu and Reporting's tabs hold no agency page for the agency's Owner", async () => {
    const page = await opened(OWNER, 'Acme', 'reporting');
    try {
      await page.getByTestId('reporting-page').waitFor({ state: 'visible', timeout: WAIT });
      await settle(page);
      const agencyLinks = await page.locator('aside[data-menu] a[href^="/agency/"], [data-testid="module-header"] a[href^="/agency/"]').count();
      expect({ agencyLinks, agencyReport: await offered(page, 'money-agency-report') }).toEqual({ agencyLinks: 0, agencyReport: false });
    } finally {
      await page.close();
    }
  });
});

describe('a Sub-account-only User meets no refusal wall from a moved tab', () => {
  const TABS = [
    { module: 'payments', id: 'money-payments-settings', path: 'payments/settings/payment-invoices' },
    { module: 'payments', id: 'money-integrations', path: 'payments/settings/payment-accounts' },
    { module: 'conversations', id: 'conversations-snippets', path: 'conversations/snippets' },
    { module: 'conversations/articles', id: 'help-centre-settings', path: 'conversations/settings/help-centre' },
  ] as const;

  const SECTION_READS = ['/api/payments/', '/api/conversations/snippets/', '/api/help-centre/'];

  async function walls(who: string): Promise<Record<string, string[] | 'not offered'>> {
    const page = await opened(who, 'Acme', 'home');
    const refused: string[] = [];
    page.on('response', (r) => {
      const path = new URL(r.url()).pathname;
      if (r.status() === 403 && SECTION_READS.some((p) => path.startsWith(p))) refused.push(path);
    });
    const out: Record<string, string[] | 'not offered'> = {};
    try {
      for (const tab of TABS) {
        await page.goto(acme(tab.module));
        if (!(await offered(page, tab.id))) {
          out[tab.id] = 'not offered';
          continue;
        }
        const pages = [acme(tab.path)];
        refused.length = 0;
        await page.goto(acme(tab.path));
        await settle(page);
        for (const link of await page.locator('[data-testid^="module-settings-nav-"]').all()) {
          const href = await link.getAttribute('href');
          if (href && !pages.includes(href)) pages.push(href);
        }
        const shown: string[] = [];
        const wall = async (href: string) => {
          if ((await page.getByText(word('money.readError')).count()) > 0 || (await page.locator('main [data-slot="notice"][role="alert"]').count()) > 0) shown.push(`${href} shows a refusal`);
        };
        await wall(pages[0] ?? '');
        for (const href of pages.slice(1)) {
          await page.goto(href);
          await settle(page);
          await wall(href);
        }
        out[tab.id] = [...new Set(refused), ...shown];
      }
      return out;
    } finally {
      await page.close();
    }
  }
  const noWall = (out: Record<string, string[] | 'not offered'>) => Object.fromEntries(Object.entries(out).map(([id, r]) => [id, r === 'not offered' || r.length === 0]));
  const allClear = Object.fromEntries(TABS.map((t) => [t.id, true]));

  it("as Acme's own User on the built-in User Role", async () => {
    const out = await walls(ACME_USER);
    expect(noWall(out), JSON.stringify(out)).toEqual(allClear);
  });

  it("as Acme's own User on a Role that may only view Payments, Conversations and the help centre", async () => {
    const admin = rest(ACME_ADMIN, 'Acme');
    const role = ok<{ id: string }>(await admin.call('roles.create', { name: `Front desk viewer ${Date.now().toString(36)}`, rights: { payments: ['view'], conversations: ['view'], 'help-centre': ['view'] } }), 'a viewing Role in Acme');
    ok(await admin.call('users.role.set', { userId: h.world.user(ACME_USER).id, role: { roleId: role.id } }), `giving ${ACME_USER} the Role`);
    try {
      const out = await walls(ACME_USER);
      expect(noWall(out), JSON.stringify(out)).toEqual(allClear);
    } finally {
      await admin.call('users.role.set', { userId: h.world.user(ACME_USER).id, role: { builtIn: 'user' } });
    }
  });
});

describe('each screen has one h1, the top bar\'s', () => {
  async function headings(page: BrowserPage): Promise<{ count: number; inMain: number; texts: string[] }> {
    await page.locator('h1').first().waitFor({ state: 'attached', timeout: WAIT }).catch(() => undefined);
    await settle(page);
    const texts = await page.locator('h1').evaluateAll((els) => els.map((el) => ((el as unknown as { textContent: string | null }).textContent ?? '').trim()));
    return { count: texts.length, inMain: await page.locator('main h1').count(), texts };
  }

  const SUB_ACCOUNT = [
    'home',
    'contacts',
    'tasks',
    'tasks?view=projects',
    'opportunities',
    'conversations/snippets',
    'conversations/settings/help-centre',
    'conversations/articles',
    'payments',
    'payments/settings/payment-invoices',
    'payments/settings/payment-accounts',
    'reporting',
    'email-templates',
    'ai-agents',
    'memberships',
    'settings/assistant',
    'settings/business-profile',
  ];

  it.each(SUB_ACCOUNT)('Acme: %s', async (path) => {
    const page = await opened(OWNER, 'Acme', path);
    try {
      const found = await headings(page);
      expect({ count: found.count, inMain: found.inMain }, JSON.stringify(found.texts)).toEqual({ count: 1, inMain: 0 });
    } finally {
      await page.close();
    }
  });

  it.each(['/agency', '/agency/clients', '/agency/reports'])('the agency view: %s', async (path) => {
    const page = await opened(OWNER, null, path);
    try {
      const found = await headings(page);
      expect({ count: found.count, inMain: found.inMain }, JSON.stringify(found.texts)).toEqual({ count: 1, inMain: 0 });
    } finally {
      await page.close();
    }
  });

  for (const [place, path] of [
    ['Acme', 'conversations'],
    ['Acme', 'conversations/manual-actions'],
    ['Acme', 'conversations/internal-chat'],
    ['Acme', 'reputation'],
    [null, '/agency/settings/brand-menu'],
  ] as const) {
    it(`regression: ${path} has a second h1 in the page under the top bar's`, async () => {
      const page = await opened(OWNER, place, path);
      try {
        const found = await headings(page);
        expect({ count: found.count, inMain: found.inMain }, JSON.stringify(found.texts)).toEqual({ count: 1, inMain: 0 });
      } finally {
        await page.close();
      }
    });
  }

  it('at phone width too: Payments\' taxes and Tasks', async () => {
    const out: Record<string, { count: number; inMain: number }> = {};
    for (const path of ['payments/settings/payment-taxes', 'tasks']) {
      const page = await opened(OWNER, 'Acme', path, { width: 375, height: 812 });
      try {
        const found = await headings(page);
        out[path] = { count: found.count, inMain: found.inMain };
      } finally {
        await page.close();
      }
    }
    expect(out).toEqual({ 'payments/settings/payment-taxes': { count: 1, inMain: 0 }, tasks: { count: 1, inMain: 0 } });
  });
});

describe("Tasks' one row of views", () => {
  it('My Tasks, All Tasks, Overdue and Done each open from the row, kept in the address, with no quick chips or view switch', async () => {
    const page = await opened(ACME_ADMIN, 'Acme', 'tasks');
    try {
      const row = page.getByTestId('smart-list-tabs');
      await row.waitFor({ state: 'visible', timeout: WAIT });
      const views: Record<string, string | null> = {};
      for (const [label, view] of [[word('tasks.view.all'), 'all'], [word('tasks.quick.overdue'), 'overdue'], [word('tasks.quick.done'), 'done'], [word('tasks.view.mine'), 'mine']] as const) {
        const button = row.getByRole('button', { name: label, exact: true });
        await button.click({ timeout: WAIT });
        await page.waitForURL((url) => url.searchParams.get('view') === view, { timeout: WAIT }).catch(() => undefined);
        views[label] = (await row.getByRole('button', { name: label, exact: true }).getAttribute('aria-pressed', { timeout: WAIT })) === 'true' ? new URL(page.url()).searchParams.get('view') : 'not pressed';
      }
      expect(views).toEqual({ [word('tasks.view.all')]: 'all', [word('tasks.quick.overdue')]: 'overdue', [word('tasks.quick.done')]: 'done', [word('tasks.view.mine')]: 'mine' });
      expect({ chips: await page.locator('[data-testid^="quick-"]').count(), projectsInRow: await row.getByText(word('tasks.view.projects'), { exact: true }).count() }).toEqual({ chips: 0, projectsInRow: 0 });
      expect(await offered(page, 'tasks-projects'), 'Projects is a tab of Tasks').toBe(true);
    } finally {
      await page.close();
    }
  });
});
