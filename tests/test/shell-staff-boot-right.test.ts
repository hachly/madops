// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { afterAll, beforeAll, expect, it } from 'vitest';
import { boot, type Harness } from '../src/index.ts';
import { acceptanceTemplate } from '../src/acceptance/index.ts';
import { ok, rest } from './attack-phone.ts';
import type { BrowserPage } from '../src/browser.ts';

let h: Harness;
const owner = 'Owner of Harbor';
const staff = 'Sam';
beforeAll(async () => {
  h = await boot({ template: await acceptanceTemplate() });
  const account = rest(h, owner, null);
  const role = ok<{ id: string }>(await account.call('roles.create', { name: 'Named business reviewer', rights: { clients: ['view'], contacts: ['view'] } }), 'create a narrow Account role');
  ok(await account.call('users.role.set', { userId: h.world.user(staff).id, role: { roleId: role.id } }), 'assign it to staff already granted Acme');
}, 600_000);
afterAll(async () => { await h?.close(); });

async function checkAuthority(who: string, expected: boolean) {
  const session = rest(h, who, null);
  const boot = ok<{ may: string[] }>(await session.call('session.boot', { tools: ['clients.list'] }), 'read Account boot');
  expect(boot.may.includes('clients.list')).toBe(expected);
  const listed = await session.call('clients.list', { limit: 200 });
  expect(listed.ok).toBe(expected);
  return listed.ok ? (listed.data as { clients: { id: string; name: string }[] }).clients.map(c => c.name) : [];
}

function listReads(page: BrowserPage) {
  const limits: string[] = [];
  page.on('request', request => {
    const url = new URL(request.url());
    if (url.pathname === '/api/clients/list') limits.push(url.searchParams.get('limit') ?? 'default');
  });
  return limits;
}

it('opens the agency for the Owner without loading the client catalogue until the actual list opens', async () => {
  expect(await checkAuthority(owner, true)).toEqual(expect.arrayContaining(['Acme', 'Birch']));
  const browser = await h.browser();
  const page = await browser.page({ as: owner, subAccount: null });
  const reads = listReads(page);
  try {
    await page.goto('/agency');
    await page.getByTestId('agency-dashboard').waitFor();
    await page.waitForLoadState('networkidle');
    expect(reads, 'healthy agency shell does not fetch the client catalogue').toEqual([]);
    await page.goto('/agency/clients');
    const clients = page.getByTestId('agency-clients');
    await clients.getByText('Acme', { exact: true }).first().waitFor();
    await clients.getByText('Birch', { exact: true }).first().waitFor();
    expect(reads.length).toBeGreaterThan(0);
  } finally { await page.close(); }
}, 180_000);

it.each([
  { who: 'Acme Admin', agency: false },
  { who: staff, agency: true },
])('shows only the businesses the actual Account role and business grant allow for $who', async ({ who, agency }) => {
  const places = await checkAuthority(who, agency);
  if (agency) expect(places).toEqual(['Acme']);
  const contacts = await rest(h, who, 'Acme').call('contacts.list', { limit: 1 });
  const other = await rest(h, who, 'Birch').call('contacts.list', { limit: 1 });
  expect(contacts.ok).toBe(true);
  expect(other.ok).toBe(false);
  const browser = await h.browser();
  const page = await browser.page({ as: who, subAccount: 'Acme' });
  const reads = listReads(page);
  try {
    await page.goto(browser.path('Acme', 'contacts'));
    if (!agency) {
      await page.locator('nav a[data-module="home"]').first().waitFor();
      await page.waitForLoadState('networkidle');
      expect(await page.getByTestId('sub-account-switcher').count(), 'one business and no Account scope: its name stands alone, with no switcher').toBe(0);
      expect(await page.getByText('Birch', { exact: true }).count()).toBe(0);
      expect(await page.getByTestId('agency-view-link').count()).toBe(0);
      expect(reads, 'the business shell does not retrieve 200 Account clients').not.toContain('200');
      return;
    }
    await page.getByTestId('sub-account-switcher').click();
    await page.getByRole('menu').getByText('Acme', { exact: true }).waitFor();
    await page.waitForLoadState('networkidle');
    expect(await page.getByRole('menu').getByText('Birch', { exact: true }).count()).toBe(0);
    const agencyLink = page.getByTestId('agency-view-link');
    expect(await agencyLink.count()).toBe(agency ? 1 : 0);
    expect(reads, 'opening the business switcher does not retrieve 200 Account clients').not.toContain('200');
    if (agency) {
      await agencyLink.click();
      await page.waitForURL(url => url.pathname.startsWith('/agency'));
      await page.goto('/agency/clients');
      const clients = page.getByTestId('agency-clients');
      await clients.getByText('Acme', { exact: true }).first().waitFor();
      expect(await clients.getByText('Birch', { exact: true }).count()).toBe(0);
    }
  } finally { await page.close(); }
}, 180_000);

