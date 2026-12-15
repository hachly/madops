// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { mkdirSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import AxeBuilder from '@axe-core/playwright';
import { afterAll, beforeAll, expect, it } from 'vitest';
import { boot, type Harness } from '../src/index.ts';
import { acceptanceTemplate } from '../src/acceptance/index.ts';
import type { BrowserPage, HarnessBrowser } from '../src/browser.ts';
import { seedDemo } from '../src/demo.ts';

const SHOTS = fileURLToPath(new URL('../.check/screens/', import.meta.url));

let h: Harness;
let browser: HarnessBrowser;
beforeAll(async () => {
  h = await boot({ template: await acceptanceTemplate(), engine: true });
  await seedDemo(h);
  browser = await h.browser();
  mkdirSync(SHOTS, { recursive: true });
}, 600_000);
afterAll(async () => {
  await h.close();
});

async function open(as: string, subAccount: string, path: string, options: { width?: number; theme?: 'light' | 'dark' } = {}): Promise<BrowserPage> {
  const page = await browser.page({ as, subAccount });
  if (options.width !== undefined) await page.setViewportSize({ width: options.width, height: 800 });
  if (options.theme) await page.addInitScript({ content: `localStorage.setItem('madops.preferences', JSON.stringify({ theme: '${options.theme}' }))` });
  await page.goto(path.startsWith('/s/') || path.startsWith('/agency') ? path : browser.path(subAccount, path));
  await page.waitForLoadState('networkidle');
  await page.waitForTimeout(500);
  return page;
}

async function shot(page: BrowserPage, name: string): Promise<string> {
  const path = `${SHOTS}${name}.png`;
  await page.screenshot({ path });
  return path;
}

async function axe(page: BrowserPage, rules: readonly string[]): Promise<string[]> {
  const result = await new AxeBuilder({ page }).withTags(['wcag2a', 'wcag2aa']).analyze();
  return result.violations.filter((v) => rules.includes(v.id)).flatMap((v) => v.nodes.map((n) => `${v.id}: ${n.target.join(' ')}`));
}

it('holds: an Admin of Birch who opens Acme screens by URL sees a not-found page, and no Acme read succeeds', async () => {
  const acme = h.world.subAccount('Acme').id;
  const page = await browser.page({ as: 'Birch Admin', subAccount: 'Birch' });
  const leaked: string[] = [];
  page.on('response', (response) => {
    if (response.url().includes('/api/') && response.url().includes(acme) && response.ok()) leaked.push(response.url());
  });
  for (const path of ['home', 'contacts', 'conversations', 'calendars', 'payments', 'reporting', 'automation', 'settings/custom-fields']) {
    await page.goto(browser.path('Acme', path));
    await page.waitForLoadState('networkidle');
    expect(await page.getByText(/not found/i).first().isVisible(), path).toBe(true);
  }
  expect(leaked).toEqual([]);
});

it('holds: ⌘K for an Admin of Birch finds no Acme Contact, Company or Record', async () => {
  const page = await open('Birch Admin', 'Birch', 'home');
  for (const query of ['Samuel Turner', 'Fabrikam', 'Willow Lane']) {
    await page.keyboard.press('ControlOrMeta+k');
    await page.keyboard.type(query);
    await page.waitForTimeout(1_500);
    expect(await page.getByRole('dialog').first().innerText(), query).not.toContain(query.split(' ')[0]);
    await page.keyboard.press('Escape');
  }
});

it('regression: an Admin of one Sub-account who opens /agency sees the agency menu (Sub-Accounts, Client plans, Rebilling, Wallet), a module their Role never reaches', async () => {
  const page = await open('Birch Admin', 'Birch', '/agency/clients');
  const path = await shot(page, 'agency-menu-for-sub-account-admin');
  const menu = (await page.locator('aside[data-menu], nav').allInnerTexts()).join('\n');
  expect(menu, path).not.toMatch(/Client plans|Rebilling|Reselling/);
});

