// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { expect, it } from 'vitest';
import { boot, type Harness } from '../src/index.ts';
import type { BrowserPage } from '../src/browser.ts';
import { signIn } from '../src/sign-in.ts';
import { OWNER, ok, rest } from './attack-account.ts';

async function signInAtAgency(h: Harness, user: string) {
  const host = h.world.brand('Harbor Digital').host;
  const password = signIn(h).setPassword(user);
  const page = await (await h.browser()).page({ host });
  await page.goto('https://' + host + '/sign-in');
  await page.locator('#sign-in-email').fill(h.world.user(user).email);
  await page.locator('#sign-in-password').fill(password);
  await page.getByTestId('sign-in-submit').click();
  await page.getByTestId('account-menu').waitFor();
  return page;
}

async function commandLabels(page: BrowserPage) {
  await page.keyboard.press('Control+k');
  const menu = page.getByRole('dialog');
  await menu.getByRole('combobox').waitFor();
  const labels = await menu.getByRole('option').allInnerTexts();
  await page.keyboard.press('Escape');
  return new Set(labels.map(label => label.split('\n')[0]));
}

async function commandChoices(page: BrowserPage) {
  const labels = await commandLabels(page);
  return { wallet: labels.has('Wallet'), topUp: labels.has('Top up'), newClient: labels.has('New Sub-account') };
}

const agencyPages = {
  dashboard: 'Dashboard', clients: 'Sub-accounts', templates: 'Template library', snapshots: 'Snapshots', 'shared-items': 'Shared items',
  reports: 'Reports', plans: 'Client plans', reselling: 'Reselling', rebilling: 'Rebilling', settings: 'Settings',
};

async function discoverablePages(page: BrowserPage) {
  const links = await page.locator('[data-agency-page]:visible').all();
  const sidebar = await Promise.all(links.map(link => link.getAttribute('data-agency-page')));
  const labels = await commandLabels(page);
  return {
    sidebar: Object.keys(agencyPages).filter(id => sidebar.includes(id)),
    commands: Object.entries(agencyPages).filter(([, name]) => labels.has(name)).map(([id]) => id),
    billing: labels.has('Billing'),
    choosePlan: labels.has('Choose a Plan'),
  };
}

async function clientMenuItems(page: BrowserPage) {
  await page.getByTestId('clients-page-menu').click();
  const menu = page.getByRole('menu');
  await menu.waitFor();
  const items = await menu.getByRole('menuitem').allInnerTexts();
  await page.keyboard.press('Escape');
  return items.map(item => item.trim()).sort();
}

const listFilters = ['Show paused Sub-accounts', 'Open the trash'];

it('a coordinator with no assigned businesses has no Wallet or new-business entry points in the agency console', async () => {
  const h = await boot();
  try {
    const owner = rest(h, OWNER);
    const employee = h.world.user('Sam');
    const role = ok<{ id: string }>(await owner.call('roles.create', { name: 'Agency navigation coordinator', rights: { clients: ['view'], contacts: ['view'] } }), 'create a view-only role');
    ok(await owner.call('users.role.set', { userId: employee.id, role: { roleId: role.id } }), 'set the coordinator role');
    ok(await owner.call('users.reach.set', { userId: employee.id, reach: { subAccountIds: [] } }), 'remove remaining business assignments');

    const page = await signInAtAgency(h, 'Sam');
    try {
      await page.locator('a[data-agency-page="dashboard"]:visible').click();
      const dashboard = page.getByTestId('agency-dashboard');
      await dashboard.getByText('No Sub-accounts yet', { exact: true }).waitFor();
      await page.waitForLoadState('networkidle');
      const coordinatorPages = await discoverablePages(page);
      const allowedPages = ['dashboard', 'clients', 'templates', 'settings'];
      expect.soft(coordinatorPages).toEqual({ sidebar: allowedPages, commands: allowedPages, billing: false, choosePlan: false });
      const homeOffersCreation = await dashboard.locator('a[href*="/agency/sub-accounts?create="]:visible').count();
      const walletInMenu = await page.locator('a[data-agency-page="wallet"]:visible').count();
      const commands = await commandChoices(page);

      await page.locator('a[data-agency-page="clients"]:visible').click();
      const clients = page.getByTestId('agency-clients');
      await clients.getByText('No Sub-accounts yet', { exact: true }).waitFor();
      await page.waitForLoadState('networkidle');
      expect.soft(await clientMenuItems(page)).toEqual([...listFilters].sort());
      const newBusinessButtons = await clients.getByRole('button', { name: 'New Sub-account', exact: true }).count();
      await page.goto(new URL('/agency/clients?create=true', page.url()).href);
      await clients.getByText('No Sub-accounts yet', { exact: true }).waitFor();
      await page.waitForLoadState('networkidle');
      const savedLinkOpensCreation = await page.getByTestId('create-client').isVisible();

      await page.goto(new URL('/agency/settings', page.url()).href);
      await page.getByTestId('agency-settings').waitFor();
      await page.waitForLoadState('networkidle');
      expect.soft(await page.getByTestId('pref-timeZone').isVisible(), 'the coordinator can use their own Preferences').toBe(true);
      expect.soft(await page.getByTestId('agency-settings-nav-activity').isVisible(), 'the whole-account Activity log is outside this role').toBe(false);
      expect.soft(await page.getByTestId('agency-settings-nav-privacy').isVisible(), 'no permitted account privacy controls').toBe(false);
      await page.goto(new URL('/agency/settings/privacy', page.url()).href);
      await page.getByTestId('agency-settings').waitFor();
      await page.waitForLoadState('networkidle');
      expect.soft(await page.getByText("You don't have access to Privacy settings", { exact: true }).isVisible()).toBe(true);
      expect.soft(await page.getByTestId('privacy-retention').isVisible()).toBe(false);
      expect.soft(await page.locator('#gemini-web-search').isVisible()).toBe(false);
      expect({ homeOffersCreation, walletInMenu, commands, newBusinessButtons, savedLinkOpensCreation }).toEqual({
        homeOffersCreation: 0, walletInMenu: 0, commands: { wallet: false, topUp: false, newClient: false },
        newBusinessButtons: 0, savedLinkOpensCreation: false,
      });
    } finally { await page.context().close(); }
  } finally { await h.close(); }
}, 120_000);