it('keeps account-closed and suspended-billing screens when the agency permission is refused', async () => {
  const browser = await h.browser();
  const cases = [
    { place: 'Kestrel', user: 'Owner of Kestrel', standing: 'closed' },
    { place: 'Juniper', user: 'Owner of Juniper', standing: 'suspended' },
  ] as const;
  for (const { place, user, standing } of cases) {
    const account = h.world.account(place).id;
    const page = await browser.page({ as: user, subAccount: null });
    const reads = listReads(page);
    try {
      if (standing === 'closed') {
        await h.pools.migrator.query('UPDATE accounts SET closed_at = now() WHERE id = $1', [account]);
      } else {
        await h.pools.migrator.query("UPDATE accounts SET suspended_at = now(), suspended_for = 'unpaid' WHERE id = $1", [account]);
      }
      const listed = await rest(h, user, null).call('clients.list', { limit: 1 });
      expect(listed).toMatchObject({ ok: false, error: { code: 'forbidden' } });
      const boot = await rest(h, user, null).call('session.boot', { tools: ['clients.list'] });
      if (boot.ok) expect((boot.data as { may: string[] }).may).not.toContain('clients.list');
      else expect(boot.error.code).toBe('forbidden');
      await page.goto('/agency');
      if (standing === 'closed') await page.getByRole('button', { name: /^Reopen/ }).waitFor();
      else await page.getByTestId('agency-suspended').waitFor();
      expect(reads).not.toContain('200');
      expect(reads).toContain('1');
    } finally {
      await page.close();
      await h.pools.migrator.query('UPDATE accounts SET closed_at = NULL, suspended_at = NULL, suspended_for = NULL WHERE id = $1', [account]);
    }
  }
}, 180_000);

it('opens Billing for a suspended Account with a billing-only staff role while its client catalogue stays refused', async () => {
  const account = rest(h, owner, null);
  const billingRole = ok<{ id: string }>(await account.call('roles.create', { name: 'Invoice reviewer', rights: { billing: ['view'] } }), 'create a billing-only role');
  ok(await account.call('users.role.set', { userId: h.world.user('Kim').id, role: { roleId: billingRole.id } }), 'assign the billing reviewer');
  expect(await checkAuthority('Kim', false)).toEqual([]);
  const billing = rest(h, 'Kim', null);
  expect((await billing.call('billing.get', {})).ok).toBe(true);
  const browser = await h.browser();
  const page = await browser.page({ as: 'Kim', subAccount: null });
  const reads = listReads(page);
  const accountId = h.world.account('Harbor').id;
  try {
    await h.pools.migrator.query("UPDATE accounts SET suspended_at = now(), suspended_for = 'unpaid' WHERE id = $1", [accountId]);
    const available = await billing.call('billing.get', {});
    expect(available).toMatchObject({ ok: true, data: { suspended: true } });
    await page.goto('/agency');
    await page.getByTestId('agency-suspended').getByRole('link').click();
    await page.getByTestId('settings-billing').waitFor();
    expect(new URL(page.url()).pathname).toBe('/agency/settings/billing');
    expect(reads).not.toContain('200');
  } finally {
    await page.close();
    await h.pools.migrator.query('UPDATE accounts SET suspended_at = NULL, suspended_for = NULL WHERE id = $1', [accountId]);
  }
}, 180_000);

it('rechecks the Account role on the next business navigation when staff lose agency access in an open tab', async () => {
  const account = rest(h, owner, null);
  const userId = h.world.user('Lee').id;
  const { id } = ok<{ id: string }>(await account.call('roles.create', { name: 'Business list viewer', rights: { clients: ['view'], contacts: ['view'] } }), 'make a role that can view the two granted businesses');
  ok(await account.call('users.role.set', { role: { roleId: id }, userId }), 'give Lee the Account role');
  expect(await checkAuthority('Lee', true)).toEqual(expect.arrayContaining(['Birch', 'Cedar']));
  const browser = await h.browser();
  const page = await browser.page({ as: 'Lee', subAccount: 'Birch' });
  const reads = listReads(page);
  try {
    await page.goto(browser.path('Birch', 'contacts'));
    const switcher = page.getByTestId('sub-account-switcher');
    await switcher.click();
    await page.getByTestId('agency-view-link').waitFor();
    ok(await account.call('roles.update', { id, rights: { contacts: ['view'] } }), 'retain the business grants but withdraw the Account client list');
    expect(await checkAuthority('Lee', false)).toEqual([]);
    await page.waitForTimeout(2150);
    const fresh = page.waitForResponse(r => new URL(r.url()).pathname === '/api/session/boot' && !r.request().headers()['sub-account-id']);
    await page.getByRole('menu').getByText('Cedar', { exact: true }).click();
    await page.waitForURL(url => url.pathname.startsWith('/s/' + h.world.subAccount('Cedar').id + '/'));
    await fresh;
    await switcher.click();
    await page.getByRole('menu').getByText('Cedar', { exact: true }).waitFor();
    expect(await page.getByTestId('agency-view-link').count()).toBe(0);
    expect(reads).not.toContain('200');
  } finally { await page.close(); }
}, 180_000);