it('regression: at a 375 px phone width the menu stays open beside the screen and leaves it under 150 px wide', async () => {
  const page = await open('Sam', 'Acme', 'contacts', { width: 375 });
  const path = await shot(page, 'phone-width-contacts');
  const main = await page.locator('main').first().boundingBox();
  expect(main?.width ?? 0, path).toBeGreaterThanOrEqual(343);
});

it('regression: the Sub-Accounts list names its date column "{name} created", an unfilled placeholder', async () => {
  const page = await open('Owner of Harbor', 'Acme', '/agency/clients');
  const path = await shot(page, 'sub-accounts-placeholder');
  expect(await page.locator('main').first().innerText(), path).not.toMatch(/\{\w+\}/);
});

it('the Activity log says a change in words, never a tool name such as contacts.create', async () => {
  const added = await h.as('Owner of Harbor', { subAccount: 'Acme' }).driver('rest').call('contacts.create', { firstName: 'Rosa', lastName: 'Delgado', email: 'rosa.delgado@delgado-bakery.example' });
  if (!added.ok) throw new Error(added.error.message);
  const page = await open('Owner of Harbor', 'Acme', 'settings/activity');
  const log = page.getByTestId('settings-activity');
  await log.getByTestId('activity-table').getByText('Add a Contact').first().waitFor({ timeout: 15_000 });
  const path = await shot(page, 'activity-log-words');
  const said = await log.innerText();
  expect(said, path).not.toMatch(/\b[a-z-]+\.[a-z-]+\.(create|update|verify|delete|set)\b|\b[a-z-]+\.(create|update|delete)\b/);
});

it('regression: "Add new trigger" on a new workflow saves an empty trigger at once and shows the refusal "There is no trigger" with a tool name, before a trigger is chosen', async () => {
  const made = await h.as('Acme Admin', { subAccount: 'Acme' }).driver('rest').call('workflows.create', { name: 'Screens attack', type: 'marketing' });
  if (!made.ok) throw new Error(made.error.message);
  const id = (made.data as { id?: string; workflow?: { id: string } }).id ?? (made.data as { workflow: { id: string } }).workflow.id;
  const page = await open('Acme Admin', 'Acme', `automation/workflows/${id}`);
  await page.getByRole('button', { name: 'Add new trigger' }).first().click();
  await page.waitForTimeout(1_000);
  const path = await shot(page, 'workflow-add-trigger');
  const body = await page.locator('body').innerText();
  expect(body, path).not.toMatch(/There is no trigger|workflows\.triggers\.list|Not saved/);
});

it("regression: in the light theme a booking's Contact name on the week view is white on the page background (contrast about 1:1)", async () => {
  const page = await open('Owner of Harbor', 'Acme', 'calendars', { theme: 'light' });
  const event = page.getByTestId('booking-event').first();
  let shown = false;
  for (let week = 0; week < 3 && !shown; week++) {
    shown = await event.waitFor({ state: 'attached', timeout: week === 0 ? 15_000 : 8_000 }).then(() => true, () => false);
    if (!shown) await page.getByRole('button', { name: 'Next' }).click();
  }
  expect(shown, 'the Calendars screen shows one of the demo bookings within three weeks').toBe(true);
  const path = await shot(page, 'calendar-booking-contrast');
  const found = (await axe(page, ['color-contrast'])).filter((line) => line.includes('booking-event'));
  expect(found, path).toEqual([]);
});