it('a billing and Brand viewer retains read access without funding, plan changes or creation controls', async () => {
  const h = await boot();
  try {
    const owner = rest(h, OWNER);
    const role = ok<{ id: string }>(await owner.call('roles.create', { name: 'Agency navigation bookkeeper', rights: { clients: ['view'], billing: ['view'], brands: ['view'] } }), 'create the billing viewer role');
    ok(await owner.call('users.role.set', { userId: h.world.user('Sam').id, role: { roleId: role.id } }), 'set the billing viewer role');
    const page = await signInAtAgency(h, 'Sam');
    try {
      await page.goto(new URL('/agency/clients', page.url()).href);
      await page.getByTestId('agency-clients').waitFor();
      await page.locator('a[data-agency-page="wallet"]:visible').click();
      await page.getByTestId('wallet-balance-amount').waitFor();
      await page.waitForLoadState('networkidle');
      expect(await commandChoices(page)).toEqual({ wallet: true, topUp: false, newClient: false });
      const bookkeeper = await discoverablePages(page);
      expect(bookkeeper.billing).toBe(true);
      expect.soft(bookkeeper.choosePlan).toBe(false);
      await page.locator('a[data-agency-page="settings"]:visible').click();
      await page.getByTestId('brand-Harbor Digital').waitFor();
      await page.waitForLoadState('networkidle');
      expect(await page.getByTestId('brand-create-open').isVisible()).toBe(false);
    } finally { await page.context().close(); }
  } finally { await h.close(); }
}, 120_000);

it('an agency Owner can still open the new-business dialog and find the Wallet and top-up commands', async () => {
  const h = await boot();
  try {
    const page = await signInAtAgency(h, OWNER);
    try {
      await page.goto(new URL('/agency/clients', page.url()).href);
      await page.getByTestId('create-client-open').waitFor();
      await page.waitForLoadState('networkidle');
      expect(await clientMenuItems(page)).toEqual([...listFilters, 'Export as CSV', 'View scheduled reports', 'Snapshots', 'Client plans'].sort());
      await page.getByTestId('create-client-open').click();
      await page.getByTestId('create-client').waitFor();
      await page.keyboard.press('Escape');
      await page.waitForLoadState('networkidle');
      expect(await commandChoices(page)).toEqual({ wallet: true, topUp: true, newClient: true });
      expect(await discoverablePages(page)).toEqual({ sidebar: Object.keys(agencyPages), commands: Object.keys(agencyPages), billing: true, choosePlan: true });
      await page.locator('a[data-agency-page="settings"]:visible').click();
      await page.getByTestId('agency-settings-section-brands').waitFor();
      await page.getByTestId('brand-create-open').waitFor();
      await page.getByTestId('agency-settings-nav-privacy').click();
      await page.getByTestId('close-export-start').waitFor();
      await page.getByTestId('privacy-retention').waitFor();
      const retention = page.getByTestId('privacy-retention').getByRole('combobox', { name: 'Activity log' });
      await retention.waitFor();
      expect(await retention.isEnabled()).toBe(true);
      expect(await page.locator('#gemini-web-search').isEnabled()).toBe(true);
    } finally { await page.context().close(); }
  } finally { await h.close(); }
}, 120_000);


