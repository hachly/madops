// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { expect, it } from 'vitest';
import { boot } from '../src/index.ts';
import { OWNER, ok, rest } from './attack-account.ts';

it('picks widely separated businesses for a staff invitation and grants just those two when accepted', async () => {
  const h = await boot();
  try {
    const brand = h.world.brand('Harbor Digital');
    const fixture = await h.pools.migrator.query<{ id: string; name: string }>(
      `INSERT INTO sub_accounts (id, account_id, brand_id, name)
       SELECT gen_random_uuid(), $1, $2, 'Branch ' || lpad(n::text, 3, '0') FROM generate_series(1, 205) AS n
       RETURNING id, name`, [brand.accountId, brand.id]);
    const first = fixture.rows.find(b => b.name === 'Branch 001')!;
    const last = fixture.rows.find(b => b.name === 'Branch 205')!;
    const browser = await h.browser();
    const page = await browser.page({ as: OWNER, subAccount: null });
    const picks: URL[] = [];
    page.on('request', request => {
      const url = new URL(request.url());
      if (url.pathname === '/api/clients/list' && ['50', '200'].includes(url.searchParams.get('limit') ?? '')) picks.push(url);
    });
    await page.goto('/agency/settings/staff');
    const editAdmin = page.getByTestId('reach-Admin of Harbor');
    await editAdmin.waitFor();
    await page.waitForLoadState('networkidle');
    const beforeEditing = picks.length;
    await editAdmin.click();
    const reach = page.getByTestId('user-reach');
    await reach.getByTestId('user-reach-reach').click();
    await page.getByRole('option', { name: 'No Sub-account yet', exact: true }).click();
    await expect.poll(() => reach.getByRole('checkbox').count()).toBe(0);
    await reach.getByRole('button', {name:'Cancel',exact:true}).click();
    expect(picks.slice(beforeEditing), 'Every business and agency-only modes do not fetch the business checklist').toHaveLength(0);

    const email = 'maris@paged-staff.example';
    await page.getByTestId('invite-open').click();
    const dialog = page.getByTestId('invite');
    await dialog.locator('#invite-email').fill(email);
    const list = dialog.getByTestId('invite-reach-list');
    const firstBox = list.getByRole('checkbox', {name:first.name,exact:true});
    const lastBox = list.getByRole('checkbox', {name:last.name,exact:true});
    await firstBox.click();
    expect(await lastBox.count()).toBe(0);
    const next = dialog.getByTestId('invite-business-pages-next');
    for (const name of ['Branch 050', 'Branch 100', 'Branch 150', 'Branch 200']) {
      await next.click();
      await list.getByRole('checkbox', {name,exact:true}).waitFor();
    }
    await lastBox.click();
    const previous = dialog.getByTestId('invite-business-pages-previous');
    for (const name of ['Branch 150', 'Branch 100', 'Branch 050', first.name]) {
      await previous.click();
      await list.getByRole('checkbox', {name,exact:true}).waitFor();
    }
    expect(await firstBox.isChecked()).toBe(true);
    expect(new Set(picks.slice(beforeEditing).map(url => url.searchParams.get('cursor'))).size).toBeGreaterThanOrEqual(5);
    await dialog.getByTestId('invite-submit').click();
    await page.getByTestId('invited-' + email).waitFor();
    await expect.poll(async () => {
      await h.engine?.settle();
      return h.fakes.email.sent.some(mail => mail.to.includes(email));
    }, { timeout: 30_000 }).toBe(true);
    const mail = h.fakes.email.sent.find(sent => sent.to.includes(email))!;
    const address = /https?:\/\/[^\s<>"']+/.exec(mail.text ?? mail.html ?? '')?.[0];
    if (!address) throw Error('The named invitation did not deliver an acceptance URL');
    const recipient = await browser.page({host: new URL(address).host});
    await recipient.goto(address);
    const password = 'Synthetic workspace invitation 81!';
    await recipient.locator('#invite-password').fill(password);
    await recipient.locator('#invite-again').fill(password);
    await recipient.locator('form button[type=submit]').click();
    await recipient.waitForURL((u) => u.pathname.startsWith('/s/'));
    const member = await h.pools.migrator.query<{ id: string }>('SELECT id FROM users WHERE account_id=$1 AND email=$2', [brand.accountId, email]);
    const granted = ok<{ reach: {subAccountIds:string[]} }>(await rest(h, OWNER).call('users.get', {id:member.rows[0]!.id}), 'read the actual accepted staff grant');
    expect([...granted.reach.subAccountIds].sort()).toEqual([first.id, last.id].sort());
  } finally {
    await h.close();
  }
}, 180_000);
