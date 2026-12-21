// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { randomUUID, createHmac } from 'node:crypto';
import type { Page, Route } from '@playwright/test';
import { newId } from '@mados/shared';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import type { Driver, Harness, Outcome } from '../src/index.ts';
import { asRole, b64, bootRecords, ok, STAFF_ACTIONS } from './attack-records.ts';

const OWNER = 'Owner of Harbor';
const KESTREL = 'Owner of Kestrel';
const HARBOR_DIGITAL = 'Harbor Digital';
const FAKE_SECRET = 'whsec_fake_provider_for_tests_only';
const WAIT = 30_000;
const LONG = 4 * 60_000;

let h: Harness;
beforeAll(async () => {
  h = await bootRecords({ engine: true });
}, 10 * 60_000);
afterAll(async () => {
  await h?.close();
});

interface Client {
  id: string;
  name: string;
  tags: string[];
  locked: string[];
  pausedAt: string | null;
  deletedAt: string | null;
  timeZone: string;
  country: string | null;
}

const sub = (name: string): string => h.world.subAccount(name).id;
const rest = (who: string, subAccount: string | null = null): Driver => h.as(who, { subAccount }).driver('rest');
const owner = (): Driver => rest(OWNER);
const code = (outcome: Outcome): string => (outcome.ok ? 'ok' : outcome.error.code);
const why = (outcome: Outcome): string => (outcome.ok ? `ok ${JSON.stringify(outcome.data).slice(0, 300)}` : `${outcome.error.code}: ${outcome.error.message}`);
const sleep = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms));

async function client(id: string): Promise<Client> {
  return ok<Client>(await owner().call('clients.get', { id }), `reading Sub-account ${id}`);
}

async function newClient(name: string): Promise<string> {
  return ok<{ id: string }>(await owner().call('clients.create', { name, timeZone: 'America/Chicago' }), `making ${name}`).id;
}

async function untag(id: string): Promise<void> {
  const { tags } = await client(id);
  if (tags.length) await owner().call('clients.tags.remove', { ids: [id], tags });
}

async function unlockAll(id: string): Promise<void> {
  await owner().call('clients.settings.lock', { id, settings: ['name', 'address', 'logo', 'timeZone', 'brand'], locked: false });
}

async function until<T>(read: () => Promise<T>, done: (value: T) => boolean): Promise<T> {
  const end = Date.now() + WAIT;
  let value = await read();
  while (!done(value) && Date.now() < end) {
    await sleep(200);
    value = await read();
  }
  return value;
}

const entryOf = (outcome: Outcome, what: string): string => {
  if (!outcome.ok) throw new Error(`${what}: ${JSON.stringify(outcome.error)}`);
  const id = (outcome.operation as { entryId?: string } | null)?.entryId;
  if (!id) throw new Error(`${what}: no Activity log entry`);
  return id;
};

async function agencyPage(who = OWNER): Promise<Page> {
  const browser = await h.browser();
  const page = await browser.page({ as: who, subAccount: null });
  await page.setViewportSize({ width: 1440, height: 900 });
  return page;
}