it('a reporting specialist without Brand or client-plan rights can find saved reports and their personal Settings', async () => {
  const h = await boot();
  try {
    const owner = rest(h, OWNER);
    const role = ok<{ id: string }>(await owner.call('roles.create', {
      name: 'Agency navigation reporting specialist', rights: { clients: ['view'], reporting: ['view'], settings: ['view'] },
    }), 'create the reporting role');
    ok(await owner.call('users.role.set', { userId: h.world.user('Sam').id, role: { roleId: role.id } }), 'set the reporting role');
    const page = await signInAtAgency(h, 'Sam');
    try {
      await page.goto(new URL('/agency/clients', page.url()).href);
      await page.getByTestId('agency-clients').waitFor();
      await page.waitForLoadState('networkidle');
      expect.soft(await clientMenuItems(page)).toEqual([...listFilters, 'View scheduled reports'].sort());
      const nav = await discoverablePages(page);
      const reachable = ['dashboard', 'clients', 'templates', 'reports', 'settings'];
      expect.soft(nav).toEqual({ sidebar: reachable, commands: reachable, billing: false, choosePlan: false });

      await page.locator('a[data-agency-page="reports"]:visible').click();
      await page.getByTestId('reports-account').waitFor();
      await page.waitForLoadState('networkidle');
      await page.locator('[data-testid="reports-empty"], [data-testid="report-row"]').first().waitFor();
      expect.soft(await page.getByTestId('rollup-error').isVisible()).toBe(false);
      expect.soft(await page.getByTestId('report-new').isVisible()).toBe(false);
      await page.locator('a[data-agency-page="settings"]:visible').click();
      await page.getByTestId('agency-settings').waitFor();
      await page.waitForLoadState('networkidle');
      expect.soft(await page.getByTestId('pref-timeZone').isVisible(), 'opens the personal section on the Settings landing page').toBe(true);
      expect.soft(await page.getByTestId('agency-settings-nav-brands').isVisible()).toBe(false);
      const preferences = page.getByTestId('agency-settings-nav-preferences');
      await preferences.click();
      await page.getByTestId('pref-timeZone').waitFor();

      await page.getByTestId('agency-settings-nav-privacy').click();
      await page.getByTestId('privacy-retention').waitFor();
      await page.locator('#gemini-web-search').waitFor();
      const retention = page.getByTestId('privacy-retention').getByRole('combobox', { name: 'Activity log' });
      await retention.waitFor();
      expect(await retention.isDisabled()).toBe(true);
      expect(await page.locator('#gemini-web-search').isDisabled()).toBe(true);
      expect(await page.getByTestId('close-export-start').isVisible()).toBe(false);
    } finally { await page.context().close(); }
  } finally { await h.close(); }
}, 120_000);


it('Agency Settings distinguishes no permitted sections from a temporary permission lookup failure and reloads successfully', async () => {
  const h = await boot();
  try {
    const page = await signInAtAgency(h, OWNER);
    try {
      const settingsUrl = new URL('/agency/settings', page.url()).href;
      const sectionLookup = (url: URL) => url.pathname.endsWith('/session/get') && decodeURIComponent(url.search).includes('relay-connection.get');
      const observed = page.waitForResponse(response => sectionLookup(new URL(response.url())) && response.ok());
      await page.goto(settingsUrl);
      const real = await (await observed).json() as { data: Record<string, unknown> };
      await page.getByTestId('agency-settings-section-brands').waitFor();
      const empty = { ...real, data: { ...real.data, may: [] } };
      await page.route(sectionLookup, route => route.fulfill({ status: 200, json: empty }));
      await page.reload();
      await page.getByText("You don't have access to agency settings", { exact: true }).waitFor({ timeout: 8000 });
      expect(await page.getByTestId('brand-create-open').isVisible()).toBe(false);
      await page.unroute(sectionLookup);

      await page.route(sectionLookup, route => route.fulfill({ status: 503, json: { error: { code: 'internal', message: 'Permission lookup temporarily unavailable.' } } }));
      await page.reload();
      await page.getByText('Agency settings could not be loaded', { exact: true }).waitFor({ timeout: 8000 });
      await page.unroute(sectionLookup);
      await page.getByRole('button', { name: /reload|retry/i }).click();
      await page.getByTestId('brand-Harbor Digital').waitFor();
    } finally { await page.context().close(); }
  } finally { await h.close(); }
}, 120_000);
