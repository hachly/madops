// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { expect, it } from 'vitest';
import { type Harness, NEUTRAL_HOST } from '../src/index.ts';
import { serveHost } from '../src/browser.ts';
import { ACME_ADMIN, call, ok, withHarness } from './attack-billing.ts';

const go = 'go.landing.example';
const app = 'https://' + NEUTRAL_HOST;
const signup = app + '/sign-up';
const landing = 'https://marketing.example';
const links = 'https://' + go;

async function configure(h: Harness, url: string) {
  const db = h.pools.migrator;
  const partner = h.world.account('Harbor').id;
  await db.query('UPDATE partners.settings SET data=data || $1::jsonb', [{ mode: 'local', linkHost: go, siteUrl: new URL(url).origin, signupUrl: signup }]);
  await db.query(`INSERT INTO partners.partners(account_id,code,plan_id,terms,status)
    SELECT $1,'harbor',id,terms,'active' FROM partners.plans WHERE name='Standard Affiliate'`, [partner]);
  await db.query(`INSERT INTO partners.campaigns(partner_id,slug,name,destination,kind) VALUES ($1,'harbor','Main',$2,'referral')`, [partner, url]);
}

it('serves the published customer site on partner-like paths while another host runs the program', async () => {
  await withHarness(async h => {
    const site = ok<{ url: string }>(await call(h, ACME_ADMIN, 'Acme', 'sites.projects.upload', {
      publish: true,
      files: [
        { path: 'index.html', content: '<h1>Customer home</h1>' },
        { path: 'r/harbor/index.html', content: '<h1>Customer page</h1>' },
        { path: 'r/harbor/qr.svg', content: '<svg xmlns="http://www.w3.org/2000/svg"><title>Customer drawing</title></svg>' },
        { path: 'partner.js', content: 'window.myCustomerSite = true;' },
        { path: 'partner/visit/index.html', content: '<h1>Customer visit</h1>' },
        { path: 'partner/connection/index.html', content: '<h1>Customer connection</h1>' },
      ],
    }), 'publish a real static site');
    const request = (path: string, method: string) => h.fetch(new URL(path, site.url).href, { method, headers: { accept: '*/*' } });
    const db = h.pools.migrator;
    await configure(h, site.url);
    await db.query('UPDATE partners.settings SET data=data || $1::jsonb', [{ linkHost: '', signupUrl: site.url }]);
    expect(await (await request('/partner.js', 'GET')).text()).toContain('window.myCustomerSite');
    expect(await (await request('/r/harbor', 'GET')).text()).toContain('Customer page');
    await db.query('UPDATE partners.settings SET data=data || $1::jsonb', [{ linkHost: go, signupUrl: signup }]);

    for (const [path, marker] of Object.entries({
      '/r/harbor': 'Customer page', '/partner.js': 'window.myCustomerSite', '/r/harbor/qr.svg': 'Customer drawing',
      '/partner/visit': 'Customer visit', '/partner/connection': 'Customer connection',
    })) {
      const response = await request(path, 'GET');
      expect.soft(await response.text(), path).toContain(marker);
      expect.soft(response.status, path).toBe(200);
      expect.soft((await request(path, 'HEAD')).status, path).toBe(200);
      for (const verb of ['POST', 'PUT', 'PATCH', 'DELETE', 'OPTIONS']) {
        expect.soft((await request(path, verb)).status, verb + ' ' + path).toBe(405);
      }
    }
    expect((await db.query('SELECT kind FROM partners.visits')).rows).toEqual([]);
    const active = await h.fetch('https://' + go + '/r/harbor', { method: 'GET', headers: { 'user-agent': 'Mozilla/5.0' } });
    expect(active.status).toBe(302);
    expect(new URL(active.headers.get('location')!).origin).toBe(new URL(site.url).origin);
  });
}, 180_000);

it('responds to host changes and keeps Cloud on app and active Brand hosts', async () => {
  await withHarness(async h => {
    const db = h.pools.migrator;
    const brand = 'https://' + h.world.brand('Harbor Digital').host;
    const scriptStatus = async (origin: string) => (await h.fetch(origin + '/partner.js', { method: 'GET', headers: {} })).status;
    expect(await scriptStatus(links)).toBe(404);
    expect(await scriptStatus(brand)).toBe(404);
    expect(await scriptStatus(app)).toBe(200);
    const cloudStatus = async (origin: string) => (await h.fetch(origin + '/partner/connection', { method:'POST', headers:{origin: landing}, body:'bad-id' })).status;
    expect(await cloudStatus(brand)).toBe(400);
    expect(await cloudStatus(app)).toBe(400);
    expect(await cloudStatus(links)).toBe(404);

    await configure(h, landing);
    expect(await scriptStatus(links)).toBe(200);
    await db.query('UPDATE partners.settings SET data=data || $1::jsonb', [{ linkHost: '' }]);
    expect((await h.fetch(app + '/r/harbor', { method: 'GET', headers: {} })).status).toBe(302);
    expect(await scriptStatus(links)).toBe(404);
    expect(await cloudStatus(links)).toBe(404);

    await db.query('UPDATE partners.settings SET data=data || $1::jsonb', [{ linkHost: new URL(brand).host }]);
    expect(await scriptStatus(links)).toBe(404);
    expect(await scriptStatus(brand)).toBe(200);
    expect((await h.fetch(brand + '/r/harbor', {method:'GET', headers:{}})).status).toBe(302);
    await db.query('UPDATE partners.settings SET data=data || $1::jsonb', [{ mode: 'disabled' }]);
    expect(await scriptStatus(brand)).toBe(404);
  });
}, 180_000);

it('loads a marketing embed from the configured host and hands the click to the real sign-up page', async () => {
  await withHarness(async h => {
    const db = h.pools.migrator;
    await configure(h, landing);
    const browser = await h.browser();
    const page = await browser.page({host:NEUTRAL_HOST});
    try {
      await serveHost(page.context(),go,browser.origin);
      // The production bot filter excludes the default HeadlessChrome user agent.
      await page.setExtraHTTPHeaders({ 'user-agent': 'Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/138.0.0.0 Safari/537.36' });
      await page.route(landing + '/**', route => route.fulfill({
        contentType:'text/html',
        body:`<script defer src="${links}/partner.js" data-signup="${signup}"></script>
          <a href="${signup}?plan=free">Start</a>
          <a href="https://outside.example/sign-up">External</a>`,
      }));
      await page.addInitScript({
        content: "window.addEventListener('partner-attribution', e => { document.documentElement.dataset.attribution = e.detail.referralClick; });",
      });
      await page.goto(links + '/r/harbor');
      await page.waitForURL(landing + '/**');
      const click = new URL(page.url()).searchParams.get('mp_click');
      expect(click).toBeTruthy();
      const start = page.getByRole('link',{name:'Start'});
      await page.locator('a[href*="mp_click="]').waitFor({timeout:10_000});
      expect(await start.getAttribute('href')).toBe(signup + '?plan=free&mp_click=' + click);
      expect(await page.getByRole('link',{name:'External'}).getAttribute('href')).toBe('https://outside.example/sign-up');
      await start.click();
      await page.getByTestId('sign-up-email').waitFor({timeout:15_000});
      await page.locator('html[data-attribution]').waitFor({state:'attached',timeout:10_000});
      expect(await page.locator('html').getAttribute('data-attribution')).toBe(click);
      expect((await db.query("SELECT kind FROM partners.visits ORDER BY kind")).rows).toEqual([{kind:'click'}, {kind:'view'}, {kind:'view'}]);
    } finally {
      await page.context().close();
    }
  });
}, 180_000);
