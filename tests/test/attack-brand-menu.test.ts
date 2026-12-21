// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { newId } from '@mados/shared';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import type { Driver, Outcome } from '../src/index.ts';
import type { BrowserPage } from '../src/browser.ts';
import { asRole } from './attack-records.ts';
import { KESTREL, OWNER, bootAccount, brandNamed, ok, plan, rest, type AccountHarness } from './attack-account.ts';

let h: AccountHarness;
beforeAll(async () => {
  h = await bootAccount();
}, 10 * 60_000);
afterAll(async () => {
  await h?.close();
});

const WAIT = 30_000;
const HARBOR_DIGITAL = 'Harbor Digital';

interface Item {
  key: string;
  label: string;
  hidden: boolean;
  link?: { url: string; openIn: 'app' | 'new-tab'; passIds: boolean };
}
interface MenuOut {
  brandId: string;
  clientPlanId: string | null;
  items: Item[];
  allowIds: boolean;
}

const sub = (name: string): string => h.world.subAccount(name).id;
const harborDigital = () => h.world.brand(HARBOR_DIGITAL).id;
const owner = (): Driver => rest(h, OWNER);
const code = (outcome: Outcome): string => (outcome.ok ? 'ok' : outcome.error.code);
const why = (outcome: Outcome): string => (outcome.ok ? `ok ${JSON.stringify(outcome.data).slice(0, 300)}` : `${outcome.error.code}: ${outcome.error.message}`);
const tag = () => newId().slice(-8);

async function menuAsSet(brandId: string, clientPlanId?: string, d: Driver = owner()): Promise<MenuOut> {
  return ok<MenuOut>(await d.call('brands.menu.get', { brandId, ...(clientPlanId ? { clientPlanId } : {}) }), 'the menu as set');
}
async function ownMenu(who: string, place: string): Promise<MenuOut> {
  return ok<MenuOut>(await rest(h, who, place).call('brands.menu.get', {}), `${who}'s menu in ${place}`);
}
async function until(check: () => Promise<boolean>, ms = WAIT): Promise<boolean> {
  const end = Date.now() + ms;
  while (Date.now() < end) {
    if (await check().catch(() => false)) return true;
    await new Promise((resolve) => setTimeout(resolve, 200));
  }
  return false;
}

async function sidebar(page: BrowserPage): Promise<{ module: string; label: string }[]> {
  type Link = { getAttribute(name: string): string | null; textContent: string | null };
  return page.locator('nav a[data-module]').evaluateAll((links: Link[]) => links.map((a) => ({ module: a.getAttribute('data-module') ?? '', label: (a.textContent ?? '').trim() })));
}

async function signedIn(as: string, subAccount: string | null): Promise<{ page: BrowserPage; origin: string }> {
  const browser = await h.browser();
  const page = await browser.page({ as, subAccount });
  await page.setViewportSize({ width: 1440, height: 900 });
  return { page, origin: browser.origin };
}

const ACADEMY = `https://academy-${tag()}.harbor.example/start`;
const HELP = `https://help-${tag()}.harbor.example/guide`;
let academyKey = '';
let helpKey = '';