it("regression: a User's time zone saved with users.preferences.set never reaches the web app: Sam's booking shows on another clock, with no time zone named", async () => {
  const zone = 'Pacific/Kiritimati';
  const sam = h.as('Sam', { subAccount: 'Acme' }).driver('rest');
  const before = await sam.call('users.preferences.set', {});
  if (!before.ok) throw new Error(`reading Sam's preferences: ${JSON.stringify(before.error)}`);
  const set = await sam.call('users.preferences.set', { timeZone: zone });
  if (!set.ok) throw new Error(`setting Sam's time zone: ${JSON.stringify(set.error)}`);
  try {
    const listed = await sam.call('calendars.bookings.list', { filter: 'upcoming' });
    if (!listed.ok) throw new Error(`listing Sam's bookings: ${JSON.stringify(listed.error)}`);
    const starts = (listed.data as { bookings: { start: string }[] }).bookings.map((b) => new Date(b.start));
    const page = await open('Sam', 'Acme', 'calendars');
    const event = page.getByTestId('booking-event').first();
    let found = false;
    for (let week = 0; week < 3 && !found; week++) {
      found = await event.waitFor({ state: 'attached', timeout: 8_000 }).then(() => true, () => false);
      if (!found) await page.getByRole('button', { name: 'Next' }).click();
    }
    expect(found, 'the Calendars screen shows one of the demo bookings').toBe(true);
    await event.click();
    const shown = await page.getByTestId('booking-time').innerText({ timeout: 10_000 });
    const clock = (at: Date) => new Intl.DateTimeFormat('en-GB', { timeZone: zone, hour: '2-digit', minute: '2-digit', hourCycle: 'h23' }).format(at);
    const path = await shot(page, 'booking-time-zone');
    expect(starts.some((at) => shown.includes(clock(at))), `${path}: shown '${shown}', Sam's bookings in ${zone} are ${starts.map(clock).join(', ')}`).toBe(true);
    expect(shown, `${path}: his time zone is named`).toMatch(/GMT\+14|Kiritimati|LINT/);
  } finally {
    await sam.call('users.preferences.set', { timeZone: (before.data as { timeZone: string }).timeZone });
  }
});

it('regression: the Payments and Reporting tabs point aria-controls at tab panels that are not in the page (axe aria-valid-attr-value)', async () => {
  const found: string[] = [];
  for (const screen of ['payments', 'reporting']) {
    const page = await open('Owner of Harbor', 'Acme', screen);
    await shot(page, `tabs-aria-${screen}`);
    found.push(...(await axe(page, ['aria-valid-attr-value'])));
  }
  expect(found, `${SHOTS}tabs-aria-payments.png`).toEqual([]);
});

it("regression: every Record page's details card puts buttons straight inside its <dl> (axe definition-list), so screen readers misread the fields", async () => {
  const contacts = await h.as('Owner of Harbor', { subAccount: 'Acme' }).driver('rest').call('contacts.list', { limit: 1 });
  if (!contacts.ok) throw new Error(contacts.error.message);
  const first = (contacts.data as { contacts: { id: string }[] }).contacts[0];
  if (!first) throw new Error('no Contact');
  const page = await open('Owner of Harbor', 'Acme', `contacts/${first.id}`);
  const path = await shot(page, 'record-page-dl');
  expect(await axe(page, ['definition-list']), path).toEqual([]);
});

it('regression: the Team and Activity log Settings sections leave the page without a title (axe document-title)', async () => {
  const found: string[] = [];
  for (const section of ['settings/team', 'settings/activity-log']) {
    const page = await open('Owner of Harbor', 'Acme', section);
    await shot(page, `title-${section.replace('/', '-')}`);
    found.push(...(await axe(page, ['document-title'])).map((line) => `${section} ${line}`));
  }
  expect(found, `${SHOTS}title-settings-team.png`).toEqual([]);
});

it('holds: the main screens show no axe button-name, label, link-name or image-alt violation in the dark theme', async () => {
  const found: string[] = [];
  for (const screen of ['home', 'contacts', 'opportunities', 'conversations', 'automation', 'calendars', 'payments', 'media', 'reporting', 'settings']) {
    const page = await open('Owner of Harbor', 'Acme', screen, { theme: 'dark' });
    found.push(...(await axe(page, ['button-name', 'label', 'link-name', 'image-alt', 'color-contrast'])).map((line) => `${screen} ${line}`));
  }
  expect(found).toEqual([]);
});
