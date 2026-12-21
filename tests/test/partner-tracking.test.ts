// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { expect, it } from 'vitest';
import { NEUTRAL_HOST, restDriver } from '../src/index.ts';
import { signUpInput } from '../src/sign-up.ts';
import { ADMIN, call, JUNIPER, ok, OWNER, withHarness } from './attack-billing.ts';

const headers = { 'user-agent': 'Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/138.0.0.0 Safari/537.36' };
const site = 'https://landing.example';
const links = 'https://go.landing.example';
const signup = 'https://' + NEUTRAL_HOST + '/sign-up';

it('follows an approved short link and campaign, avoids duplicate clicks, and snapshots an introduction only at sign-up', async () => {
  await withHarness(async h => {
    const db = h.pools.migrator;
    const api = restDriver({ registry: h.registry, client: h.client, fetch: h.fetch, host: NEUTRAL_HOST, subAccountId: null, token: () => Promise.resolve(null) });
    const flags = async () => ok<{ partnerCodes?: boolean }>(await api.call('accounts.signup.check', { token: 'host' }), 'signup availability');
    expect((await flags()).partnerCodes).toBeUndefined();
    const direct = h.world.account('Harbor').id;
    const recruiter = h.world.account('Kestrel').id;
    await db.query('UPDATE partners.settings SET data = data || $1::jsonb', [{ linkHost: new URL(links).host, siteUrl: site, signupUrl: signup }]);
    await db.query(`INSERT INTO partners.partners (account_id,code,plan_id,terms,status)
      SELECT $1,'kestrel',id,terms || '{"secondBps":1000,"canRecruit":true}','active' FROM partners.plans WHERE name='Standard Affiliate'`, [recruiter]);
    await db.query(`INSERT INTO partners.partners (account_id,code,plan_id,terms,status,recruiter_id)
      SELECT $1,'harbor',id,terms || '{"directBps":3000}','active',$2 FROM partners.plans WHERE name='Standard Affiliate'`, [direct, recruiter]);
    await db.query(`INSERT INTO partners.campaigns(partner_id,slug,name,destination,kind)
      VALUES ($1,'youtube','Video',$3,'referral'),($2,'invite','Invite',$4,'recruit')`, [direct, recruiter, site + '/pricing?plan=agency', signup]);
    await db.query(`INSERT INTO partners.discounts(code,bps,currency,months,max_uses,partner_id) VALUES ('EARLY',2000,'USD',3,1,$1)`, [direct]);

    expect((await flags()).partnerCodes).toBe(true);
    const open = (path: string, extra = {}) => h.fetch(links + '/r/' + path, { method: 'GET', headers: { ...headers, ...extra } });
    const visit = (body: object, origin = site) => h.fetch(links + '/partner/visit', { method: 'POST', headers: { ...headers, origin }, body: JSON.stringify(body) });
    expect((await open('youtube/qr.svg')).headers.get('content-type')).toMatch(/^image\/svg\+xml/);
    expect((await open('youtube', { 'user-agent': 'Slackbot-LinkExpanding 1.0' })).status).toBe(302);
    expect((await open('youtube', { dnt: '1' })).status).toBe(302);
    expect((await visit({ code: 'harbor', sub: 'youtube' }, 'https://other.example')).status).toBe(403);
    expect((await h.fetch(site + '/r/youtube', { method: 'GET', headers })).status).toBe(404);

    const click = await open('youtube');
    expect(click.status).toBe(302);
    const url = new URL(click.headers.get('location')!);
    expect(url.origin).toBe(site);
    expect(url.searchParams.get('plan')).toBe('agency');
    expect(url.searchParams.get('ref')).toBe('harbor');
    const referralClick = url.searchParams.get('mp_click');
    expect(referralClick).toBeTruthy();
    const page = await visit({ click: referralClick });
    expect(page.headers.get('access-control-allow-origin')).toBe(site);
    expect(await page.json()).toMatchObject({ kind: 'referral', click: referralClick });
    const traffic = await db.query('SELECT kind FROM partners.visits WHERE partner_id=$1 ORDER BY kind', [direct]);
    expect(traffic.rows).toEqual([{ kind: 'click' }, { kind: 'view' }]);
    const recruitClick = new URL((await open('invite')).headers.get('location')!).searchParams.get('mp_recruit');
    expect(recruitClick).toBeTruthy();

    const create = (n: number, extra: object) => api.call('accounts.signup.create', {
      ...signUpInput({ accountName: 'Example Customer ' + n, email: 'partner' + n + '@example.org' }), referralClick, ...extra,
    });
    expect(ok(await create(1, { recruitClick, discountCode: 'early' }), 'introduce customer')).toMatchObject({ status: 'confirm-email' });
    const referrals = () => db.query(`SELECT r.partner_id,r.recruiter_id,r.recruited_by,r.terms->>'directBps' AS rate,
      r.recruiter_terms->>'secondBps' AS second_rate,discount_code,source FROM partners.referrals r ORDER BY signed_up_at`);
    expect((await referrals()).rows).toEqual([{ partner_id: direct, recruiter_id: recruiter, recruited_by: recruiter, rate: '3000', second_rate: '1000', discount_code: 'EARLY', source: 'link' }]);
    expect((await create(2, { discountCode: 'EARLY' })).ok).toBe(false);
    expect(ok(await create(2, { referralCode: 'Kestrel' }), 'manual code wins')).toMatchObject({ status: 'confirm-email' });
    expect((await referrals()).rows[1]).toMatchObject({ partner_id: recruiter, recruiter_id: null, source: 'code' });
    await db.query("UPDATE partners.visits SET at=now()-interval '91 days'");
    expect(ok(await create(3, { recruitClick }), 'expired attribution')).toMatchObject({ status: 'confirm-email' });
    expect((await referrals()).rows).toHaveLength(2);
    await db.query("UPDATE partners.settings SET data=data || $1::jsonb", [{ linkHost: NEUTRAL_HOST }]);
    const firstParty = (extra = {}) => h.fetch('https://' + NEUTRAL_HOST + '/r/youtube', { method: 'GET', headers: { ...headers, ...extra } });
    const directClick = await firstParty();
    const id = new URL(directClick.headers.get('location')!).searchParams.get('mp_click');
    expect(directClick.headers.get('set-cookie')).toContain('__Host-madops-referral=' + id + '; Path=/; Max-Age=7776000; Secure; SameSite=Lax');
    expect((await firstParty({ 'sec-gpc': '1' })).headers.get('set-cookie')).toBeNull();
    await db.query("UPDATE partners.campaigns SET archived=true WHERE slug='youtube'");
    expect((await firstParty()).status).toBe(404);
  });
}, 180_000);