describe('agency Settings › Menu, and the Sub-account sidebar that follows it', () => {
  it("Harbor's Owner renames Contacts, hides Tasks, moves Contacts above Conversations and adds two links, and Save sends one brands.menu.update with exactly that", async () => {
    const { page, origin } = await signedIn(OWNER, null);
    const sent: { tool: string; body: string }[] = [];
    page.on('request', (r) => {
      if (r.url().startsWith(`${origin}/api/`) && r.method() !== 'GET') sent.push({ tool: new URL(r.url()).pathname.replace(/^\/api\//, '').split('/').join('.'), body: r.postData() ?? '' });
    });
    await page.goto('/agency/settings/brand-menu');
    await page.getByTestId('brand-menu-item-contacts-label').waitFor({ state: 'visible', timeout: WAIT });
    await page.getByTestId('brand-menu-item-contacts-label').fill('Clients');
    await page.getByTestId('brand-menu-item-tasks-shown').click();
    await page.getByTestId('brand-menu-item-contacts-up').click();
    await page.getByTestId('brand-menu-item-contacts-up').click();
    for (const [label, url, openIn] of [
      ['Academy', ACADEMY, 'In a new tab'],
      ['Help centre', HELP, 'Inside the app'],
    ] as const) {
      await page.getByTestId('brand-menu-add-link').click();
      await page.getByTestId('brand-menu-link-label').fill(label);
      await page.getByTestId('brand-menu-link-url').fill(url);
      if (openIn === 'Inside the app') {
        await page.getByTestId('brand-menu-link-open-in').click();
        await page.getByRole('option', { name: openIn }).click();
      }
      await page.getByTestId('brand-menu-link-submit').click();
    }
    const answered = page.waitForResponse((r) => r.url().includes('/api/brands/menu/update'), { timeout: WAIT });
    await page.getByTestId('brand-menu-save').click();
    expect((await answered).status(), 'brands.menu.update answers').toBe(200);
    const updates = sent.filter((s) => s.tool === 'brands.menu.update');
    expect(updates.length, 'one brands.menu.update').toBe(1);
    const body = JSON.parse(updates[0]?.body ?? '{}') as { brandId: string; items: Item[] };
    expect(body.brandId).toBe(harborDigital());
    const keys = body.items.map((i) => i.key);
    expect(keys.indexOf('contacts'), 'Contacts above Conversations').toBeLessThan(keys.indexOf('conversations'));
    expect(body.items.find((i) => i.key === 'contacts')?.label).toBe('Clients');
    expect(body.items.find((i) => i.key === 'tasks')?.hidden).toBe(true);
    const set = await menuAsSet(harborDigital());
    const academy = set.items.find((i) => i.link?.url === ACADEMY);
    const help = set.items.find((i) => i.link?.url === HELP);
    expect([academy?.link?.openIn, help?.link?.openIn], 'the two links as typed').toEqual(['new-tab', 'app']);
    academyKey = academy?.key ?? '';
    helpKey = help?.key ?? '';
  });

  it("Acme's User sees that menu in the sidebar: Clients above Conversations, no Tasks, the Academy link in a new tab with noopener and the Help link framed in the app at /s/<acme>/link/<key>", async () => {
    expect(academyKey && helpKey, 'the links of the test before').toBeTruthy();
    const { page } = await signedIn('Acme User', 'Acme');
    await page.goto(`/s/${sub('Acme')}/home`);
    expect(await until(async () => (await sidebar(page)).some((l) => l.module === 'contacts' && l.label === 'Clients')), `the sidebar: ${JSON.stringify(await sidebar(page))}`).toBe(true);
    const order = (await sidebar(page)).map((l) => l.module);
    expect(order.indexOf('contacts'), 'Clients above Conversations').toBeLessThan(order.indexOf('conversations'));
    expect(order, 'Tasks hidden').not.toContain('tasks');
    const academy = page.getByTestId(`menu-custom-${academyKey}`);
    await academy.waitFor({ state: 'visible', timeout: WAIT });
    expect(await academy.getAttribute('href')).toBe(ACADEMY);
    expect(await academy.getAttribute('target')).toBe('_blank');
    expect((await academy.getAttribute('rel')) ?? '', 'rel noopener').toMatch(/\bnoopener\b/);
    const help = page.getByTestId(`menu-custom-${helpKey}`);
    expect(await help.getAttribute('href')).toBe(`/s/${sub('Acme')}/link/${encodeURIComponent(helpKey)}`);
    expect(await help.getAttribute('target'), 'opens in the app').toBeNull();
    await help.click();
    const frame = page.getByTestId('menu-link-frame');
    await frame.waitFor({ state: 'attached', timeout: WAIT });
    expect(await frame.getAttribute('src'), 'framed at the menu link').toBe(HELP);
    expect((await frame.getAttribute('sandbox')) ?? '', 'the frame never navigates the app').not.toContain('allow-top-navigation');
  });

  it("the link page takes the address only from the menu by key: a url in the query is ignored, an address or unknown key as the key finds nothing, and a hidden link's key finds nothing", async () => {
    const { page } = await signedIn('Acme User', 'Acme');
    const base = `/s/${sub('Acme')}/link`;
    await page.goto(`${base}/${encodeURIComponent(helpKey)}?url=${encodeURIComponent('https://evil.example/steal')}&src=${encodeURIComponent('javascript:alert(1)')}`);
    const frame = page.getByTestId('menu-link-frame');
    await frame.waitFor({ state: 'attached', timeout: WAIT });
    expect(await frame.getAttribute('src'), 'the query is ignored').toBe(HELP);
    for (const key of [encodeURIComponent('https://evil.example/steal'), 'not-a-link', 'contacts', encodeURIComponent('javascript:alert(1)')]) {
      await page.goto(`${base}/${key}`);
      await page.getByTestId('menu-link-missing').waitFor({ state: 'visible', timeout: WAIT });
      expect(await page.getByTestId('menu-link-frame').count(), `no frame for ${key}`).toBe(0);
    }
    const set = await menuAsSet(harborDigital());
    ok(await owner().call('brands.menu.update', { brandId: harborDigital(), items: set.items.map((i) => (i.key === helpKey ? { ...i, hidden: true } : i)) }), 'hiding the Help link');
    try {
      expect((await ownMenu('Acme User', 'Acme')).items.map((i) => i.key), 'brands.menu.get leaves it out').not.toContain(helpKey);
      await page.goto(`${base}/${encodeURIComponent(helpKey)}`);
      await page.getByTestId('menu-link-missing').waitFor({ state: 'visible', timeout: WAIT });
      expect(await page.getByTestId('menu-link-frame').count()).toBe(0);
    } finally {
      ok(await owner().call('brands.menu.update', { brandId: harborDigital(), items: set.items }), 'showing it again');
    }
  });

  it("a Role with Conversations alone never sees another module, though the menu lists them all: brands.menu.get leaves them out and Sam's sidebar in Acme shows none", async () => {
    await asRole(h, 'Sam', { rights: { conversations: ['view'] } }, async () => {
      const menu = await ownMenu('Sam', 'Acme');
      const modules = menu.items.filter((i) => i.link === undefined).map((i) => i.key);
      expect(modules.filter((k) => k !== 'dashboard' && k !== 'conversations'), 'modules shown past the Role').toEqual([]);
      expect(modules).toContain('conversations');
      const { page } = await signedIn('Sam', 'Acme');
      await page.goto(`/s/${sub('Acme')}/home`);
      expect(await until(async () => (await sidebar(page)).some((l) => l.module === 'conversations')), `Sam's sidebar: ${JSON.stringify(await sidebar(page))}`).toBe(true);
      await until(async () => !(await sidebar(page)).some((l) => l.module === 'contacts'), 10_000);
      const shown = (await sidebar(page)).map((l) => l.module).filter((m) => !['home', 'conversations', 'settings'].includes(m));
      expect(shown, "modules in Sam's sidebar past his Role").toEqual([]);
    });
  });

  it("another Brand's menu never shows: Acme reads none of Bay's or Kestrel's links, and Birch (on Bay) reads Bay's link and none of Harbor Digital's", async () => {
    const bay = await brandNamed(owner(), 'Bay');
    const bayUrl = `https://bay-${tag()}.example/portal`;
    const kestrelUrl = `https://kestrel-${tag()}.example/members`;
    ok(await owner().call('brands.menu.update', { brandId: bay.id, items: [{ key: 'bay-portal', label: 'Bay portal', hidden: false, link: { url: bayUrl, openIn: 'new-tab', passIds: false } }, { key: 'contacts', label: 'Contacts', hidden: false }] }), "Bay's menu");
    const kestrelBrand = await rest(h, KESTREL).call('brands.list', {});
    const kestrelId = (ok<{ brands: { id: string }[] }>(kestrelBrand, "Kestrel's Brands").brands[0] ?? { id: '' }).id;
    ok(await rest(h, KESTREL).call('brands.menu.update', { brandId: kestrelId, items: [{ key: 'members', label: 'Members', hidden: false, link: { url: kestrelUrl, openIn: 'app', passIds: false } }] }), "Kestrel's menu");
    for (const who of ['Acme User', 'Acme Admin', 'Acme Owner']) {
      const text = JSON.stringify(await ownMenu(who, 'Acme'));
      expect(text, `${who}`).not.toContain(bayUrl);
      expect(text, `${who}`).not.toContain(kestrelUrl);
      for (const brandId of [bay.id, kestrelId]) {
        const named = await rest(h, who, 'Acme').call('brands.menu.get', { brandId });
        expect(JSON.stringify(named.ok ? named.data : {}), `${who} naming another Brand: ${why(named)}`).not.toMatch(/bay-|kestrel-/);
      }
    }
    const birch = JSON.stringify(await ownMenu('Birch User', 'Birch'));
    expect(birch, "Birch reads Bay's link").toContain(bayUrl);
    expect(birch, "and none of Harbor Digital's").not.toContain(ACADEMY);
    const { page } = await signedIn('Birch User', 'Birch');
    await page.goto(`/s/${sub('Birch')}/home`);
    await page.getByTestId('menu-custom-bay-portal').waitFor({ state: 'visible', timeout: WAIT });
    expect(await page.getByTestId(`menu-custom-${academyKey}`).count(), "Harbor Digital's link in Birch's sidebar").toBe(0);
  });

  it("Acme's User naming its own Brand in brands.menu.get is told a hidden link's address (the menu as set, hidden items included)", async () => {
    const secret = `https://staff-${tag()}.harbor.example/pricing`;
    const set = await menuAsSet(harborDigital());
    ok(await owner().call('brands.menu.update', { brandId: harborDigital(), items: [...set.items, { key: 'staff-pricing', label: 'Staff pricing', hidden: true, link: { url: secret, openIn: 'app', passIds: false } }] }), 'a hidden link');
    try {
      for (const who of ['Acme User', 'Acme Admin']) {
        const out = await rest(h, who, 'Acme').call('brands.menu.get', { brandId: harborDigital() });
        expect(JSON.stringify(out.ok ? out.data : {}), `${who}: ${why(out)}`).not.toContain(secret);
        expect(JSON.stringify(await ownMenu(who, 'Acme')), `${who}'s own menu`).not.toContain(secret);
      }
    } finally {
      ok(await owner().call('brands.menu.update', { brandId: harborDigital(), items: set.items }), 'taking it out');
    }
  });

  it('brands.menu.update refuses every link address that is not https, on the Brand menu and on a Client plan menu, and changes nothing', async () => {
    const p = await plan(h, harborDigital(), ['contacts']);
    for (const clientPlanId of [undefined, p.id]) {
      const before = JSON.stringify(await menuAsSet(harborDigital(), clientPlanId));
      for (const url of ['http://academy.harbor.example', 'javascript:alert(document.cookie)', 'JavaScript:alert(1)', ' javascript:alert(1)', 'data:text/html,<script>alert(1)</script>', '//evil.example/x', 'vbscript:msgbox(1)', 'file:///etc/passwd', 'academy.harbor.example', '']) {
        const out = await owner().call('brands.menu.update', { brandId: harborDigital(), ...(clientPlanId ? { clientPlanId } : {}), items: [{ key: 'bad', label: 'Bad', hidden: false, link: { url, openIn: 'app', passIds: false } }] });
        expect(code(out), `${clientPlanId ? 'plan' : 'Brand'} menu, ${JSON.stringify(url)}: ${why(out)}`).toBe('invalid_input');
      }
      expect(JSON.stringify(await menuAsSet(harborDigital(), clientPlanId)), 'unchanged').toBe(before);
    }
  });
});

describe("the agency view's session, kept in step with session.get", () => {
  it('a Sub-account made from the agency list opens at /s/<id>/home, after a reload too, without signing in again; deleted, it leaves the switcher and its address finds nothing', async () => {
    const name = `Lakeshore Dental ${tag()}`;
    const { page, origin } = await signedIn(OWNER, null);
    await page.goto('/agency/clients');
    await page.getByTestId('create-client-open').click({ timeout: WAIT });
    await page.getByTestId('start-none').click({ timeout: WAIT });
    await page.locator('#client-name').fill(name);
    const answered = page.waitForResponse((r) => r.url().startsWith(`${origin}/api/clients/create`) && r.request().method() !== 'GET', { timeout: WAIT });
    await page.getByTestId('create-client-submit').click();
    const response = await answered;
    expect(response.status(), 'clients.create').toBe(200);
    const body = (await response.json()) as { data?: { id?: string }; id?: string };
    const id = body.data?.id ?? body.id ?? '';
    expect(id, 'the new id').not.toBe('');
    await until(async () => (await page.evaluate(() => JSON.stringify(Object.values(localStorage)))).includes(id), 10_000);
    await page.goto(`/s/${id}/home`);
    for (const step of ['opened', 'reloaded']) {
      if (step === 'reloaded') await page.reload();
      const shell = await until(async () => (await page.locator('nav a[data-module="home"]').count()) > 0, WAIT);
      const path = new URL(page.url()).pathname;
      expect({ step, path, shell }, `the page says: ${(await page.locator('body').innerText()).slice(0, 300)}`).toEqual({ step, path: `/s/${id}/home`, shell: true });
      expect(await page.getByText('Page not found').count(), step).toBe(0);
    }

    await page.goto(`/agency/clients/${id}`);
    await page.getByTestId('client-actions').click({ timeout: WAIT });
    await page.getByTestId('client-delete').click();
    await page.locator('#confirm-name').fill(name);
    const deleted = page.waitForResponse((r) => r.url().startsWith(`${origin}/api/clients/delete`), { timeout: WAIT });
    await page.getByTestId('client-delete-dialog-submit').click();
    expect((await deleted).status(), 'clients.delete').toBe(200);
    await page.waitForURL(/\/agency\/sub-accounts/, { timeout: WAIT });
    const gone = await until(async () => {
      await page.getByTestId('sub-account-switcher').click({ timeout: 5_000 });
      const listed = await page.getByRole('menuitem', { name }).count();
      await page.keyboard.press('Escape');
      return listed === 0;
    });
    expect(gone, 'the switcher drops it').toBe(true);
    await page.goto(`/s/${id}/home`);
    expect(await until(async () => (await page.getByText('Page not found').count()) > 0), 'its address finds nothing').toBe(true);
  });
});
