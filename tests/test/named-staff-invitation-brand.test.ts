// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { afterAll, beforeAll, expect, it } from 'vitest';
import { acceptanceTemplate } from '../src/acceptance/index.ts';
import { boot, type Harness } from '../src/index.ts';
import { OWNER, ok, rest, type BrandOut, type ClientOut } from './attack-account.ts';

let h: Harness;
let brand: BrandOut;
let client: ClientOut;

beforeAll(async () => {
  h = await boot({ template: await acceptanceTemplate(), engine: true });
  const owner = rest(h, OWNER);
  brand = ok<BrandOut>(await owner.call('brands.create', { name: 'Cedar Studio' }), 'create the second Brand');
  client = ok<ClientOut>(await owner.call('clients.create', {
    name: 'Cedar Florists', brandId: brand.id, timeZone: 'Europe/London',
  }), 'open a client under Cedar Studio');
}, 180_000);
afterAll(async () => { await h?.close(); });

async function invitationFor(email: string): Promise<URL> {
  await expect.poll(async () => {
    await h.engine?.settle();
    return h.fakes.email.sent.filter(mail => mail.to.includes(email)).length;
  }, { timeout: 30_000 }).toBe(1);
  const mail = h.fakes.email.sent.find(mail => mail.to.includes(email));
  const link = /https?:\/\/[^\s<>"']+/.exec(mail?.text ?? mail?.html ?? '')?.[0];
  if (!link) throw new Error('The simulated inbox has no invitation link');
  return new URL(link);
}

it('a teammate invited from the agency can use the emailed link to sign in to their only client on its Brand', async () => {
  const email = 'mira@cedar-florists.example';
  const browser = await h.browser();
  const agency = await browser.page({ as: OWNER, subAccount: null });
  try {
    await agency.goto('/agency/settings/staff');
    await agency.getByTestId('invite-open').click();
    const invite = agency.getByTestId('invite');
    await invite.locator('#invite-email').fill(email);
    await invite.getByRole('checkbox', { name: client.name, exact: true }).check();
    await invite.getByTestId('invite-submit').click();
    await agency.getByTestId('invited-' + email).waitFor();
  } finally { await agency.context().close(); }

  const invitation = await invitationFor(email);
  expect(invitation.hostname).toBe(brand.appHost);
  const phone = await browser.page({ host: invitation.host, phone: { width: 390, height: 844 } });
  try {
    const password = 'Cedar florists test account 42!';
    await phone.goto(invitation.href);
    await phone.locator('#invite-password').fill(password);
    await phone.locator('#invite-again').fill(password);
    await phone.locator('form button[type=submit]').click();
    await phone.waitForURL(url => url.hostname === invitation.hostname && url.pathname.startsWith('/s/' + client.id + '/'));
    const contacts = phone.waitForResponse(response =>
      new URL(response.url()).pathname === '/api/contacts/list' && response.request().method() === 'GET');
    await phone.goto(new URL('/s/' + client.id + '/contacts', invitation).href);
    expect((await contacts).status()).toBe(200);
    await phone.getByRole('heading', { name: 'Contacts', exact: true }).first().waitFor();
  } finally { await phone.context().close(); }
}, 120_000);

it('an invitation covering the issuing Brand and a second Brand keeps the issuing Brand even when its business is listed second', async () => {
  const email = 'eli@harbor-staff.example';
  const owner = rest(h, OWNER);
  ok(await owner.call('users.invite', {
    email, role: { builtIn: 'user' }, reach: { subAccountIds: [client.id, h.world.subAccount('Acme').id] },
  }), 'invite to businesses on both Brands');
  const invitation = await invitationFor(email);
  expect(invitation.hostname).toBe(h.world.brand('Harbor Digital').host);
}, 60_000);
