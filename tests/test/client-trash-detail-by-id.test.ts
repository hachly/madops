// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { afterAll, beforeAll, expect, it } from 'vitest';
import { boot, type Harness } from '../src/index.ts';
import { OWNER, ok, rest } from './attack-account.ts';
import { asRole } from './attack-records.ts';

let h: Harness;
let target: string;
const targetName = 'Zinnia workshop';
beforeAll(async () => {
  h = await boot();
  const brand = h.world.brand('Harbor Digital');
  target = h.world.subAccount('Birch').id;
  const admin = rest(h, OWNER);
  ok(await admin.call('users.reach.set', {userId:h.world.user('Kim').id, reach:{subAccountIds:[h.world.subAccount('Acme').id]}}), 'assign only Acme');
  const db = h.pools.migrator;
  await db.query(
    `WITH added AS (
       INSERT INTO sub_accounts (id,account_id,brand_id,name,deleted_at,paused_at)
       SELECT gen_random_uuid(), $1, $2, 'Archive ' || lpad(n::text,3,'0'), now(), now() FROM generate_series(1,205) n
       RETURNING id,account_id,deleted_at)
     INSERT INTO client_settings (sub_account_id,account_id,deleted_at,paused_at)
     SELECT id,account_id,deleted_at,deleted_at FROM added`, [brand.accountId, brand.id],
  );
  await db.query('UPDATE sub_accounts SET name=$2, deleted_at=now(), paused_at=now() WHERE id=$1', [target,targetName]);
  await db.query(`INSERT INTO client_settings(sub_account_id,account_id,deleted_at,paused_at)
    VALUES($1,$2,now(),now()) ON CONFLICT(sub_account_id,account_id)
    DO UPDATE SET deleted_at=EXCLUDED.deleted_at,paused_at=EXCLUDED.paused_at`, [target,brand.accountId]);
  await db.query("UPDATE client_settings SET contact=$2, address=$3 WHERE sub_account_id=$1", [
    target, JSON.stringify({email:'historic-office@example.invalid'}), JSON.stringify({line1:'Private historical address'}),
  ]);
  const first = ok<{clients: {id: string}[]}>(await admin.call('clients.list',{trash:true,limit:200}), 'first full Trash page');
  expect(first.clients).toHaveLength(200);
  expect(first.clients.map(c => c.id)).not.toContain(target);
  const exact = ok<{clients: {id:string}[]}>(await admin.call('clients.list',{trash:true,q:targetName}), 'the archived client');
  expect(exact.clients.map(c=>c.id)).toEqual([target]);
}, 120_000);
afterAll(async () => { await h?.close(); });

it('opens the correct archived business from a saved phone link beyond the first two hundred, and keeps the workspace closed', async () => {
  const page = await (await h.browser()).page({as:OWNER,subAccount:null});
  try {
    await page.setViewportSize({width:390,height:844});
    await page.goto('/agency/clients/'+target);
    await page.getByTestId('client-name').waitFor({timeout:8_000});
    expect(await page.getByTestId('client-name').innerText()).toBe(targetName);
    expect(await page.getByTestId('client-open').count()).toBe(0);
    await page.getByTestId('client-actions').click();
    await page.getByTestId('client-restore').waitFor();
    await page.reload();
    await page.getByText('In the trash and paused', {exact:true}).waitFor();
  } finally { await page.close(); }
}, 100_000);

it('keeps an unassigned archived business out of a staff member’s saved link', async () => {
  await asRole(h, 'Kim', {rights:{clients:['view']}}, async () => {
    const page = await (await h.browser()).page({as:'Kim',subAccount:null});
    try {
      await page.goto('/agency/clients/'+target);
      await page.getByText('This Sub-account is not in your reach',{exact:true}).waitFor({timeout:10_000});
      expect(await page.getByText(targetName,{exact:true}).count()).toBe(0);
      expect(await page.getByTestId('client-actions').count()).toBe(0);
    } finally { await page.close(); }
  });
}, 100_000);


it('keeps the historical directory summary separate from the live business profile and assigned staff scopes', async () => {
  const owner = rest(h, OWNER);
  expect((await owner.call('clients.get', {id:target})).ok).toBe(false);
  const summary = ok<{id:string;name:string;deletedAt:string;address:unknown;email:string|null}>(
    await owner.call('clients.get', {id:target, includeTrash:true}), 'read the archived directory row',
  );
  expect(summary).toMatchObject({id:target, name:targetName, address:null, email:null});
  expect(summary.deletedAt).toBeTruthy();
  expect(JSON.stringify(summary)).not.toContain('historic-office@example.invalid');
  expect(JSON.stringify(summary)).not.toContain('Private historical address');
  await asRole(h, 'Kim', {rights:{clients:['view']}}, async () => {
    expect((await rest(h,'Kim').call('clients.get',{id:target,includeTrash:true})).ok).toBe(false);
  });
  expect((await rest(h, OWNER,'Acme').call('clients.get',{id:target,includeTrash:true})).ok).toBe(false);
});
