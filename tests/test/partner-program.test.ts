// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { randomUUID } from 'node:crypto';
import { expect, it } from 'vitest';
import { ADMIN, call, JUNIPER, ok, OWNER, withHarness } from './attack-billing.ts';

type Dashboard = {
  settings: Record<string, unknown>;
  plans: { name: string; id: string; founding: boolean }[];
  partners: { accountId: string; status: string }[];
  agreements: { id: string; signature: string; ownerSignature: string | null }[];
  referrals: { name: string | null; email: string | null; customerId: string }[];
  campaigns: { slug: string }[];
  ledger: { customerId: string; payoutId: string | null }[];
};

it('keeps operator invitations, signature order, grants and second-tier payouts separate across Accounts', async () => {
  await withHarness(async (h) => {
    const operator = h.staffOperator().driver('internal');
    const manage = (action: string, data: object) => operator.call('partners.manage', {action,data});
    const owner = (action: string, data: object) => call(h, OWNER, null, 'partners.update', {action,data});
    const read = async () => ok<Dashboard>(await call(h, OWNER, null, 'partners.dashboard', {}),'dashboard');
    const admin = async () => ok<Dashboard>(await operator.call('partners.admin', {}),'admin');
    const accountId = h.world.account('Harbor').id;
    const other = h.world.account('Juniper').id;
    const db = h.pools.migrator;
    const initial=await admin();
    const founding=initial.plans.find((p)=>p.founding)!;
    const standard=initial.plans.find((p)=>p.name==='Standard Affiliate')!;
    expect((await h.operator('Harbor').driver('internal').call('partners.admin', {})).ok).toBe(false);
    expect((await h.operator('Harbor').driver('internal').call('partners.manage', {action:'settings',data:{...initial.settings,mode:'disabled'}})).ok).toBe(false);
    expect((await admin()).settings['mode']).toBe('local');
    expect((await call(h, OWNER, null, 'partners.manage', {action:'settings',data:{}})).ok).toBe(false);
    ok(await manage('settings',{...initial.settings,siteUrl:'https://product.example',linkHost:'go.product.example'}),'settings');
    const invitation={accountId,code:'first',planId:founding.id,body:'A sample agreement',signature:'Operator Example'};
    ok(await manage('invite',invitation),'invite');
    const pending=await read();
    expect(pending.partners[0]?.status).toBe('pending');
    expect(pending.campaigns).toHaveLength(0);
    const offer=pending.agreements[0]!;
    expect(offer.signature).toBe('Operator Example');
    expect(offer.ownerSignature).toBeNull();
    const signing={id:offer.id,signature:'Owner Example'};
    expect((await call(h, ADMIN, null, 'partners.update',{action:'sign',data:signing})).ok).toBe(false);
    ok(await owner('sign',signing),'sign');
    expect((await owner('sign',signing)).ok).toBe(false);
    expect((await read()).partners[0]?.status).toBe('active');
    expect((await call(h,JUNIPER,null,'partners.dashboard',{})).ok).toBe(false);
    const adminId=(await h.tenant(ADMIN,null)).principal.id;
    ok(await owner('grant',{userId:adminId,permissions:['links']}),'grant');
    const limited=ok<Dashboard>(await call(h,ADMIN,null,'partners.dashboard',{}),'delegated links');
    expect(limited.agreements).toEqual([]);
    expect(limited.campaigns[0]?.slug).toBe('first');
    expect(limited.campaigns.some((c)=>c.slug==='join-first')).toBe(true);
    const link={name:'News',slug:'spring',kind:'referral',channel:'newsletter',destination:'https://product.example/pricing'};
    expect((await owner('campaign',{...link,destination:'https://product.example.other.test/'})).ok).toBe(false);
    ok(await owner('campaign',link),'campaign');
    ok(await call(h, JUNIPER, null, 'accounts.agency.switch', {}), 'create the second eligible agency');
    const recruited={...invitation,accountId:other,code:'second',recruiterId:accountId};
    expect((await manage('invite',recruited)).ok).toBe(false);
    ok(await manage('invite',{...recruited,planId:standard.id}),'standard recruit');
    const next=ok<Dashboard>(await call(h,JUNIPER,null,'partners.dashboard',{}),'recruit');
    ok(await call(h,JUNIPER,null,'partners.update',{action:'sign',data:{...signing,id:next.agreements[0]!.id}}),'second signature');
    const customerId=randomUUID();
    await db.query("INSERT INTO public.accounts (id,kind,name) VALUES ($1,'agency','Example buyer')",[customerId]);
    ok(await manage('attribute',{partnerId:other,customerId,reason:'First introduction'}),'attribute');
    expect((await read()).referrals[0]?.name).toBeNull();
    expect((await read()).referrals[0]?.customerId).not.toBe(customerId);
    expect(ok<Dashboard>(await call(h,JUNIPER,null,'partners.dashboard',{}),'buyer').referrals[0]?.name).toBe('Example buyer');
    await db.query(`INSERT INTO partners.ledger(partner_id,customer_id,invoice_id,event_key,tier,currency,revenue,commission,occurred_at)
      VALUES ($1,$2,'invoice','entry',2,'USD',100000000,5000000,now()-interval '2 months'),
      ($1,$2,'invoice','credit',2,'USD',-20000000,-1000000,now()-interval '1 month')`,[accountId,customerId]);
    const transfer={partnerId:accountId,currency:'USD',amount:4000000,through:new Date(Date.now()-86400000).toISOString().slice(0,10),reference:'external-1'};
    expect((await manage('pay',{...transfer,amount:5000000})).ok).toBe(false);
    await db.query("UPDATE partners.referrals SET risk='review' WHERE customer_id=$1",[customerId]);
    expect((await manage('pay',transfer)).ok).toBe(false);
    ok(await manage('risk',{customerId,approve:true,reason:'Confirmed identity'}),'review');
    ok(await manage('quote',{partnerId:accountId}),'calculate the buyout');
    await db.query('SELECT partners.digests()');
    await db.query('SELECT partners.digests()');
    const reports=await db.query("SELECT id FROM partners.notifications WHERE partner_id=$1 AND kind='statement'",[accountId]);
    expect(reports.rows).toHaveLength(1);
    ok(await manage('pay',transfer),'net settlement');
    expect((await manage('pay',transfer)).ok).toBe(false);
    const paid=await read();
    expect(paid.ledger).toHaveLength(2);
    expect(paid.ledger.every((l)=>l.payoutId && l.customerId===paid.referrals[0]?.customerId)).toBe(true);
    expect(ok<Dashboard>(await call(h,ADMIN,null,'partners.dashboard',{}),'limited').ledger).toEqual([]);
    ok(await manage('status',{accountId,status:'terminated',reason:'Ended by agreement'}),'terminate');
    expect((await read()).ledger).toHaveLength(2);
    expect((await owner('campaign',{...link,slug:'late'})).ok).toBe(false);
  });
},180_000);