it('pairs two consenting Account Owners, exposes only the active public URL and honors revocation', async () => {
  await withHarness(async h => {
    const db = h.pools.migrator;
    const partner = h.world.account('Harbor').id;
    const origin = 'https://my.install.example';
    const endpoint = 'https://' + NEUTRAL_HOST + '/partner/connection';
    await db.query('UPDATE partners.settings SET data=data || $1::jsonb', [{mode: 'both', siteUrl:site, linkHost:new URL(links).host, cloudUrl: 'https://' + NEUTRAL_HOST + '/agency/partners'}]);
    await db.query(`INSERT INTO partners.partners (account_id,code,plan_id,terms,status)
      SELECT $1,'harbor',id,terms,'active' FROM partners.plans WHERE name='Standard Affiliate'`, [partner]);
    await db.query(`INSERT INTO partners.campaigns(partner_id,slug,name,destination,kind)
      VALUES ($1,'harbor','Main',$2,'referral')`, [partner, site]);
    ok(await call(h, JUNIPER, null, 'accounts.agency.switch', {}), 'enable other agency');
    const update = (who:string, data:object) => call(h,who,null,'accounts.partner-cloud.update',data);
    const read = (who:string) => call(h,who,null,'accounts.partner-cloud.get',{});
    expect((await read(ADMIN)).ok).toBe(false);
    expect((await update(JUNIPER,{action:'request', origin:'http://unsafe.example'})).ok).toBe(false);
    const request = ok<{request:{id:string}}>(await update(JUNIPER,{action:'request',origin}), 'pairing request').request;
    const status = (from:string) => h.fetch(endpoint,{method:'POST',headers:{origin:from},body:request.id});
    expect((await status(origin)).status).toBe(404);
    const approve = {action:'approve', origin,id:request.id};
    expect((await update(JUNIPER,approve)).ok).toBe(false);
    expect((await update(ADMIN,approve)).ok).toBe(false);
    ok(await update(OWNER,approve),'publish');
    expect((await status('https://different.example')).status).toBe(404);
    const result = await status(origin);
    expect(result.headers.get('access-control-allow-origin')).toBe(origin);
    expect(await result.json()).toEqual({url:links + '/r/harbor'});
    ok(await update(OWNER,{action:'revoke',id:request.id}),'withdraw');
    expect((await status(origin)).status).toBe(404);
    expect((await update(OWNER,approve)).ok).toBe(false);
    ok(await update(JUNIPER,{action:'disconnect'}),'disconnect');
    expect(ok(await read(JUNIPER),'read own state')).toMatchObject({request:null});
  });
},180_000);