function changesOf(page: Page, origin: string): { tool: string; body: Record<string, unknown> }[] {
  const sent: { tool: string; body: Record<string, unknown> }[] = [];
  const api = `${origin}/api/`;
  page.on('request', (r) => {
    if (r.url().startsWith(api) && r.method() === 'POST') sent.push({ tool: new URL(r.url()).pathname.replace(/^\/api\//, '').split('/').join('.'), body: JSON.parse(r.postData() ?? '{}') as Record<string, unknown> });
  });
  return sent;
}

const mayAnswered = (page: Page, tool: string) =>
  page.waitForResponse((r) => r.url().includes('/api/session/get') && decodeURIComponent(r.url()).includes(tool), { timeout: WAIT });

const answered = (page: Page, tool: string) => page.waitForResponse((r) => r.url().includes(`/api/${tool.split('.').join('/')}`) && r.request().method() === 'POST', { timeout: WAIT });

const row = (page: Page, name: string) => page.locator(`tr[data-client="${name}"]`);

async function rowTags(page: Page, name: string): Promise<string[]> {
  return (await row(page, name).locator('button[aria-label^="Show the Sub-accounts tagged"]').allInnerTexts()).map((t) => t.trim());
}

async function rowNames(page: Page): Promise<string[]> {
  const names: string[] = [];
  for (const shown of await page.locator('tr[data-client]').all()) names.push((await shown.getAttribute('data-client')) ?? '');
  return names;
}

async function openList(page: Page, query = ''): Promise<void> {
  await page.goto(`/agency/clients${query}`);
  await page.locator('tr[data-client]').first().waitFor({ state: 'visible', timeout: WAIT });
}

async function tagRow(page: Page, name: string, tags: readonly string[], action: 'tag' | 'untag' = 'tag') {
  await page.getByTestId(`client-menu-${name}`).click();
  await page.getByTestId(`client-${action}-${name}`).click();
  await page.getByTestId('clients-bulk-tag-dialog').waitFor({ state: 'visible', timeout: WAIT });
  const input = page.getByTestId('clients-bulk-tag-name');
  for (const tag of tags) {
    await input.fill(tag);
    await input.press('Enter');
  }
  const done = answered(page, action === 'tag' ? 'clients.tags.add' : 'clients.tags.remove');
  await page.getByTestId('clients-bulk-tag-dialog-submit').click();
  const response = await done;
  await page.getByTestId('clients-bulk-tag-dialog').waitFor({ state: 'hidden', timeout: WAIT });
  return response;
}

async function holdNextRead(page: Page, tool: string): Promise<{ asked: Promise<void>; release: () => Promise<void> }> {
  const path = `/api/${tool.split('.').join('/')}`;
  let release: () => void = () => undefined;
  const released = new Promise<void>((resolve) => (release = resolve));
  let fetched: () => void = () => undefined;
  const asked = new Promise<void>((resolve) => (fetched = resolve));
  let taken = false;
  const matcher = (url: URL) => url.pathname === path;
  const handler = async (route: Route) => {
    if (taken || route.request().method() !== 'GET') return route.fallback();
    taken = true;
    const response = await route.fetch();
    fetched();
    await released;
    await route.fulfill({ response });
  };
  await page.route(matcher, handler);
  return {
    asked,
    release: async () => {
      release();
      await sleep(50);
      await page.unroute(matcher, handler);
    },
  };
}

let selling: Promise<string> | null = null;
function harborSells(): Promise<string> {
  selling ??= (async () => {
    const { account } = ok<{ account: { id: string } }>(await owner().call('payments.accounts.connect', { provider: 'fake' }), "connecting Harbor's Payment account");
    const payload = JSON.stringify({ id: `evt_${newId()}`, type: 'account.updated', data: { requirements: [], ready: true, lossesCarriedBy: 'provider' } });
    const signature = createHmac('sha256', FAKE_SECRET).update(payload).digest('hex');
    const out = await h.anonymous(HARBOR_DIGITAL).driver('rest').call('payments.events.receive', { provider: 'fake', paymentAccountId: account.id, payload, signature });
    expect(out.ok, `the provider's account.updated: ${why(out)}`).toBe(true);
    ok(await owner().call('brands.payment-account.set', { brandId: h.world.brand(HARBOR_DIGITAL).id, paymentAccountId: account.id }), 'Harbor Digital sells through it');
    return account.id;
  })();
  return selling;
}

interface Item {
  id: string;
  title: string;
  detail: string | null;
  about: { kind: string; id: string } | null;
}

async function settle(): Promise<void> {
  await h.engine?.settle();
  await h.dispatch?.settle();
}

async function signupItem(signupId: string, who = OWNER, input: Record<string, unknown> = {}): Promise<Item | null> {
  const end = Date.now() + WAIT;
  for (;;) {
    const out = await rest(who).call('needs-attention.list', input);
    const item = out.ok ? ((out.data as { items: Item[] }).items.find((i) => i.about?.kind === 'plan-signup' && i.about.id === signupId) ?? null) : null;
    if (item || Date.now() > end) return item;
    await settle();
    await sleep(300);
  }
}

async function stuckSignup(business: string, email: string): Promise<{ signupId: string; planId: string }> {
  const paymentAccountId = await harborSells();
  const accountId = h.world.account('Harbor').id;
  const plan = ok<{ id: string }>(
    await owner().call('client-plans.create', { brandId: h.world.brand(HARBOR_DIGITAL).id, name: `${business} care plan`, price: { amountMicros: 49_000_000, currency: 'USD' }, interval: 'month' }),
    'a Client plan',
  );
  const role = ok<{ id: string }>(await owner().call('roles.create', { name: `Front desk for ${business}`, rights: { contacts: ['view'] } }), 'a Role without Client plans');
  await h.pools.migrator.query('UPDATE client_plans SET set_up_built_in = NULL, set_up_role_id = $2 WHERE id = $1', [plan.id, role.id]);
  const signupId = randomUUID();
  const t = newId().slice(-8);
  await h.pools.migrator.query(
    `INSERT INTO plan_signups (account_id, id, client_plan_id, business_name, email, checkout_id, payment_account_id,
                               paid_at, paid_provider, paid_event_id, paid_payment_id, paid_amount_micros, paid_currency)
     VALUES ($1, $2, $3, $4, $5, $6, $7, now(), 'fake', $8, $9, 49000000, 'USD')`,
    [accountId, signupId, plan.id, business, email, randomUUID(), paymentAccountId, `evt_${t}`, `pay_${t}`],
  );
  return { signupId, planId: plan.id };
}

describe("the Sub-accounts list's Add tags and Remove tags", () => {
  it('odd tags in the dialog: blank is refused, spaces trimmed, case duplicates kept once, a comma typed splits, markup stays text, a 120-character tag kept whole; one clients.tags.add carries them all', async () => {
    const id = await newClient('Delmar Opticians');
    const browser = await h.browser();
    const page = await agencyPage();
    const sent = changesOf(page, browser.origin);
    const long = `Referred by the downtown business association during the autumn open house, follow up quarterly about renewals ok`;
    expect(long.length).toBeGreaterThanOrEqual(100);
    try {
      await openList(page);
      await page.getByTestId('client-menu-Delmar Opticians').click();
      await page.getByTestId('client-tag-Delmar Opticians').click();
      const input = page.getByTestId('clients-bulk-tag-name');
      const submit = page.getByTestId('clients-bulk-tag-dialog-submit');
      expect(await submit.isDisabled(), 'nothing typed').toBe(true);
      await input.fill('    ');
      expect(await submit.isDisabled(), 'only spaces typed').toBe(true);
      await input.press('Enter');
      expect(await page.getByTestId('clients-tags-chosen').count(), 'Enter on spaces chooses nothing').toBe(0);
      await input.fill('  Spring Promo  ');
      await input.press('Enter');
      await input.fill('spring promo');
      await input.press('Enter');
      await input.fill('<b>VIP</b> <img src=x onerror="window.__tagged=1">');
      await input.press('Enter');
      await input.fill('');
      await input.pressSequentially('north,south');
      await input.press('Enter');
      await input.fill(long);
      expect(await page.getByTestId('clients-tags-chosen').locator('img, b').count(), 'markup made into elements in the chips').toBe(0);
      const done = answered(page, 'clients.tags.add');
      await submit.click();
      expect((await done).status()).toBe(200);
      const bodies = sent.filter((s) => s.tool === 'clients.tags.add').map((s) => s.body);
      expect(bodies, 'one call with every tag, the one still typed included').toEqual([{ ids: [id], tags: ['Spring Promo', '<b>VIP</b> <img src=x onerror="window.__tagged=1">', 'north', 'south', long] }]);
      expect((await client(id)).tags).toEqual(['Spring Promo', '<b>VIP</b> <img src=x onerror="window.__tagged=1">', 'north', 'south', long]);
      const shown = row(page, 'Delmar Opticians');
      await until(
        () => rowTags(page, 'Delmar Opticians'),
        (tags) => tags.length === 5,
      );
      expect(await rowTags(page, 'Delmar Opticians'), 'the row shows them, without a reload').toEqual(['Spring Promo', '<b>VIP</b> <img src=x onerror="window.__tagged=1">', 'north', 'south', long]);
      expect(await shown.locator('img, b').count(), 'markup made into elements in the row').toBe(0);
      expect(await page.evaluate(() => (globalThis as unknown as { __tagged?: number }).__tagged), 'the onerror ran').toBeUndefined();
    } finally {
      await untag(id);
    }
  }, LONG);

  it('the tools: no tag, an empty or blank tag refused; case duplicates kept once in a call and against what is there, and the same ask again changes nothing', async () => {
    const id = await newClient('Easton Hardware');
    try {
      for (const tags of [[], [''], ['   ']]) expect(code(await owner().call('clients.tags.add', { ids: [id], tags })), JSON.stringify(tags)).toBe('invalid_input');
      expect(code(await owner().call('clients.tags.add', { ids: [], tags: ['vip'] })), 'no Sub-account').toBe('invalid_input');
      ok(await owner().call('clients.tags.add', { ids: [id, id], tags: ['VIP', 'vip', ' Vip '] }), 'tagging with duplicates');
      expect((await client(id)).tags, 'once, as first written').toEqual(['VIP']);
      const again = await owner().call('clients.tags.add', { ids: [id], tags: ['vip'] });
      expect(code(again)).toBe('ok');
      expect(again.ok ? ((again.operation as { entryId?: string } | null)?.entryId ?? null) : 'refused', 'nothing changed, so nothing to undo').toBeNull();
      ok(await owner().call('clients.tags.remove', { ids: [id], tags: ['vIp'] }), 'removing it by another case');
      expect((await client(id)).tags).toEqual([]);
    } finally {
      await untag(id);
    }
  });

  it('a tag chip with "&", "#", "%" or one that reads as a number filters the list to the Sub-accounts carrying it, and after a reload too', async () => {
    const id = await newClient('Fairview Bakery');
    const other = await newClient('Glenrock Florist');
    try {
      ok(await owner().call('clients.tags.add', { ids: [id], tags: ['R&D #1 50%', '2024'] }), 'tagging Fairview');
      ok(await owner().call('clients.tags.add', { ids: [other], tags: ['R&D'] }), 'tagging Glenrock with a tag that starts the same');
      const page = await agencyPage();
      for (const tag of ['R&D #1 50%', '2024']) {
        await openList(page);
        await row(page, 'Fairview Bakery').getByRole('button', { name: `Show the Sub-accounts tagged ${tag}` }).click();
        await until(
          async () => (await rowNames(page)).join('|'),
          (names) => names === 'Fairview Bakery',
        );
        expect(await rowNames(page), `filtered by ${tag}`).toEqual(['Fairview Bakery']);
        await page.reload();
        await page.locator('tr[data-client]').first().waitFor({ state: 'visible', timeout: WAIT });
        await page.waitForTimeout(500);
        expect(await rowNames(page), `filtered by ${tag} after a reload`).toEqual(['Fairview Bakery']);
      }
    } finally {
      await untag(id);
      await untag(other);
    }
  }, LONG);

  it("the rows chosen: one clients.tags.add for three, then its Undo takes off only what that call added (Acme's own earlier tag stays), shown without a reload", async () => {
    const hollis = await newClient('Hollis Dental');
    const ivy = await newClient('Ivy Lane Yoga');
    const acme = sub('Acme');
    const browser = await h.browser();
    const page = await agencyPage();
    const sent = changesOf(page, browser.origin);
    try {
      ok(await owner().call('clients.tags.add', { ids: [acme], tags: ['vip'] }), 'Acme had vip before');
      await openList(page);
      for (const name of ['Hollis Dental', 'Ivy Lane Yoga', 'Acme']) await page.getByTestId(`select-${name}`).click();
      await page.getByTestId('clients-bulk-tag').click();
      const input = page.getByTestId('clients-bulk-tag-name');
      await input.fill('vip');
      await input.press('Enter');
      await input.fill('spring promo');
      await input.press('Enter');
      const done = answered(page, 'clients.tags.add');
      await page.getByTestId('clients-bulk-tag-dialog-submit').click();
      expect((await done).status()).toBe(200);
      const bodies = sent.filter((s) => s.tool === 'clients.tags.add').map((s) => s.body);
      expect(bodies.length, 'one call').toBe(1);
      expect([...((bodies[0]?.['ids'] as string[]) ?? [])].sort(), 'for the three').toEqual([hollis, ivy, acme].sort());
      expect((await client(acme)).tags).toEqual(['vip', 'spring promo']);
      expect((await client(hollis)).tags).toEqual(['vip', 'spring promo']);
      await page.getByRole('button', { name: 'Undo' }).click({ timeout: WAIT });
      const back = await until(
        async () => [(await client(hollis)).tags, (await client(ivy)).tags, (await client(acme)).tags],
        ([a, b, c]) => a?.length === 0 && b?.length === 0 && c?.length === 1,
      );
      expect(back, "Undo takes off both tags from the two new ones and only 'spring promo' from Acme").toEqual([[], [], ['vip']]);
      const shown = await until(
        async () => [await rowTags(page, 'Hollis Dental'), await rowTags(page, 'Ivy Lane Yoga'), await rowTags(page, 'Acme')],
        ([a, b, c]) => a?.length === 0 && b?.length === 0 && c?.length === 1,
      );
      expect(shown, 'the rows after Undo, without a reload').toEqual([[], [], ['vip']]);
    } finally {
      for (const id of [hollis, ivy, acme]) await untag(id);
    }
  }, LONG);

  it('a row in the trash offers no tag change: neither its menu nor the rows chosen in the trash view, though the same Role is offered them on a live row', async () => {
    await newClient('Juniper Ridge Cafe');
    const trashed = await newClient('Kingsley Books');
    ok(await owner().call('clients.delete', { id: trashed, confirmName: 'Kingsley Books' }), 'trashing Kingsley Books');
    try {
      const page = await agencyPage();
      const may = mayAnswered(page, 'clients.tags.add');
      await openList(page);
      await may;
      await page.getByTestId('select-Juniper Ridge Cafe').click();
      await page.getByTestId('clients-bulk-tag').waitFor({ state: 'visible', timeout: WAIT });
      await page.getByTestId('select-Juniper Ridge Cafe').click();
      await openList(page, '?show=trash');
      await row(page, 'Kingsley Books').waitFor({ state: 'visible', timeout: WAIT });
      await page.getByTestId('select-Kingsley Books').click();
      await page.waitForTimeout(500);
      expect(await page.getByTestId('clients-bulk-tag').count(), 'Add tags on a row in the trash').toBe(0);
      expect(await page.getByTestId('clients-bulk-untag').count(), 'Remove tags on a row in the trash').toBe(0);
      await page.getByTestId('select-Kingsley Books').click();
      await page.getByTestId('client-menu-Kingsley Books').click();
      await page.getByTestId('client-manage-Kingsley Books').waitFor({ state: 'visible', timeout: WAIT });
      expect(await page.getByTestId('client-tag-Kingsley Books').count(), "its menu's Add tags").toBe(0);
      expect(code(await owner().call('clients.tags.add', { ids: [trashed], tags: ['returns'] })), 'the tool').toBe('not_found');
    } finally {
      await owner().call('clients.restore', { id: trashed });
    }
  }, LONG);

  it('a Sub-account trashed while the dialog is open: the add is refused in the dialog in words and tags none of the rows chosen, nor does the tool given a live and a trashed id', async () => {
    const live = await newClient('Larkspur Plumbing');
    const going = await newClient('Meadowbrook Kennels');
    try {
      const page = await agencyPage();
      await openList(page);
      await page.getByTestId('select-Larkspur Plumbing').click();
      await page.getByTestId('select-Meadowbrook Kennels').click();
      await page.getByTestId('clients-bulk-tag').click();
      await page.getByTestId('clients-bulk-tag-name').fill('priority');
      ok(await owner().call('clients.delete', { id: going, confirmName: 'Meadowbrook Kennels' }), 'trashing Meadowbrook meanwhile');
      const errorsBefore = h.unexpectedErrors.length;
      const done = answered(page, 'clients.tags.add');
      await page.getByTestId('clients-bulk-tag-dialog-submit').click();
      expect((await done).status(), 'refused').not.toBe(200);
      const dialog = page.getByTestId('clients-bulk-tag-dialog');
      await dialog.getByText(/not found/i).first().waitFor({ state: 'visible', timeout: WAIT });
      expect(await dialog.isVisible(), 'the dialog stays open with the refusal').toBe(true);
      expect((await client(live)).tags, 'nothing half done').toEqual([]);
      const mixed = await owner().call('clients.tags.add', { ids: [live, going], tags: ['priority'] });
      expect(code(mixed), why(mixed)).toBe('not_found');
      expect((await client(live)).tags, 'the tool tags none either').toEqual([]);
      expect(h.unexpectedErrors.slice(errorsBefore).map((e) => e.tool), 'no refusal hidden behind internal').toEqual([]);
    } finally {
      await owner().call('clients.restore', { id: going });
      await untag(live);
    }
  }, LONG);

  it('a paused Sub-account is still tagged from its row (Paused view) and locked from its page, and both read back', async () => {
    const id = await newClient('Northgate Veterinary');
    ok(await owner().call('clients.pause', { id }), 'pausing it');
    try {
      const page = await agencyPage();
      await openList(page, '?show=paused');
      await row(page, 'Northgate Veterinary').waitFor({ state: 'visible', timeout: WAIT });
      expect((await tagRow(page, 'Northgate Veterinary', ['seasonal'])).status()).toBe(200);
      expect((await client(id)).tags).toEqual(['seasonal']);
      await page.goto(`/agency/clients/${id}`);
      const lock = page.getByTestId('client-lock-name');
      await lock.and(page.getByRole('switch')).waitFor({ state: 'visible', timeout: WAIT });
      const locked = answered(page, 'clients.settings.lock');
      await lock.click();
      expect((await locked).status()).toBe(200);
      expect((await client(id)).locked).toEqual(['name']);
      expect((await client(id)).pausedAt, 'still paused').not.toBeNull();
      await until(
        () => lock.getAttribute('aria-checked'),
        (v) => v === 'true',
      );
      expect(await lock.getAttribute('aria-checked'), 'the switch shows it locked').toBe('true');
    } finally {
      await untag(id);
      await unlockAll(id);
      await owner().call('clients.resume', { id });
    }
  }, LONG);
});

describe('who is offered what, and the tools still refuse', () => {
  it('Sam on a Role with Clients view only: no Add tags in the row menu nor on the rows chosen, and clients.tags.add and .remove refuse him', async () => {
    await asRole(h, 'Sam', { rights: { clients: ['view'] } }, async () => {
      const page = await agencyPage('Sam');
      const may = mayAnswered(page, 'clients.tags.add');
      await openList(page);
      await may;
      await row(page, 'Acme').waitFor({ state: 'visible', timeout: WAIT });
      await page.getByTestId('client-menu-Acme').click();
      await page.getByTestId('client-manage-Acme').waitFor({ state: 'visible', timeout: WAIT });
      expect(await page.getByTestId('client-tag-Acme').count(), "the row menu's Add tags").toBe(0);
      await page.keyboard.press('Escape');
      await page.getByTestId('select-Acme').click();
      await page.waitForTimeout(500);
      expect(await page.getByTestId('clients-bulk-tag').count(), 'Add tags on the rows chosen').toBe(0);
      expect(code(await rest('Sam').call('clients.tags.add', { ids: [sub('Acme')], tags: ['vip'] }))).toBe('forbidden');
      expect(code(await rest('Sam').call('clients.tags.remove', { ids: [sub('Acme')], tags: ['vip'] }))).toBe('forbidden');
    });
    expect((await client(sub('Acme'))).tags).toEqual([]);
  }, LONG);

  it('Sam on a Role with Clients edit, reaching Acme alone: he tags Acme from its row, sees only Acme, and the tool refuses Birch and a call naming Acme and Birch as a whole', async () => {
    try {
      await asRole(h, 'Sam', { rights: { clients: ['view', 'edit'] } }, async () => {
        const page = await agencyPage('Sam');
        await openList(page);
        await row(page, 'Acme').waitFor({ state: 'visible', timeout: WAIT });
        expect(await rowNames(page), 'only the Sub-account he reaches').toEqual(['Acme']);
        expect((await tagRow(page, 'Acme', ['referral'])).status()).toBe(200);
        expect((await client(sub('Acme'))).tags).toEqual(['referral']);
        expect(code(await rest('Sam').call('clients.tags.add', { ids: [sub('Birch')], tags: ['referral'] })), 'Birch alone').toBe('not_found');
        expect(code(await rest('Sam').call('clients.tags.add', { ids: [sub('Acme'), sub('Birch')], tags: ['partner'] })), 'Acme and Birch').toBe('not_found');
        expect(code(await rest('Sam').call('clients.tags.remove', { ids: [sub('Birch')], tags: ['referral'] })), 'removing from Birch').toBe('not_found');
      });
      expect((await client(sub('Acme'))).tags, 'Acme not tagged by the refused call').toEqual(['referral']);
      expect((await client(sub('Birch'))).tags).toEqual([]);
    } finally {
      await untag(sub('Acme'));
    }
  }, LONG);

  it('Sam on a Role with Clients edit but not manage settings: no lock shows, locked or not, and clients.settings.lock refuses him', async () => {
    const acme = sub('Acme');
    ok(await owner().call('clients.settings.lock', { id: acme, settings: ['name'], locked: true }), 'Harbor locks the name');
    try {
      const control = await agencyPage();
      await control.goto(`/agency/clients/${acme}`);
      await control.getByTestId('client-lock-timeZone').and(control.getByRole('switch')).waitFor({ state: 'visible', timeout: WAIT });
      await asRole(h, 'Sam', { rights: { clients: STAFF_ACTIONS } }, async () => {
        const page = await agencyPage('Sam');
        const may = mayAnswered(page, 'clients.settings.lock');
        await page.goto(`/agency/clients/${acme}`);
        await may;
        await page.getByTestId('client-general').waitFor({ state: 'visible', timeout: WAIT });
        await page.waitForTimeout(500);
        expect(await page.getByRole('switch', { name: /^Lock / }).count(), 'no lock switch').toBe(0);
        expect(await page.getByTestId('client-lock-name').count(), 'a locked setting shows nothing').toBe(0);
        expect(await page.getByTestId('client-lock-timeZone').count(), 'an unlocked setting shows nothing').toBe(0);
        expect(code(await rest('Sam').call('clients.settings.lock', { id: acme, settings: ['name'], locked: false }))).toBe('forbidden');
      });
      expect((await client(acme)).locked).toEqual(['name']);
    } finally {
      await unlockAll(acme);
    }
  }, LONG);
});

describe('the client page\'s "Locked" switches', () => {
  it("Harbor locks Acme's name, Brand, time zone, logo and address from the switches; Acme's Admin finds each locked in Business profile and refused by clients.update, while Harbor's Owner still changes them", async () => {
    const acme = sub('Acme');
    const browser = await h.browser();
    const page = await agencyPage();
    const sent = changesOf(page, browser.origin);
    const before = await client(acme);
    try {
      await page.goto(`/agency/clients/${acme}`);
      for (const setting of ['name', 'brand', 'timeZone', 'logo', 'address']) {
        const lock = page.getByTestId(`client-lock-${setting}`).and(page.getByRole('switch'));
        await lock.waitFor({ state: 'visible', timeout: WAIT });
        const done = answered(page, 'clients.settings.lock');
        await lock.click();
        expect((await done).status(), setting).toBe(200);
        await until(
          () => lock.getAttribute('aria-checked'),
          (v) => v === 'true',
        );
      }
      expect(sent.filter((s) => s.tool === 'clients.settings.lock').map((s) => s.body), 'one call per switch').toEqual(
        ['name', 'brand', 'timeZone', 'logo', 'address'].map((setting) => ({ id: acme, settings: [setting], locked: true })),
      );
      expect([...(await client(acme)).locked].sort()).toEqual(['address', 'brand', 'logo', 'name', 'timeZone']);

      const admin = await browser.page({ as: 'Acme Admin', subAccount: 'Acme' });
      await admin.setViewportSize({ width: 1440, height: 900 });
      await admin.goto(browser.path('Acme', 'settings/business-profile'));
      await admin.getByTestId('profile-details').waitFor({ state: 'visible', timeout: WAIT });
      await admin.locator('#profile-line1').waitFor({ state: 'attached', timeout: WAIT });
      expect(await admin.locator('#profile-name').isDisabled(), 'the name').toBe(true);
      expect(await admin.locator('#profile-zone').isDisabled(), 'the time zone').toBe(true);
      expect(await admin.locator('#profile-line1').isDisabled(), 'the address').toBe(true);
      expect(await admin.getByTestId('profile-logo-choose').isDisabled(), 'the logo').toBe(true);
      expect(await admin.getByText('Set for the whole Account').count(), 'a locked field carries no note: it is disabled').toBe(0);

      const d = rest('Acme Admin', 'Acme');
      const errorsBefore = h.unexpectedErrors.length;
      for (const [what, input] of [
        ['name', { name: 'Acme Family Dental' }],
        ['time zone', { timeZone: 'Asia/Tokyo' }],
        ['address', { address: { lines: ['12 Harbour Street'], city: 'Portland', region: 'OR', postalCode: '97201', country: 'US' } }],
        ['logo', { logoFileId: null }],
        ['Brand', { brandId: h.world.brand(HARBOR_DIGITAL).id }],
      ] as const) {
        const out = await d.call('clients.update', { id: acme, ...input });
        expect(code(out), `Acme's Admin changing the ${what}: ${why(out)}`).toBe('forbidden');
      }
      expect(h.unexpectedErrors.slice(errorsBefore).map((e) => e.tool), 'no refusal hidden behind internal').toEqual([]);
      const after = await client(acme);
      expect([after.name, after.timeZone], 'unchanged').toEqual([before.name, before.timeZone]);
      ok(await owner().call('clients.update', { id: acme, timeZone: 'America/Denver' }), "Harbor's Owner changes the locked time zone");
      expect((await client(acme)).timeZone).toBe('America/Denver');
    } finally {
      await unlockAll(acme);
      await owner().call('clients.update', { id: acme, timeZone: before.timeZone });
    }
  }, LONG);

  it("Undo in the lock's toast unlocks it, the switch and Acme's Business profile follow without a reload, and Acme's Admin can rename it again", async () => {
    const acme = sub('Acme');
    const before = await client(acme);
    const browser = await h.browser();
    try {
      const page = await agencyPage();
      await page.goto(`/agency/clients/${acme}`);
      const lock = page.getByTestId('client-lock-name').and(page.getByRole('switch'));
      await lock.waitFor({ state: 'visible', timeout: WAIT });
      const done = answered(page, 'clients.settings.lock');
      await lock.click();
      expect((await done).status()).toBe(200);
      expect((await client(acme)).locked).toEqual(['name']);
      await page.getByRole('button', { name: 'Undo' }).click({ timeout: WAIT });
      expect((await until(() => client(acme), (c) => c.locked.length === 0)).locked, 'Undo unlocks').toEqual([]);
      expect(await until(() => lock.getAttribute('aria-checked'), (v) => v === 'false'), 'the switch, without a reload').toBe('false');
      const admin = await browser.page({ as: 'Acme Admin', subAccount: 'Acme' });
      await admin.setViewportSize({ width: 1440, height: 900 });
      await admin.goto(browser.path('Acme', 'settings/business-profile'));
      await admin.locator('#profile-name').waitFor({ state: 'visible', timeout: WAIT });
      expect(await admin.locator('#profile-name').isDisabled(), "the Admin's name field").toBe(false);
      ok(await rest('Acme Admin', 'Acme').call('clients.update', { id: acme, name: 'Acme Family Dental' }), "the Admin's rename");
    } finally {
      await unlockAll(acme);
      await owner().call('clients.update', { id: acme, name: before.name });
    }
  }, LONG);

  it('undoing an earlier change of a Sub-account, edited since, is refused in words by its field and takes back neither the lock nor the tag set after it', async () => {
    const id = await newClient('Oakhurst Pharmacy');
    try {
      const phone = await owner().call('clients.update', { id, phone: '+14155550142' });
      ok(await owner().call('clients.settings.lock', { id, settings: ['timeZone'], locked: true }), 'locking the time zone');
      ok(await owner().call('clients.tags.add', { ids: [id], tags: ['late payer'] }), 'tagging');
      const undone = await owner().call('activity-log.undo', { entryId: entryOf(phone, 'the phone change') });
      if (!undone.ok) expect([undone.error.code, (undone.error as { fields?: { path: string }[] }).fields?.map((f) => f.path)], why(undone)).toEqual(['invalid_input', ['entryId']]);
      const after = await client(id);
      expect([after.locked, after.tags]).toEqual([['timeZone'], ['late payer']]);
    } finally {
      await unlockAll(id);
      await untag(id);
    }
  });

  it("Acme's Admin undoing their own rename after Harbor locked the name does not change the locked name", async () => {
    const acme = sub('Acme');
    const before = await client(acme);
    try {
      const renamed = await rest('Acme Admin', 'Acme').call('clients.update', { id: acme, name: 'Acme Smile Studio' });
      const entry = entryOf(renamed, "the Admin's rename");
      ok(await owner().call('clients.settings.lock', { id: acme, settings: ['name'], locked: true }), 'Harbor locks the name');
      await rest('Acme Admin', 'Acme').call('activity-log.undo', { entryId: entry });
      expect((await client(acme)).name, 'the name Harbor locked').toBe('Acme Smile Studio');
    } finally {
      await unlockAll(acme);
      await owner().call('clients.update', { id: acme, name: before.name });
    }
  });

  it("with the address locked, Acme's own Admin still changes Acme's country alone (clients.update {country}), which both Business profile and the client page show inside the locked address card", async () => {
    const acme = sub('Acme');
    const before = await client(acme);
    try {
      ok(await owner().call('clients.settings.lock', { id: acme, settings: ['address'], locked: true }), 'Harbor locks the address');
      const out = await rest('Acme Admin', 'Acme').call('clients.update', { id: acme, country: before.country === 'CA' ? 'GB' : 'CA' });
      expect(code(out), `Acme's Admin changing the country: ${why(out)}`).toBe('forbidden');
    } finally {
      await unlockAll(acme);
      if (before.country) await owner().call('clients.update', { id: acme, country: before.country });
    }
  });

  it("with the address locked, Harbor's Owner still changes Acme's country, and Acme's Admin then reads the new one", async () => {
    const acme = sub('Acme');
    const before = await client(acme);
    const next = before.country === 'CA' ? 'GB' : 'CA';
    try {
      ok(await owner().call('clients.settings.lock', { id: acme, settings: ['address'], locked: true }), 'Harbor locks the address');
      ok(await owner().call('clients.update', { id: acme, country: next }), "Harbor's Owner changes the country");
      expect((await client(acme)).country).toBe(next);
      const read = ok<Client>(await rest('Acme Admin', 'Acme').call('clients.get', { id: acme }), "Acme's Admin reading Acme");
      expect([read.country, read.locked]).toEqual([next, ['address']]);
    } finally {
      await unlockAll(acme);
      if (before.country) await owner().call('clients.update', { id: acme, country: before.country });
    }
  });

  it("with the address unlocked (locked and then unlocked), Acme's own Admin changes Acme's country alone", async () => {
    const acme = sub('Acme');
    const before = await client(acme);
    const next = before.country === 'CA' ? 'GB' : 'CA';
    try {
      ok(await owner().call('clients.settings.lock', { id: acme, settings: ['address'], locked: true }), 'Harbor locks the address');
      ok(await owner().call('clients.settings.lock', { id: acme, settings: ['address'], locked: false }), 'Harbor unlocks it');
      const out = await rest('Acme Admin', 'Acme').call('clients.update', { id: acme, country: next });
      expect(code(out), `Acme's Admin changing the country: ${why(out)}`).toBe('ok');
      expect((await client(acme)).country).toBe(next);
    } finally {
      await unlockAll(acme);
      if (before.country) await owner().call('clients.update', { id: acme, country: before.country });
    }
  });

  it("with the address locked, Acme's Admin sending an address in another country, with that country and a phone, is refused whole: address, country and phone all as they were", async () => {
    const acme = sub('Acme');
    const before = await client(acme);
    const kept = ok<{ address: unknown; phone: string | null }>(await owner().call('clients.get', { id: acme }), 'reading Acme');
    const next = before.country === 'CA' ? 'GB' : 'CA';
    try {
      ok(await owner().call('clients.settings.lock', { id: acme, settings: ['address'], locked: true }), 'Harbor locks the address');
      const out = await rest('Acme Admin', 'Acme').call('clients.update', {
        id: acme,
        phone: kept.phone === '+14155550177' ? '+14155550178' : '+14155550177',
        country: next,
        address: { lines: ['2 Canal Wharf'], city: next === 'GB' ? 'Leeds' : 'Toronto', country: next },
      });
      expect(code(out), `Acme's Admin moving the address abroad: ${why(out)}`).toBe('forbidden');
      expect(out.ok ? null : out.error.message, 'the refusal names the locked settings').toMatch(/address/);
      const after = ok<{ address: unknown; phone: string | null; country: string | null }>(await owner().call('clients.get', { id: acme }), 'reading Acme again');
      expect({ address: after.address, phone: after.phone, country: after.country }).toEqual({ address: kept.address, phone: kept.phone, country: before.country });
    } finally {
      await unlockAll(acme);
    }
  });
});

describe("the Client plans page's paid sign-ups not set up", () => {
  let stuck: { signupId: string; planId: string } | null = null;
  const BUSINESS = 'Pemberton Florists';
  const getStuck = async () => (stuck ??= await stuckSignup(BUSINESS, 'orders@pemberton-florists.example.com'));

  it('a real stuck sign-up: the retry raises it in Needs attention, the card lists it, Retry set-up says it did not start while the set-up Role still cannot, then that it started once the plan sets up as Admin', async () => {
    const { signupId, planId } = await getStuck();
    const raised = ok<{ queued: boolean }>(await owner().call('client-plans.signups.retry', { signupId }), 'the Owner retrying');
    expect(raised.queued, 'the set-up Role still may not view Client plans').toBe(false);
    const item = await signupItem(signupId);
    const whole = item ?? (await signupItem(signupId, OWNER, { wholeAccount: true }));
    expect(whole, 'the Needs attention item about the sign-up').not.toBeNull();
    expect(item, 'read at Account scope as the plans page reads it').not.toBeNull();

    const page = await agencyPage();
    await page.goto('/agency/plans');
    const card = page.getByTestId('plans-signups-stuck');
    await card.waitFor({ state: 'visible', timeout: WAIT });
    const entry = card.getByTestId('plans-signup-stuck').filter({ hasText: BUSINESS });
    await entry.waitFor({ state: 'visible', timeout: WAIT });
    const first = answered(page, 'client-plans.signups.retry');
    await entry.getByTestId('plans-signup-retry').click();
    expect((await first).status()).toBe(200);
    await entry.getByTestId('plans-signup-retry-result').waitFor({ state: 'visible', timeout: WAIT });
    expect(await entry.getByTestId('plans-signup-retry-result').innerText()).toContain('Set-up did not start');

    await h.pools.migrator.query("UPDATE client_plans SET set_up_built_in = 'admin', set_up_role_id = NULL WHERE id = $1", [planId]);
    const second = answered(page, 'client-plans.signups.retry');
    await entry.getByTestId('plans-signup-retry').click();
    expect((await second).status()).toBe(200);
    await until(
      () => entry.getByTestId('plans-signup-retry-result').innerText(),
      (text) => text.includes('Set-up started'),
    );
    expect(await entry.getByTestId('plans-signup-retry-result').innerText(), 'the second answer').toContain('Set-up started');
    const { rows } = await h.pools.migrator.query<{ n: string }>("SELECT count(*)::text AS n FROM outbox_events WHERE event_type = 'client-plans.signup.retried' AND data->>'signupId' = $1", [signupId]);
    expect(Number(rows[0]?.n), 'the set-up was asked again').toBeGreaterThanOrEqual(1);
  }, LONG);

  it('Retry refuses: an unknown sign-up (not_found), one not paid (invalid_input, by its field), another Account (not_found), a Role without Client plans edit (forbidden); a sign-up already set up answers queued false', async () => {
    const { signupId, planId } = await getStuck();
    expect(code(await owner().call('client-plans.signups.retry', { signupId: randomUUID() })), 'unknown').toBe('not_found');
    const unpaid = randomUUID();
    await h.pools.migrator.query(
      `INSERT INTO plan_signups (account_id, id, client_plan_id, business_name, email, checkout_id, payment_account_id) VALUES ($1, $2, $3, 'Quill & Ink Stationers', 'hello@quill-ink.example.com', $4, $5)`,
      [h.world.account('Harbor').id, unpaid, planId, randomUUID(), await harborSells()],
    );
    const notPaid = await owner().call('client-plans.signups.retry', { signupId: unpaid });
    expect(code(notPaid), why(notPaid)).toBe('invalid_input');
    expect(code(await rest(KESTREL).call('client-plans.signups.retry', { signupId })), 'Kestrel').toBe('not_found');
    await asRole(h, 'Sam', { rights: { clients: ['view'], 'client-plans': ['view'] } }, async () => {
      expect(code(await rest('Sam').call('client-plans.signups.retry', { signupId })), 'Sam with Client plans view').toBe('forbidden');
    });
    const done = randomUUID();
    await h.pools.migrator.query(
      `INSERT INTO plan_signups (account_id, id, client_plan_id, business_name, email, checkout_id, payment_account_id,
                                 paid_at, paid_provider, paid_event_id, paid_payment_id, paid_amount_micros, paid_currency, set_up_at)
       VALUES ($1, $2, $3, 'Rowan Tree Nursery', 'office@rowan-tree.example.com', $4, $5, now(), 'fake', $6, $7, 49000000, 'USD', now())`,
      [h.world.account('Harbor').id, done, planId, randomUUID(), await harborSells(), `evt_${newId()}`, `pay_${newId()}`],
    );
    expect(ok<{ queued: boolean }>(await owner().call('client-plans.signups.retry', { signupId: done }), 'one set up').queued).toBe(false);
  });

  it('Sam on a Role with Client plans view only is offered no Retry set-up where the Owner, on the same page, is', async () => {
    const business = 'Wexford Garden Centre';
    const { signupId } = await stuckSignup(business, 'hello@wexford-garden.example.com');
    expect(ok<{ queued: boolean }>(await owner().call('client-plans.signups.retry', { signupId }), 'raising it').queued).toBe(false);
    expect(await signupItem(signupId), 'the item is up').not.toBeNull();
    const control = await agencyPage();
    await control.goto('/agency/plans');
    await control.getByTestId('plans-signup-stuck').filter({ hasText: business }).getByTestId('plans-signup-retry').waitFor({ state: 'visible', timeout: WAIT });
    await asRole(h, 'Sam', { rights: { clients: ['view'], 'client-plans': ['view'] } }, async () => {
      const page = await agencyPage('Sam');
      const may = mayAnswered(page, 'client-plans.signups.retry');
      const items = page.waitForResponse((r) => r.url().includes('/api/needs-attention/list'), { timeout: WAIT });
      await page.goto('/agency/plans');
      await Promise.all([may, items]);
      await page.getByTestId('agency-plans').waitFor({ state: 'visible', timeout: WAIT });
      await page.waitForTimeout(800);
      expect(await page.getByTestId('plans-signup-retry').count(), 'Retry set-up for Sam').toBe(0);
    });
  }, LONG);
});

describe('the shared read cache: a read made stale on its way never lands over the fresher one', () => {
  it("Sub-accounts list: the read after tagging one row is held back while a second row is tagged; handed over late, it does not take the second row's tag away", async () => {
    const first = await newClient('Quarry Hill Optometry');
    const second = await newClient('Redwood Auto Glass');
    try {
      const page = await agencyPage();
      await openList(page);
      const hold = await holdNextRead(page, 'clients.list');
      expect((await tagRow(page, 'Quarry Hill Optometry', ['spring promo'])).status()).toBe(200);
      await hold.asked;
      const fresh = page.waitForResponse((r) => r.url().includes('/api/clients/list'), { timeout: WAIT });
      expect((await tagRow(page, 'Redwood Auto Glass', ['spring promo'])).status()).toBe(200);
      await fresh;
      await until(
        () => rowTags(page, 'Redwood Auto Glass'),
        (tags) => tags.length === 1,
      );
      expect(await rowTags(page, 'Redwood Auto Glass'), 'the fresh read').toEqual(['spring promo']);
      await hold.release();
      await page.waitForTimeout(1_500);
      expect([await rowTags(page, 'Quarry Hill Optometry'), await rowTags(page, 'Redwood Auto Glass')], 'after the stale read was handed over').toEqual([['spring promo'], ['spring promo']]);
    } finally {
      await untag(first);
      await untag(second);
    }
  }, LONG);

  it("Sub-accounts list: tag, then Undo while the read after the tag is still held; the held read handed over late does not bring the tag back", async () => {
    const id = await newClient('Silverlake Tailors');
    try {
      const page = await agencyPage();
      await openList(page);
      const hold = await holdNextRead(page, 'clients.list');
      expect((await tagRow(page, 'Silverlake Tailors', ['wholesale'])).status()).toBe(200);
      await hold.asked;
      const fresh = page.waitForResponse((r) => r.url().includes('/api/clients/list'), { timeout: WAIT });
      await page.getByRole('button', { name: 'Undo' }).click({ timeout: WAIT });
      await until(
        async () => (await client(id)).tags,
        (tags) => tags.length === 0,
      );
      await fresh;
      await hold.release();
      await page.waitForTimeout(1_500);
      expect(await rowTags(page, 'Silverlake Tailors'), 'the row after Undo').toEqual([]);
    } finally {
      await untag(id);
    }
  }, LONG);

  it("Settings › Announcements: the list's read after one is unpublished is held while a second is unpublished; handed over late, it does not show the second published again, and the banner goes", async () => {
    const make = async (body: string) =>
      ok<{ id: string }>(await owner().call('announcements.create', { body, audience: { accountStaff: true, subAccountUsers: false, subAccountIds: null, roles: null }, publish: true }), `announcing ${body}`).id;
    const one = await make('Support hours change on Friday: we close at 3pm.');
    const two = await make('New invoice templates are ready in Payments.');
    try {
      const page = await agencyPage();
      await page.goto('/agency/settings/announcements');
      const switchOf = (id: string) => page.getByTestId(`announcement-status-${id}`);
      await switchOf(two).waitFor({ state: 'visible', timeout: WAIT });
      await page.locator(`[data-announcement="${two}"]`).waitFor({ state: 'visible', timeout: WAIT });
      const hold = await holdNextRead(page, 'announcements.list');
      await switchOf(one).click();
      await hold.asked;
      const fresh = page.waitForResponse((r) => r.url().includes('/api/announcements/list'), { timeout: WAIT });
      await switchOf(two).click();
      await fresh;
      await until(
        () => switchOf(two).getAttribute('aria-checked'),
        (v) => v === 'false',
      );
      await hold.release();
      await page.waitForTimeout(1_500);
      expect([await switchOf(one).getAttribute('aria-checked'), await switchOf(two).getAttribute('aria-checked')], 'both unpublished in the list').toEqual(['false', 'false']);
      await until(
        () => page.locator(`[data-announcement="${two}"]`).count(),
        (n) => n === 0,
      );
      expect(await page.locator(`[data-announcement="${two}"]`).count(), 'its banner, without a reload').toBe(0);
    } finally {
      for (const id of [one, two]) await owner().call('announcements.unpublish', { id });
    }
  }, LONG);

  it("a new announcement saved in Settings shows in the list and as a banner at once, without a reload", async () => {
    const page = await agencyPage();
    await page.goto('/agency/settings/announcements');
    await page.getByTestId('announcement-new').click();
    const body = 'Office closed on Monday for the bank holiday.';
    await page.getByTestId('announcement-body').fill(body);
    await page.getByTestId('announcement-publish').click();
    const done = answered(page, 'announcements.create');
    await page.getByTestId('announcement-editor-submit').click();
    expect((await done).status()).toBe(200);
    await page.locator('[data-announcement-row]').filter({ hasText: body }).waitFor({ state: 'visible', timeout: WAIT });
    await page.locator('[data-announcement]').filter({ hasText: body }).waitFor({ state: 'visible', timeout: WAIT });
  }, LONG);

  it("client page: the read after locking the name is held while the time zone is locked; handed over late, it does not show the time zone unlocked", async () => {
    const id = await newClient('Thornbury Physio');
    try {
      const page = await agencyPage();
      await page.goto(`/agency/clients/${id}`);
      const name = page.getByTestId('client-lock-name').and(page.getByRole('switch'));
      const zone = page.getByTestId('client-lock-timeZone').and(page.getByRole('switch'));
      await zone.waitFor({ state: 'visible', timeout: WAIT });
      const hold = await holdNextRead(page, 'clients.get');
      const first = answered(page, 'clients.settings.lock');
      await name.click();
      expect((await first).status()).toBe(200);
      await hold.asked;
      const fresh = page.waitForResponse((r) => r.url().includes('/api/clients/get'), { timeout: WAIT });
      const second = answered(page, 'clients.settings.lock');
      await zone.click();
      expect((await second).status()).toBe(200);
      await fresh;
      await until(
        () => zone.getAttribute('aria-checked'),
        (v) => v === 'true',
      );
      await hold.release();
      await page.waitForTimeout(1_500);
      expect([await name.getAttribute('aria-checked'), await zone.getAttribute('aria-checked')], 'both locked').toEqual(['true', 'true']);
      expect([...(await client(id)).locked].sort()).toEqual(['name', 'timeZone']);
    } finally {
      await unlockAll(id);
    }
  }, LONG);
});

describe('byte sizes in words', () => {
  it('Settings › Media storage and the media library say "0 bytes", "1 byte" and "308 bytes", never "1 bytes" or "308 byte"', async () => {
    const upload = async (place: string, name: string, bytes: number) =>
      ok<{ id: string; size: number }>(await rest(OWNER, place).call('media.files.upload', { name, contentType: 'text/plain', contentBase64: b64('x'.repeat(bytes)) }), `uploading ${name}`);
    const usage = ok<{ subAccounts: { subAccountId: string; files: { bytes: number }; trash: { bytes: number } }[] }>(await owner().call('media.usage.summary', { limit: 100 }), 'the usage before');
    const held = (name: string) => usage.subAccounts.find((s) => s.subAccountId === sub(name));
    expect([held('Birch')?.files.bytes ?? 0, held('Cedar')?.files.bytes ?? 0], 'Birch and Cedar hold no files yet').toEqual([0, 0]);
    const big = await upload('Birch', 'opening-hours.txt', 308);
    const small = await upload('Cedar', 'note.txt', 1);
    expect([big.size, small.size]).toEqual([308, 1]);

    const browser = await h.browser();
    const page = await agencyPage();
    await page.goto('/agency/settings/media-storage');
    const rowOf = (name: string) => page.locator(`[data-testid="media-storage-row"][data-sub-account="${sub(name)}"]`);
    await rowOf('Birch').waitFor({ state: 'visible', timeout: WAIT });
    expect(await rowOf('Birch').getByTestId('media-storage-files').innerText()).toMatch(/^308 bytes · 1$/);
    expect(await rowOf('Birch').getByTestId('media-storage-trash').innerText(), 'an empty trash').toMatch(/^0 bytes · 0$/);
    expect(await rowOf('Cedar').getByTestId('media-storage-files').innerText()).toMatch(/^1 byte · 1$/);
    expect(await rowOf('Cedar').getByTestId('media-storage-total').innerText()).toBe('1 byte');
    const text = await page.getByTestId('settings-media-storage').innerText();
    expect(text).not.toMatch(/\b1 bytes\b|\b308 byte\b(?!s)|\b0 byte\b(?!s)/);

    for (const [place, words] of [
      ['Birch', '308 bytes'],
      ['Cedar', '1 byte'],
    ] as const) {
      const library = await browser.page({ as: OWNER, subAccount: place });
      await library.setViewportSize({ width: 1440, height: 900 });
      await library.goto(browser.path(place, 'media'));
      const shown = library.getByTestId('media-browser');
      await shown.getByText(words, { exact: false }).first().waitFor({ state: 'visible', timeout: WAIT });
      expect(await shown.innerText(), `${place}'s library`).not.toMatch(/\b1 bytes\b|\b308 byte\b(?!s)/);
      await library.getByTestId('media-view-list').click();
      await shown.getByText(words, { exact: true }).first().waitFor({ state: 'visible', timeout: WAIT });
    }
  }, LONG);
});
