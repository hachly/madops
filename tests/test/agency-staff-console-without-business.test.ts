// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { afterAll, beforeAll, expect, it } from 'vitest';
import { signIn } from '../src/sign-in.ts';
import { BAY, bootWithBay, driverFor, staffToken, type AccessHarness } from './access/support.ts';
import { OWNER, ok, rest } from './attack-account.ts';

let h: AccessHarness;
beforeAll(async () => { h = await bootWithBay(); }, 180_000);
afterAll(async () => { await h?.drop(); });

it('a returning employee with no remaining assignments signs in to their primary agency console and keeps only their Role permissions', async () => {
  const employee = h.world.user('Sam');
  const primary = h.world.brand('Harbor Digital');
  const clientId = h.world.subAccount('Acme').id;
  const owner = rest(h, OWNER);
  const setup = h.makers['accounts.operating-business:setup'];
  if (!setup) throw new Error('The agency operating business fixture is missing.');
  const operatingId = await setup({
    tool: 'accounts.operating-business.open', field: '', subAccountId: null, made: {}, fakes: h.fakes,
    call: async (tool, input) => ok(await owner.call(tool, input), tool),
  });
  expect(ok(await owner.call('clients.get', { id: operatingId }), 'confirm the operating business')).toMatchObject({ operatingBusiness: true });
  const role = ok<{ id: string }>(await owner.call('roles.create', { name: 'Client coordinator', rights: { clients: ['view'], contacts: ['view', 'create', 'edit'] } }), 'create a limited agency Role');
  ok(await owner.call('users.role.set', { userId: employee.id, role: { roleId: role.id } }), 'set the employee Role');
  ok(await owner.call('users.reach.set', { userId: employee.id, reach: { subAccountIds: [clientId] } }), 'assign one client');

  const ownerToken = await staffToken(h, h.world.user(OWNER), primary, 'rest');
  const ownerIn = (subAccountId: string) => driverFor(h, 'rest', { host: primary.host, token: ownerToken, subAccountId });
  const workspaces = await Promise.all([clientId, operatingId].map(async id => {
    const contact = ok<{ id: string }>(await ownerIn(id).call('contacts.create', { firstName: 'Cara', lastName: 'Reed' }), 'create a known Contact in this workspace');
    return { id, contactId: contact.id };
  }));
  const browser = await h.browser();
  const password = signIn(h).setPassword('Sam');
  const open = async () => {
    const page = await browser.page({ host: primary.host });
    await page.goto('https://' + primary.host + '/sign-in');
    await page.locator('#sign-in-email').fill(employee.email);
    await page.locator('#sign-in-password').fill(password);
    await page.getByTestId('sign-in-submit').click();
    return page;
  };

  const before = await open();
  try {
    await before.getByTestId('account-menu').waitFor();
    const [client] = workspaces;
    if (!client) throw new Error('Missing assigned workspace.');
    const assigned = rest(h, 'Sam', 'Acme');
    ok(await assigned.call('contacts.get', { id: client.contactId }), 'the employee can open their assigned Contact');
    ok(await assigned.call('contacts.update', { id: client.contactId, lastName: 'Morgan' }), 'the employee can edit the Contact before access is removed');
  } finally { await before.context().close(); }

  ok(await owner.call('users.reach.set', { userId: employee.id, reach: { subAccountIds: [] } }), 'remove the last assignment');
  const returning = await open();
  try {
    await returning.waitForURL(url => url.host === primary.host && url.pathname.startsWith('/agency'), { timeout: 20_000 });
    await returning.getByTestId('account-menu').waitFor();
    const read = returning.waitForRequest(request => new URL(request.url()).pathname === '/api/clients/list');
    await returning.goto('https://' + primary.host + '/agency/clients');
    await returning.getByTestId('agency-clients').waitFor();
    const authorization = await (await read).headerValue('authorization');
    if (!authorization?.startsWith('Bearer ')) throw new Error('The returning employee did not authenticate the agency Clients screen.');
    const token = authorization.slice('Bearer '.length);
    const account = driverFor(h, 'rest', { host: primary.host, token });
    expect(ok(await account.call('clients.list', {}), 'the returning employee lists their clients')).toMatchObject({ clients: [] });
    expect(await account.call('wallet.get', {}), 'the Role has no Billing permission').toMatchObject({ ok: false, error: { code: 'forbidden' } });
    for (const workspace of workspaces) {
      const scoped = driverFor(h, 'rest', { host: primary.host, token, subAccountId: workspace.id });
      expect(await account.call('clients.get', { id: workspace.id })).toMatchObject({ ok: false, error: { code: 'not_found' } });
      expect(await scoped.call('contacts.get', { id: workspace.contactId })).toMatchObject({ ok: false, error: { code: 'not_found' } });
      expect(await scoped.call('contacts.update', { id: workspace.contactId, firstName: 'Changed' })).toMatchObject({ ok: false, error: { code: 'not_found' } });
      expect(ok(await ownerIn(workspace.id).call('contacts.get', { id: workspace.contactId }), 'the Owner reads back the original Contact')).toMatchObject({ firstName: 'Cara' });
    }
    await returning.goto('https://' + primary.host + '/s/' + clientId + '/contacts');
    await returning.goto('https://' + primary.host + '/agency/clients');
    await returning.getByTestId('agency-clients').waitFor();
    expect(new URL(returning.url()).pathname).toBe('/agency/sub-accounts');
    const bay = driverFor(h, 'rest', { host: BAY.host, token: await staffToken(h, employee, h.world.brand('Bay'), 'rest') });
    expect(await bay.call('clients.list', {}), 'no access to this agency’s secondary Brand').toMatchObject({ ok: false, error: { code: 'unauthenticated' } });
  } finally { await returning.context().close(); }
}, 180_000);

it('new agency invitations still require an explicit business selection', async () => {
  const owner = rest(h, OWNER);
  const email = 'drew@harbor-coordinator.example';
  for (const reach of [undefined, { none: true }, { subAccountIds: [] }]) {
    expect(await owner.call('users.invite', { email, role: { builtIn: 'user' }, reach })).toMatchObject({ ok: false, error: { code: 'invalid_input' } });
  }
  const invites = ok<{ invitations: { email: string }[] }>(await owner.call('users.invitations.list', {}), 'read pending invitations');
  expect(invites.invitations.map(item => item.email)).not.toContain(email);
});
