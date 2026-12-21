// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { expect, it } from 'vitest';
import { boot } from '../src/index.ts';
import { ok, OWNER, rest } from './attack-records.ts';

it('loads creation-only choices when the dialog opens and creates one unbilled Sub-account with the entered details', async () => {
  const h = await boot();
  try {
    const account = rest(h, OWNER, null);
    const tag = ok<{ id: string }>(await rest(h, OWNER, 'Cedar').call('tags.create', { name: 'Spring appointment' }), 'add a sample tag');
    const snap = ok<{ id: string }>(await account.call('snapshots.create', {
      name: 'Spring appointment setup', fromSubAccountId: h.world.subAccount('Cedar').id, items: [{ kind: 'tag', id: tag.id }],
    }), 'save a local Snapshot');
    const { starters } = ok<{ starters: { id: string; name: string }[] }>(await account.call('snapshots.starters.list', {}), 'list starter choices');
    const starter = starters[0];
    if (!starter) throw new Error('Expected a seeded starter Snapshot');
    const browser = await h.browser();
    const page = await browser.page({ as: OWNER, subAccount: null });
    try {
      const reads: string[] = [];
      page.on('request', req => { reads.push(new URL(req.url()).pathname); });
      const choices = ['/api/brands/list', '/api/snapshots/list', '/api/snapshots/starters/list'];
      await page.goto('/agency/clients');
      await page.getByTestId('clients-table').waitFor();
      await page.waitForLoadState('networkidle');
      expect(reads).toContain('/api/client-plans/list');
      expect(reads.filter(path => choices.includes(path))).toEqual([]);
      const open = page.getByTestId('create-client-open');
      await open.click();
      const dialog = page.getByTestId('create-client');
      await dialog.waitFor();
      await dialog.getByTestId('start-snapshot:' + snap.id).waitFor();
      expect(await dialog.getByTestId('start-starter:' + starter.id).innerText()).toContain(starter.name);
      expect(choices.filter(path => reads.includes(path))).toEqual(choices);
      await dialog.getByTestId('start-none').click();
      expect(await dialog.locator('#client-brand').innerText()).toContain('Harbor');
      expect(await dialog.locator('#client-plan').innerText()).toBe('No plan');
      const contactEmail = dialog.getByRole('textbox', { name: 'Email', exact: true });
      const helpIds = (await contactEmail.getAttribute('aria-describedby') ?? '').split(/\s+/).filter(Boolean);
      const descriptions: string[] = [];
      for (const id of helpIds) {
        const description = dialog.locator(`[id="${id}"]`);
        if (await description.isVisible()) descriptions.push(await description.innerText());
      }
      const help = descriptions.join(' ');
      expect(help, 'the visible Email field description says the email is where the invitation goes').toMatch(/\binvit\w*\b/i);
      const name = 'Seabrook Family Clinic';
      await dialog.locator('#client-name').fill(name);
      await dialog.locator('#client-email').fill('office@seabrook.example');
      await dialog.getByRole('button', { name: 'Cancel', exact: true }).click();
      await dialog.waitFor({ state: 'hidden' });
      await open.click();
      await dialog.getByTestId('start-none').click();
      expect(await dialog.locator('#client-name').inputValue()).toBe(name);
      expect(await dialog.locator('#client-email').inputValue()).toBe('office@seabrook.example');
      await dialog.getByTestId('create-client-submit').click();
      await dialog.waitFor({ state: 'hidden' });
      const { clients } = ok<{ clients: { id: string; name: string; email: string; clientPlanId: string | null }[] }>(
        await account.call('clients.list', { q: name }), 'read the newly created business',
      );
      expect(clients).toHaveLength(1);
      const client = clients[0]!;
      expect(client).toMatchObject({ name, email: 'office@seabrook.example', clientPlanId: null });
      const businessOwner = (await h.signedIn(h.world.user(OWNER).email, { subAccountId: client.id })).driver('rest');
      const { invitations } = ok<{ invitations: { email: string }[] }>(await businessOwner.call('users.invitations.list', {}), 'list the new workspace invitations');
      expect(invitations.map(invitation => invitation.email)).not.toContain(client.email);
      expect(h.fakes.email.sent.filter(mail => mail.to.includes(client.email))).toHaveLength(0);
      await page.getByTestId('switch-to-' + name).click();
      await page.waitForURL(url => url.pathname.startsWith('/s/' + client.id + '/'));
      await page.getByTestId('menu-foot').getByRole('link', { name: 'Settings', exact: true }).click();
      await page.getByRole('searchbox', { name: /search settings/i }).fill('Team');
      const team = page.getByTestId('settings-nav-staff');
      expect(await team.innerText()).toContain('Team');
      await team.click();
      const staff = page.getByTestId('settings-staff');
      await staff.getByRole('heading', { name: 'Team', exact: true }).waitFor();
      const invite = staff.getByRole('button', { name: 'Invite', exact: true });
      await invite.waitFor();
      expect(await invite.isEnabled()).toBe(true);
    } finally { await page.context().close(); }
  } finally { await h.close(); }
}, 180_000);
