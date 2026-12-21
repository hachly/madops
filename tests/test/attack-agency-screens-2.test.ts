// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { createHmac, randomUUID } from 'node:crypto';
import type { Page } from '@playwright/test';
import { newId } from '@mados/shared';
import { Wallet, defaultConfig } from '@mados/wallet';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import type { Driver, Harness, Outcome } from '../src/index.ts';
import { asRole, bootRecords, ok } from './attack-records.ts';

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

const sub = (name: string): string => h.world.subAccount(name).id;
const rest = (who: string, subAccount: string | null = null): Driver => h.as(who, { subAccount }).driver('rest');
const owner = (): Driver => rest(OWNER);
const code = (outcome: Outcome): string => (outcome.ok ? 'ok' : outcome.error.code);
const why = (outcome: Outcome): string => (outcome.ok ? `ok ${JSON.stringify(outcome.data).slice(0, 300)}` : `${outcome.error.code}: ${outcome.error.message}`);
const sleep = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms));
const tag = () => newId().slice(-6);

async function settle(): Promise<void> {
  await h.engine?.settle();
  await h.dispatch?.settle();
}

async function until<T>(read: () => Promise<T>, done: (value: T) => boolean, ms = WAIT): Promise<T> {
  const end = Date.now() + ms;
  let value = await read();
  while (!done(value) && Date.now() < end) {
    await settle();
    await sleep(250);
    value = await read();
  }
  return value;
}

async function newClient(name: string): Promise<string> {
  return ok<{ id: string }>(await owner().call('clients.create', { name, timeZone: 'America/Chicago' }), `making ${name}`).id;
}

async function agencyPage(who = OWNER): Promise<Page> {
  const browser = await h.browser();
  const page = await browser.page({ as: who, subAccount: null });
  await page.setViewportSize({ width: 1440, height: 900 });
  return page;
}

async function subPage(who: string, place: string): Promise<Page> {
  const browser = await h.browser();
  const page = await browser.page({ as: who, subAccount: place });
  await page.setViewportSize({ width: 1440, height: 900 });
  return page;
}

async function words(page: Page, max = 600): Promise<string> {
  const said = await page.locator('body').innerText({ timeout: 3_000 }).catch(() => '');
  return said.replace(/\s+/g, ' ').trim().slice(0, max);
}

function changesOf(page: Page): { tool: string; body: Record<string, unknown> }[] {
  const sent: { tool: string; body: Record<string, unknown> }[] = [];
  page.on('request', (r) => {
    const url = new URL(r.url());
    if (url.pathname.startsWith('/api/') && r.method() === 'POST') sent.push({ tool: url.pathname.replace(/^\/api\//, '').split('/').join('.'), body: JSON.parse(r.postData() ?? '{}') as Record<string, unknown> });
  });
  return sent;
}

const answered = (page: Page, tool: string) => page.waitForResponse((r) => r.url().includes(`/api/${tool.split('.').join('/')}`) && r.request().method() === 'POST', { timeout: WAIT });
const mayAnswered = (page: Page, tool: string) => page.waitForResponse((r) => r.url().includes('/api/session/get') && decodeURIComponent(r.url()).includes(tool), { timeout: WAIT });

async function deliver(paymentAccountId: string, event: { type: string; data: Record<string, unknown> }): Promise<Outcome> {
  const payload = JSON.stringify({ id: `evt_${newId()}`, type: event.type, data: event.data });
  const signature = createHmac('sha256', FAKE_SECRET).update(payload).digest('hex');
  return h.anonymous(HARBOR_DIGITAL).driver('rest').call('payments.events.receive', { provider: 'fake', paymentAccountId, payload, signature });
}

let selling: Promise<string> | null = null;
function harborSells(): Promise<string> {
  selling ??= (async () => {
    const { account } = ok<{ account: { id: string } }>(await owner().call('payments.accounts.connect', { provider: 'fake' }), "connecting Harbor's Payment account");
    const ready = await deliver(account.id, { type: 'account.updated', data: { requirements: [], ready: true, lossesCarriedBy: 'provider' } });
    expect(ready.ok, `the provider's account.updated: ${why(ready)}`).toBe(true);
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
  fix: { tool: string | null; label: string };
}

const signupItems = async (who = OWNER): Promise<Item[]> => {
  const out = await rest(who).call('needs-attention.list', {});
  return out.ok ? (out.data as { items: Item[] }).items.filter((i) => i.about?.kind === 'plan-signup') : [];
};

async function waitingSignup(business: string, email: string): Promise<{ signupId: string; planId: string }> {
  await harborSells();
  const plan = ok<{ id: string }>(
    await owner().call('client-plans.create', { brandId: h.world.brand(HARBOR_DIGITAL).id, name: `${business} plan ${tag()}`, price: { amountMicros: 39_000_000, currency: 'USD' }, interval: 'month', approveSignups: true }),
    'a Client plan that asks for approval',
  );
  const checkout = ok<{ checkoutId: string; paymentAccountId: string; signupId: string; amountDue: { amountMicros: number; currency: string } }>(
    await h.anonymous(HARBOR_DIGITAL).driver('rest').call('client-plans.checkout', { clientPlanId: plan.id, businessName: business, email }),
    'the visitor checks out',
  );
  const paid = await deliver(checkout.paymentAccountId, { type: 'payment.succeeded', data: { paymentId: `pay_${newId()}`, amountMicros: checkout.amountDue.amountMicros, currency: checkout.amountDue.currency, checkoutId: checkout.checkoutId } });
  expect(paid.ok, `the payment: ${why(paid)}`).toBe(true);
  await settle();
  return { signupId: checkout.signupId, planId: plan.id };
}

describe('a paid sign-up waiting for approval', () => {
  const BUSINESS = 'Bramble Hill Physiotherapy';
  let waiting: { signupId: string; planId: string } | null = null;

  it('is raised in Needs attention with Approve as its fix, listed in the Approve card, and Approve makes its Sub-account and takes the item away', async () => {
    waiting = await waitingSignup(BUSINESS, 'front-desk@bramble-hill.example.com');
    const { signupId } = waiting;
    const item = (await until(signupItems, (items) => items.some((i) => i.about?.id === signupId))).find((i) => i.about?.id === signupId);
    expect(item, 'the Needs attention item about the sign-up').toBeDefined();
    expect(item?.fix.tool, JSON.stringify(item)).toBe('client-plans.signups.approve');
    expect(item?.title, JSON.stringify(item)).toContain(BUSINESS);

    const page = await agencyPage();
    await page.goto('/agency/plans');
    const card = page.getByTestId('plans-signups-waiting');
    const shown = await card.waitFor({ state: 'visible', timeout: WAIT }).then(() => true, () => false);
    expect(shown, `the Approve card; the page says: ${await words(page)}`).toBe(true);
    const entry = card.getByTestId('plans-signup-waiting').filter({ hasText: BUSINESS });
    await entry.waitFor({ state: 'visible', timeout: WAIT });
    expect(await page.getByTestId('plans-signups-stuck').getByText(BUSINESS).count(), 'listed again among the sign-ups not set up').toBe(0);
    const done = answered(page, 'client-plans.signups.approve');
    await entry.getByTestId('plans-signup-approve').click();
    const response = await done;
    expect(response.status(), await response.text()).toBe(200);
    await entry.getByTestId('plans-signup-approve-result').waitFor({ state: 'visible', timeout: WAIT });
    expect(await entry.getByTestId('plans-signup-approve-result').innerText()).toContain(BUSINESS);

    const clients = ok<{ clients: { id: string; name: string }[] }>(await owner().call('clients.list', { q: BUSINESS }), 'the Sub-accounts');
    expect(clients.clients.filter((c) => c.name === BUSINESS).length, 'one Sub-account made').toBe(1);
    const after = await until(signupItems, (items) => !items.some((i) => i.about?.id === signupId));
    expect(after.some((i) => i.about?.id === signupId), 'the item after Approve').toBe(false);
    await page.reload();
    await page.getByTestId('agency-plans').waitFor({ state: 'visible', timeout: WAIT });
    await page.waitForTimeout(1_000);
    expect(await page.getByTestId('plans-signup-waiting').filter({ hasText: BUSINESS }).count(), 'the row after a reload').toBe(0);
    const again = await owner().call('client-plans.signups.approve', { signupId });
    expect(code(again), `approving it again: ${why(again)}`).toBe('ok');
    expect(ok<{ clients: { name: string }[] }>(await owner().call('clients.list', { q: BUSINESS }), 'the Sub-accounts').clients.filter((c) => c.name === BUSINESS).length, 'still one Sub-account').toBe(1);
  }, LONG);

  it('Sam on a Role with Client plans view only is offered no Approve, and the tool refuses him; Kestrel cannot see or approve it', async () => {
    const { signupId } = await waitingSignup('Larkspur Vision Care', 'hello@larkspur-vision.example.com');
    expect(await until(signupItems, (items) => items.some((i) => i.about?.id === signupId)).then((items) => items.some((i) => i.about?.id === signupId)), 'raised for the Owner').toBe(true);
    await asRole(h, 'Sam', { rights: { clients: ['view'], 'client-plans': ['view'] } }, async () => {
      const page = await agencyPage('Sam');
      const may = mayAnswered(page, 'client-plans.signups.approve');
      await page.goto('/agency/plans');
      await may;
      await page.getByTestId('agency-plans').waitFor({ state: 'visible', timeout: WAIT });
      await page.waitForTimeout(1_000);
      expect(await page.getByTestId('plans-signup-approve').count(), `Approve for Sam; the page says: ${await words(page)}`).toBe(0);
      const refused = await rest('Sam').call('client-plans.signups.approve', { signupId });
      expect(code(refused), why(refused)).toBe('forbidden');
    });
    expect(code(await rest(KESTREL).call('client-plans.signups.approve', { signupId })), 'Kestrel').toBe('not_found');
    expect((await signupItems(KESTREL)).some((i) => i.about?.id === signupId), "in Kestrel's Needs attention").toBe(false);
    expect(ok<{ clients: { name: string }[] }>(await owner().call('clients.list', { q: 'Larkspur Vision Care' }), 'the Sub-accounts').clients.length, 'nothing made').toBe(0);
  }, LONG);
});

interface Feature {
  module: string;
  on: boolean;
  setBy: string;
}
const featuresOf = async (id: string): Promise<Feature[]> => ok<{ features: Feature[] }>(await owner().call('client-plans.seats.get', { subAccountId: id }), `the features of ${id}`).features;
const featureOf = async (id: string, module: string): Promise<Feature | undefined> => (await featuresOf(id)).find((f) => f.module === module);

describe('Change features… on the Sub-accounts chosen', () => {
  it('preview names the two chosen, start runs the job to its end on the page, and Reputation is off in those two only, set by the Account', async () => {
    const names = [`Hawthorne Dental ${tag()}`, `Linden Physio ${tag()}`];
    const control = `Maple Court Vets ${tag()}`;
    const ids = [await newClient(names[0] ?? ''), await newClient(names[1] ?? '')];
    const controlId = await newClient(control);
    const before = await featureOf(controlId, 'reputation');
    for (const id of ids) expect((await featureOf(id, 'reputation'))?.on, 'Reputation on before').toBe(true);
    const page = await agencyPage();
    const sent = changesOf(page);
    await page.goto('/agency/clients');
    await page.locator('tr[data-client]').first().waitFor({ state: 'visible', timeout: WAIT });
    for (const name of names) await page.getByTestId(`select-${name}`).click();
    await page.getByTestId('clients-bulk-change-open').click();
    const dialog = page.getByTestId('clients-bulk-change');
    await dialog.waitFor({ state: 'visible', timeout: WAIT });
    expect(await page.getByTestId('clients-bulk-change-submit').isDisabled(), 'nothing chosen yet').toBe(true);
    await page.getByTestId('clients-bulk-feature-reputation-off').click();
    const previewed = page.waitForResponse((r) => r.url().includes('/api/clients/bulk/preview'), { timeout: WAIT });
    await page.getByTestId('clients-bulk-change-submit').click();
    expect((await previewed).status()).toBe(200);
    const preview = page.getByTestId('clients-bulk-preview');
    await preview.waitFor({ state: 'visible', timeout: WAIT });
    const said = await preview.innerText();
    for (const name of names) expect(said, 'the preview names each chosen').toContain(name);
    expect(said).not.toContain(control);
    expect(said).toMatch(/Turns off: Reputation/);
    expect((await featureOf(ids[0] ?? '', 'reputation'))?.on, 'the preview changes nothing').toBe(true);
    const started = answered(page, 'clients.bulk.start');
    await page.getByTestId('clients-bulk-change-submit').click();
    expect((await started).status()).toBe(200);
    const bodies = sent.filter((s) => s.tool === 'clients.bulk.start').map((s) => s.body);
    expect(bodies.length, 'one start').toBe(1);
    expect([...((bodies[0]?.['subAccountIds'] as string[]) ?? [])].sort()).toEqual([...ids].sort());
    expect(bodies[0]?.['change']).toEqual({ features: { reputation: false } });
    const job = page.getByTestId('clients-bulk-job');
    await job.waitFor({ state: 'visible', timeout: WAIT });
    const finished = await until(
      async () => (await job.getByRole('status').innerText().catch(() => '')).trim(),
      (text) => text.startsWith('Finished'),
      60_000,
    );
    expect(finished, `the job on the page; it says: ${await words(page)}`).toBe('Finished: 2 of 2 changed');
    expect(await job.getByTestId('clients-bulk-job-item').count()).toBe(2);
    for (const id of ids) expect(await featureOf(id, 'reputation'), `Reputation of ${id}`).toMatchObject({ on: false, setBy: 'account' });
    expect(await featureOf(controlId, 'reputation'), 'the Sub-account not chosen').toEqual(before);
    expect(await page.getByTestId('clients-bulk-change-submit').isEnabled(), 'Done').toBe(true);
    await page.getByTestId('clients-bulk-change-submit').click();
    await dialog.waitFor({ state: 'hidden', timeout: WAIT });
  }, LONG);

  it('a row in the trash is offered no Change features…, though a live row is, and clients.bulk.start naming one changes nothing and says which', async () => {
    const live = await newClient(`Juniper Lane Cafe ${tag()}`);
    const liveName = ok<{ name: string }>(await owner().call('clients.get', { id: live }), 'the live one').name;
    const trashedName = `Oakridge Pharmacy ${tag()}`;
    const trashed = await newClient(trashedName);
    ok(await owner().call('clients.delete', { id: trashed, confirmName: trashedName }), 'trashing it');
    const page = await agencyPage();
    const may = mayAnswered(page, 'clients.bulk.start');
    await page.goto('/agency/clients');
    await may;
    await page.locator('tr[data-client]').first().waitFor({ state: 'visible', timeout: WAIT });
    await page.getByTestId(`select-${liveName}`).click();
    await page.getByTestId('clients-bulk-change-open').waitFor({ state: 'visible', timeout: WAIT });
    await page.getByTestId(`select-${liveName}`).click();
    await page.goto('/agency/clients?show=trash');
    await page.locator(`tr[data-client="${trashedName}"]`).waitFor({ state: 'visible', timeout: WAIT });
    await page.getByTestId(`select-${trashedName}`).click();
    await page.waitForTimeout(500);
    expect(await page.getByTestId('clients-bulk-change-open').count(), 'Change features… on a row in the trash').toBe(0);
    const refused = await owner().call('clients.bulk.start', { subAccountIds: [live, trashed], change: { features: { reputation: false } } });
    expect(code(refused), why(refused)).toBe('not_found');
    expect(refused.ok ? '' : refused.error.message, 'names the one in the trash').toContain(trashed);
    await settle();
    expect((await featureOf(live, 'reputation'))?.on, 'the live one, untouched').toBe(true);
  }, LONG);

  it('the rebilling control shows for the Owner and not for a Role that may change Sub-accounts but not set rebilling', async () => {
    const page = await agencyPage();
    await page.goto('/agency/clients');
    await page.locator('tr[data-client="Acme"]').waitFor({ state: 'visible', timeout: WAIT });
    await page.getByTestId('select-Acme').click();
    await page.getByTestId('clients-bulk-change-open').click();
    await page.getByTestId('clients-bulk-change').waitFor({ state: 'visible', timeout: WAIT });
    expect(await page.getByTestId('clients-bulk-rebilling').count(), "the Owner's rebilling control").toBe(1);
    await asRole(h, 'Kim', { rights: { clients: ['view', 'edit'], contacts: ['view'] } }, async () => {
      const kim = await agencyPage('Kim');
      const may = mayAnswered(kim, 'rebilling.set');
      await kim.goto('/agency/clients');
      await may;
      await kim.locator('tr[data-client="Acme"]').waitFor({ state: 'visible', timeout: WAIT });
      await kim.getByTestId('select-Acme').click();
      const open = await kim.getByTestId('clients-bulk-change-open').waitFor({ state: 'visible', timeout: WAIT }).then(() => true, () => false);
      expect(open, `Change features… for Kim with Clients edit; the page says: ${await words(kim)}`).toBe(true);
      await kim.getByTestId('clients-bulk-change-open').click();
      await kim.getByTestId('clients-bulk-features').waitFor({ state: 'visible', timeout: WAIT });
      expect(await kim.getByTestId('clients-bulk-rebilling').count(), "Kim's rebilling control").toBe(0);
      const refused = await rest('Kim').call('clients.bulk.start', { subAccountIds: [sub('Acme')], change: { rebilling: { item: 'texts', rebill: true, markupBps: 20_000 } } });
      expect(code(refused), why(refused)).toBe('forbidden');
    });
  }, LONG);
});

interface BrandOut {
  id: string;
  name: string;
  css: string;
  words: Record<string, Record<string, string>>;
  defaultLocale: string;
}
const brandsNow = async (): Promise<BrandOut[]> => ok<{ brands: BrandOut[] }>(await owner().call('brands.list', {}), "Harbor's Brands").brands;
const brandNow = async (name: string): Promise<BrandOut | undefined> => (await brandsNow()).find((b) => b.name === name);

async function sidebar(page: Page): Promise<{ module: string; label: string }[]> {
  type Link = { getAttribute(name: string): string | null; textContent: string | null };
  return page.locator('nav a[data-module]').evaluateAll((links: Link[]) => links.map((a) => ({ module: a.getAttribute('data-module') ?? '', label: (a.textContent ?? '').trim() })));
}
const inboxLabel = async (page: Page): Promise<string> => (await sidebar(page)).find((l) => l.module === 'conversations')?.label ?? '';

describe("a Brand's Custom CSS and Wording", () => {
  const OTHER = `Coastline Studio ${tag()}`;
  let other: BrandOut | undefined;
  beforeAll(async () => {
    ok(await owner().call('brands.create', { name: OTHER }), 'a second Brand');
    other = await brandNow(OTHER);
  });

  it('Custom CSS saves, shows after a reload, and CSS that loads from another host is refused at its field with the CSS before kept; the other Brand untouched', async () => {
    const css = `.brand-hero h1 {\n  color: #1f6f5c;\n  letter-spacing: 0.02em;\n}`;
    const page = await agencyPage();
    const sent = changesOf(page);
    try {
      await page.goto('/agency/settings/brands');
      const card = page.getByTestId(`brand-${HARBOR_DIGITAL}`);
      await card.getByTestId('brand-css-input').waitFor({ state: 'visible', timeout: WAIT });
      await card.getByTestId('brand-css-input').fill(css);
      const saved = answered(page, 'brands.css.set');
      await card.getByTestId('brand-css-save').click();
      expect((await saved).status()).toBe(200);
      expect(sent.filter((s) => s.tool === 'brands.css.set').map((s) => s.body)).toEqual([{ brandId: h.world.brand(HARBOR_DIGITAL).id, css }]);
      expect((await brandNow(HARBOR_DIGITAL))?.css).toBe(css);
      await page.reload();
      await page.getByTestId(`brand-${HARBOR_DIGITAL}`).getByTestId('brand-css-input').waitFor({ state: 'visible', timeout: WAIT });
      expect(await page.getByTestId(`brand-${HARBOR_DIGITAL}`).getByTestId('brand-css-input').inputValue(), 'after a reload').toBe(css);

      const reaching = `${css}\n.brand-hero { background: url("https://tracker.elsewhere.example/pixel.png"); }`;
      await page.getByTestId(`brand-${HARBOR_DIGITAL}`).getByTestId('brand-css-input').fill(reaching);
      const refused = answered(page, 'brands.css.set');
      await page.getByTestId(`brand-${HARBOR_DIGITAL}`).getByTestId('brand-css-save').click();
      expect((await refused).status()).toBe(400);
      const field = page.getByTestId(`brand-${HARBOR_DIGITAL}`).getByTestId('brand-css');
      await expect.poll(async () => field.innerText(), { timeout: WAIT }).toMatch(/line 5/);
      expect((await brandNow(HARBOR_DIGITAL))?.css, 'the CSS before stays').toBe(css);
      expect(await brandNow(OTHER), 'the other Brand').toEqual(other);
    } finally {
      await owner().call('brands.css.set', { brandId: h.world.brand(HARBOR_DIGITAL).id, css: '' });
    }
  }, LONG);

  it("Wording: Conversations replaced shows in Acme's sidebar as plain text; Remove puts the original back there; the other Brand untouched", async () => {
    const brandId = h.world.brand(HARBOR_DIGITAL).id;
    const word = '<b>Inbox</b>';
    const page = await agencyPage();
    const sent = changesOf(page);
    try {
      await page.goto('/agency/settings/brands');
      const card = page.getByTestId(`brand-${HARBOR_DIGITAL}`);
      await card.getByTestId('brand-word-add').waitFor({ state: 'visible', timeout: WAIT });
      await card.getByTestId('brand-word-add').click();
      await page.getByRole('option', { name: 'Conversations', exact: true }).click();
      await card.getByRole('button', { name: 'Add', exact: true }).click();
      await card.getByTestId('brand-word-module.conversations').fill(word);
      const saved = answered(page, 'brands.wording.set');
      await card.getByTestId('brand-wording-save').click();
      expect((await saved).status()).toBe(200);
      expect(sent.filter((s) => s.tool === 'brands.wording.set').map((s) => s.body)).toEqual([{ brandId, words: { 'module.conversations': word } }]);
      const brand = await brandNow(HARBOR_DIGITAL);
      expect(brand?.words[brand.defaultLocale]?.['module.conversations']).toBe(word);

      const acme = await subPage('Acme Admin', 'Acme');
      await acme.goto(`/s/${sub('Acme')}/home`);
      const shown = await until(() => inboxLabel(acme), (label) => label === word);
      expect(shown, `Acme's sidebar: ${JSON.stringify(await sidebar(acme))}`).toBe(word);
      expect(await acme.locator('nav a[data-module="conversations"] b').count(), 'markup made into an element').toBe(0);

      await page.reload();
      const again = page.getByTestId(`brand-${HARBOR_DIGITAL}`);
      await again.getByTestId('brand-word-module.conversations').waitFor({ state: 'visible', timeout: WAIT });
      expect(await again.getByTestId('brand-word-module.conversations').inputValue(), 'after a reload').toBe(word);
      await again.getByTestId('brand-word').filter({ has: page.getByTestId('brand-word-module.conversations') }).getByRole('button', { name: 'Remove' }).click();
      const removed = answered(page, 'brands.wording.set');
      await again.getByTestId('brand-wording-save').click();
      expect((await removed).status()).toBe(200);
      expect(sent.filter((s) => s.tool === 'brands.wording.set').map((s) => s.body)[1]).toEqual({ brandId, words: { 'module.conversations': '' } });
      const after = await brandNow(HARBOR_DIGITAL);
      expect(after?.words[after.defaultLocale]?.['module.conversations'], 'the word taken away').toBeUndefined();
      await acme.reload();
      const back = await until(() => inboxLabel(acme), (label) => label === 'Conversations');
      expect(back, `Acme's sidebar after Remove: ${JSON.stringify(await sidebar(acme))}`).toBe('Conversations');
      expect(await brandNow(OTHER), 'the other Brand').toEqual(other);
    } finally {
      await owner().call('brands.wording.set', { brandId, words: { 'module.conversations': '' } });
    }
  }, LONG);

  it("Acme's own Admin reaches neither: no Brands settings in the browser, and brands.css.set and brands.wording.set refused from Acme", async () => {
    const brandId = h.world.brand(HARBOR_DIGITAL).id;
    const page = await subPage('Acme Admin', 'Acme');
    await page.goto('/agency/settings/brands');
    await page.waitForTimeout(3_000);
    expect(await page.getByTestId('brand-css-input').count(), `Custom CSS for Acme's Admin at ${page.url()}; the page says: ${await words(page)}`).toBe(0);
    expect(await page.getByTestId('brand-wording').count(), 'Wording').toBe(0);
    const css = await rest('Acme Admin', 'Acme').call('brands.css.set', { brandId, css: 'body { color: red; }' });
    const wording = await rest('Acme Admin', 'Acme').call('brands.wording.set', { brandId, words: { 'module.conversations': 'Mine' } });
    expect([code(css), code(wording)], `${why(css)} / ${why(wording)}`).not.toContain('ok');
    const brand = await brandNow(HARBOR_DIGITAL);
    expect({ css: brand?.css, word: brand?.words[brand.defaultLocale]?.['module.conversations'] }).toEqual({ css: '', word: undefined });
  }, LONG);
});

interface HandoverOut {
  id: string;
  status: string;
  preview: { moves: string[]; stays: string[] };
}

describe("a handover's View", () => {
  it("shows the receiving Owner what moves and what stays, as handovers.get reads it; once Harbor withdraws, the offer is gone from Kestrel's list after a reload and handovers.get answers not_found", async () => {
    const name = `Thornbury Bakery ${tag()}`;
    const id = await newClient(name);
    const offer = ok<HandoverOut>(await owner().call('handovers.start', { subAccountId: id, toAccountId: h.world.account('Kestrel').id }), 'Harbor offers it to Kestrel');
    const read = ok<HandoverOut>(await rest(KESTREL).call('handovers.get', { id: offer.id }), 'Kestrel reads it');
    expect(read.preview.moves.length + read.preview.stays.length, JSON.stringify(read)).toBeGreaterThan(0);
    const page = await agencyPage(KESTREL);
    await page.goto('/agency/settings/handovers');
    const view = page.getByTestId(`handover-view-${offer.id}`);
    const listed = await view.waitFor({ state: 'visible', timeout: WAIT }).then(() => true, () => false);
    expect(listed, `View on Kestrel's row; the page says: ${await words(page)}`).toBe(true);
    await view.click();
    const dialog = page.getByTestId('handover-view');
    await dialog.getByTestId('handover-preview').waitFor({ state: 'visible', timeout: WAIT });
    const said = await dialog.getByTestId('handover-preview').innerText();
    for (const line of [...read.preview.moves, ...read.preview.stays]) expect(said, 'the preview').toContain(line);
    expect(await dialog.getByTestId('handover-view-status').innerText()).toMatch(/open/i);
    await page.keyboard.press('Escape');
    await dialog.waitFor({ state: 'hidden', timeout: WAIT });

    ok(await owner().call('handovers.cancel', { id: offer.id }), 'Harbor withdraws it');
    expect(code(await rest(KESTREL).call('handovers.get', { id: offer.id })), 'gone for Kestrel').toBe('not_found');
    await page.reload();
    await page.getByTestId('settings-handovers').waitFor({ state: 'visible', timeout: WAIT });
    await page.waitForTimeout(1_000);
    expect(await page.getByTestId(`handover-view-${offer.id}`).count(), 'the withdrawn offer after a reload').toBe(0);
    expect(code(await rest(KESTREL).call('handovers.get', { id: randomUUID() })), 'an unknown handover').toBe('not_found');
    expect(code(await rest('Admin of Harbor').call('handovers.get', { id: offer.id })), "Harbor's Admin, no Owner").toBe('not_found');
  }, LONG);

  it("regression: a withdrawn offer's View on the receiving side's open page still shows it as it was, open, never saying it is gone: the View reuses the handovers.get answer read before the withdrawal (handover-settings.tsx:68-69), so no not_found reaches it", async () => {
    const name = `Wexley Tailors ${tag()}`;
    const id = await newClient(name);
    const offer = ok<HandoverOut>(await owner().call('handovers.start', { subAccountId: id, toAccountId: h.world.account('Kestrel').id }), 'Harbor offers it to Kestrel');
    const page = await agencyPage(KESTREL);
    await page.goto('/agency/settings/handovers');
    const view = page.getByTestId(`handover-view-${offer.id}`);
    await view.waitFor({ state: 'visible', timeout: WAIT });
    await view.click();
    const dialog = page.getByTestId('handover-view');
    await dialog.getByTestId('handover-preview').waitFor({ state: 'visible', timeout: WAIT });
    await page.keyboard.press('Escape');
    await dialog.waitFor({ state: 'hidden', timeout: WAIT });
    ok(await owner().call('handovers.cancel', { id: offer.id }), 'Harbor withdraws it');
    expect(code(await rest(KESTREL).call('handovers.get', { id: offer.id })), 'gone for Kestrel').toBe('not_found');
    await page.waitForTimeout(1_500);
    expect(await view.count(), 'the row is still on the open page').toBe(1);
    await view.click();
    await dialog.waitFor({ state: 'visible', timeout: WAIT });
    await page.waitForTimeout(2_000);
    const said = (await dialog.innerText()).replace(/\s+/g, ' ');
    const status = await dialog.getByTestId('handover-view-status').innerText().catch(() => '');
    expect({ gone: said.includes('can no longer be read here'), open: /^open$/i.test(status.trim()) }, `the View of the withdrawn offer says: ${said}`).toEqual({ gone: true, open: false });
  }, LONG);
});

const REGIONAL = ['general.time-zone', 'general.date-format', 'general.language', 'general.number-format'] as const;
interface SettingOut {
  value: unknown;
  source: string;
  editable: boolean;
}
const setting = async (key: string, who = OWNER, place: string | null = null): Promise<SettingOut> => ok<SettingOut>(await rest(who, place).call('settings.get', { key }), `${key} as ${who}`);

describe('Company › Regional defaults', () => {
  let saved: Record<string, unknown> = {};
  beforeAll(async () => {
    for (const key of REGIONAL) saved[key] = (await setting(key)).value;
  });
  afterAll(async () => {
    for (const key of REGIONAL) if (typeof saved[key] === 'string' && saved[key] !== '') await owner().call('settings.general.set', { key, value: saved[key] });
    saved = {};
  });

  it("saving the time zone, date format, language and number format changes the Account's default, and Acme, which sets none of its own, follows the date format, language and number format", async () => {
    const zone = saved['general.time-zone'] === 'America/Denver' ? 'America/Phoenix' : 'America/Denver';
    const page = await agencyPage();
    const sent = changesOf(page);
    const may = mayAnswered(page, 'settings.general.set');
    await page.goto('/agency/settings/company');
    await may;
    const card = page.getByTestId('company-regional');
    await card.waitFor({ state: 'visible', timeout: WAIT });
    await page.getByTestId('company-general.time-zone').click();
    await page.getByRole('option').filter({ hasText: zone }).first().click();
    await page.getByTestId('company-general.date-format').click();
    await page.getByRole('option', { name: /^Day, month, year/ }).click();
    await page.getByTestId('company-general.language').click();
    await page.getByRole('option', { name: /español|spanish/i }).click();
    await page.locator('[id="company-general.number-format-input"]').fill('fr-CA');
    await page.getByTestId('company-regional-save').click();
    const sets = await until(
      () => Promise.resolve(sent.filter((s) => s.tool === 'settings.general.set').length),
      (n) => n >= 4,
    );
    expect(sets, `four saves; sent ${JSON.stringify(sent)}`).toBe(4);
    await until(
      async () => (await setting('general.number-format')).value,
      (v) => v === 'fr-CA',
    );
    const account = Object.fromEntries(await Promise.all(REGIONAL.map(async (key) => [key, (await setting(key)).value] as const)));
    expect(account).toEqual({ 'general.time-zone': zone, 'general.date-format': 'day-month-year', 'general.language': 'es', 'general.number-format': 'fr-CA' });
    for (const key of ['general.date-format', 'general.language', 'general.number-format'] as const) {
      const acme = await setting(key, OWNER, 'Acme');
      expect({ key, value: acme.value, source: acme.source }, 'Acme follows the Account').toEqual({ key, value: account[key], source: 'account' });
    }
  }, LONG);

  it("regression: the Account's time zone reaches no Sub-account: Add Sub-account starts on the browser's zone, not the Account's (clients-list.tsx:791 deviceTimeZone()), and clients.create needs its own", async () => {
    const zone = 'America/Denver';
    ok(await owner().call('settings.general.set', { key: 'general.time-zone', value: zone }), 'the Account on Denver time');
    const page = await agencyPage();
    await page.goto('/agency/clients?create=1');
    const dialog = page.getByTestId('create-client');
    await dialog.waitFor({ state: 'visible', timeout: WAIT });
    await dialog.getByTestId('start-none').click({ timeout: WAIT });
    await dialog.locator('#client-zone').waitFor({ state: 'visible', timeout: WAIT });
    expect(await dialog.innerText(), "the new Sub-account's time zone").toContain('Denver');
  }, LONG);

  it('is read-only for Kim on a Role that may view settings but not change them, and settings.general.set refuses her', async () => {
    await asRole(h, 'Kim', { rights: { settings: ['view'], clients: ['view'], contacts: ['view'] } }, async () => {
      const page = await agencyPage('Kim');
      const may = mayAnswered(page, 'settings.general.set');
      await page.goto('/agency/settings/company');
      await may;
      const card = page.getByTestId('company-regional');
      const shown = await card.waitFor({ state: 'visible', timeout: WAIT }).then(() => true, () => false);
      expect(shown, `the card for Kim; the page says: ${await words(page)}`).toBe(true);
      await page.waitForTimeout(800);
      expect(await page.getByTestId('company-regional-save').count(), 'Save for Kim').toBe(0);
      for (const key of ['general.time-zone', 'general.date-format', 'general.language']) expect(await page.getByTestId(`company-${key}`).isDisabled(), key).toBe(true);
      expect(await page.locator('[id="company-general.number-format-input"]').isDisabled(), 'number format').toBe(true);
      const refused = await rest('Kim').call('settings.general.set', { key: 'general.date-format', value: 'year-month-day' });
      expect(code(refused), why(refused)).toBe('forbidden');
    });
  }, LONG);
});

describe("the Activity log's Export", () => {
  const BIRCH_NAME = `Bartholomew${tag()}`;
  const ACME_NAME = `Ophelia${tag()}`;
  let link = '';

  it("Lee, who reaches Birch and Cedar, gets Export and a Download link that opens for him alone; a Role without manage-settings gets no Export", async () => {
    ok(await rest(OWNER, 'Birch').call('contacts.create', { firstName: BIRCH_NAME, email: `${BIRCH_NAME.toLowerCase()}@birch.example.com` }), 'a Contact in Birch');
    ok(await rest(OWNER, 'Acme').call('contacts.create', { firstName: ACME_NAME, email: `${ACME_NAME.toLowerCase()}@acme.example.com` }), 'a Contact in Acme');
    await asRole(h, 'Lee', { rights: { settings: ['view', 'manage-settings'], clients: ['view'], contacts: ['view'] } }, async () => {
      const page = await agencyPage('Lee');
      const sent = changesOf(page);
      const may = mayAnswered(page, 'activity-log.export');
      await page.goto('/agency/settings/activity');
      await may;
      const button = page.getByTestId('activity-export');
      const shown = await button.waitFor({ state: 'visible', timeout: WAIT }).then(() => true, () => false);
      expect(shown, `Export for Lee; the page says: ${await words(page)}`).toBe(true);
      const done = answered(page, 'activity-log.export');
      await button.click();
      expect((await done).status()).toBe(200);
      expect(sent.filter((s) => s.tool === 'activity-log.export').map((s) => s.body)).toEqual([{ wholeAccount: true }]);
      const download = page.getByTestId('activity-export-download');
      await download.waitFor({ state: 'visible', timeout: WAIT });
      const href = (await download.getAttribute('href')) ?? '';
      expect(href, 'a tool link').toMatch(/\/l\/[^/]+$/);
      link = new URL(href, 'https://placeholder.example').pathname;
      await page.goto(link);
      await page.getByTestId('tool-link-export').waitFor({ state: 'visible', timeout: WAIT });
      const other = await agencyPage(OWNER);
      await other.goto(link);
      await other.waitForTimeout(3_000);
      expect(await other.getByTestId('tool-link-export').count(), `the Owner opening Lee's link; it says: ${await words(other)}`).toBe(0);
    });
    await asRole(h, 'Lee', { rights: { settings: ['view'], clients: ['view'], contacts: ['view'] } }, async () => {
      const page = await agencyPage('Lee');
      const may = mayAnswered(page, 'activity-log.export');
      await page.goto('/agency/settings/activity');
      await may;
      await page.getByTestId('settings-activity').waitFor({ state: 'visible', timeout: WAIT });
      await page.waitForTimeout(800);
      expect(await page.getByTestId('activity-export').count(), 'Export for Lee without manage-settings').toBe(0);
    });
  }, LONG);

  it("regression: the export's file holds no log lines at all, so neither Birch's line (in Lee's reach) nor anything else is in it: the link opens data-exports.get, which answers only the export's status, parts and expiry, and nothing writes the lines (privacy.ts:59-64, 205-219)", async () => {
    expect(link, 'the link of the test before').not.toBe('');
    await asRole(h, 'Lee', { rights: { settings: ['view', 'manage-settings'], clients: ['view'], contacts: ['view'] } }, async () => {
      const page = await agencyPage('Lee');
      await page.goto(link);
      await page.getByTestId('tool-link-export').waitFor({ state: 'visible', timeout: WAIT });
      const said = await words(page, 20_000);
      expect(said, "Birch's line, which Lee may see").toContain(BIRCH_NAME);
      expect(said, "Acme's line, which Lee may not").not.toContain(ACME_NAME);
    });
  }, LONG);
});

describe("the Wallet's Held card", () => {
  const holds: string[] = [];
  beforeAll(async () => {
    ok(await owner().call('wallet.topups.create', { amount: { amountMicros: 40_000_000, currency: 'USD' } }), 'Harbor tops up');
    const w = new Wallet(h.pools.migrator, defaultConfig());
    const accountId = h.world.account('Harbor').id;
    await w.openAccount({ accountId });
    await w.reloadPrices();
    for (const place of ['Acme', 'Birch']) {
      const subAccountId = sub(place);
      await w.openSubAccount({ accountId, subAccountId });
      const reserved = await w.reserve({ subAccountId, opId: `op-${randomUUID()}`, item: 'sms.out', units: 3n });
      if (reserved.status === 'refused') throw new Error(`reserving in ${place}: ${JSON.stringify(reserved, (_k, v: unknown) => (typeof v === 'bigint' ? v.toString() : v))}`);
      holds.push(reserved.reservationId);
    }
  });

  it('lists the open reservations in Acme and Birch for the Owner, and Details opens one held, with what it held back', async () => {
    const listed = ok<{ reservations: { id: string; subAccountId: string; state: string }[] }>(await owner().call('wallet.reservations.list', {}), 'the open reservations');
    for (const id of holds) expect(listed.reservations.map((r) => r.id), 'listed by the tool').toContain(id);
    const page = await agencyPage();
    await page.goto('/agency/wallet');
    const card = page.getByTestId('wallet-held');
    const shown = await card.getByTestId('wallet-held-table').waitFor({ state: 'visible', timeout: WAIT }).then(() => true, () => false);
    expect(shown, `the Reserved card; the page says: ${await words(page)}`).toBe(true);
    const rows = card.getByTestId('wallet-held-row');
    expect(await rows.count()).toBe(listed.reservations.length);
    const said = await card.innerText();
    expect(said).toContain('Acme');
    expect(said).toContain('Birch');
    const acme = rows.filter({ hasText: 'Acme' }).first();
    const opened = page.waitForResponse((r) => r.url().includes('/api/wallet/reservations/get'), { timeout: WAIT });
    await acme.getByTestId('wallet-held-open').click();
    expect((await opened).status()).toBe(200);
    const detail = page.getByTestId('wallet-held-detail');
    await detail.waitFor({ state: 'visible', timeout: WAIT });
    await expect.poll(async () => detail.innerText(), { timeout: WAIT }).toContain('Reserved');
    const text = await detail.innerText();
    expect(text).toMatch(/State\s*Reserved/);
    expect(text).toMatch(/\$\s?\d/);
  }, LONG);

  it("Lee, who reaches Birch and Cedar, is listed Birch's hold and not Acme's, and cannot read Acme's", async () => {
    await asRole(h, 'Lee', { rights: { billing: ['view'], clients: ['view'], contacts: ['view'] } }, async () => {
      const listed = ok<{ reservations: { id: string; subAccountId: string }[] }>(await rest('Lee').call('wallet.reservations.list', {}), "Lee's open reservations");
      expect(listed.reservations.map((r) => r.subAccountId).filter((s) => s === sub('Acme')), "Acme's holds listed to Lee").toEqual([]);
      expect(listed.reservations.map((r) => r.id)).toContain(holds[1]);
      expect(code(await rest('Lee').call('wallet.reservations.get', { id: holds[0] })), "Acme's hold read by Lee").toBe('not_found');
      expect(code(await rest('Lee').call('wallet.reservations.list', { subAccountId: sub('Acme') })), 'naming Acme').toBe('not_found');
    });
  }, LONG);
});

const closedAt = async (account: string): Promise<string | null> => {
  const { rows } = await h.pools.admin.query<{ closed_at: Date | null }>('SELECT closed_at FROM account_state WHERE account_id = $1', [h.world.account(account).id]);
  return rows[0]?.closed_at ? rows[0].closed_at.toISOString() : null;
};

describe('Close Account and Reopen', () => {
  it("Kestrel's Owner closes it by typing its name, and Reopen in the notice that says so opens it again", async () => {
    const page = await agencyPage(KESTREL);
    try {
      await page.goto('/agency/settings/close-account');
      await page.getByTestId('close-account-start').click();
      await page.getByTestId('close-account-name').fill('Kestrel');
      const closed = answered(page, 'accounts.close');
      await page.getByTestId('close-account-dialog-submit').click();
      expect((await closed).status()).toBe(200);
      expect(await closedAt('Kestrel'), 'closed').not.toBeNull();
      await page.getByTestId('close-done').waitFor({ state: 'visible', timeout: WAIT });
      const reopened = answered(page, 'accounts.reopen');
      await page.getByTestId('close-reopen').click();
      const response = await reopened;
      expect(response.status(), `accounts.reopen from the notice: ${await response.text()}; the page says: ${await words(page)}`).toBe(200);
      expect(await closedAt('Kestrel'), 'open again').toBeNull();
      await page.getByTestId('close-account-start').waitFor({ state: 'visible', timeout: WAIT });
      expect(await page.getByTestId('close-done').count(), 'the notice after Reopen').toBe(0);
    } finally {
      if ((await closedAt('Kestrel')) !== null) await rest(KESTREL).call('accounts.reopen', {});
    }
  }, LONG);

  it('a closed Account can still be reopened by its Owner through the tool, from a fresh session', async () => {
    try {
      ok(await rest(KESTREL).call('accounts.close', { confirmName: 'Kestrel' }), 'closing Kestrel');
      expect(await closedAt('Kestrel')).not.toBeNull();
      const reopened = await rest(KESTREL).call('accounts.reopen', {});
      expect(code(reopened), why(reopened)).toBe('ok');
      expect(await closedAt('Kestrel')).toBeNull();
    } finally {
      if ((await closedAt('Kestrel')) !== null) await rest(KESTREL).call('accounts.reopen', {});
    }
  }, LONG);

  it("regression: an Owner who comes back to a closed Account finds no Reopen anywhere: the agency view tells them it is for agency staff (agency-shell.tsx:114 and 322, a closed Account read as no staff), and the notice with Reopen lives only in the page that closed it (close-settings.tsx:114, that page's own state)", async () => {
    ok(await rest(KESTREL).call('accounts.close', { confirmName: 'Kestrel' }), 'closing Kestrel');
    try {
      const page = await agencyPage(KESTREL);
      await page.goto('/agency/settings/close-account');
      await expect.poll(async () => (await words(page)).length, { timeout: WAIT, message: `the page at ${page.url()}` }).toBeGreaterThan(20);
      await page.waitForTimeout(3_000);
      const reopen = page.getByTestId('close-reopen').or(page.getByRole('button', { name: /^Reopen/ }));
      expect(await reopen.count(), `Reopen for the Owner of a closed Account at ${page.url()}; the page says: ${await words(page, 1_500)}`).toBeGreaterThan(0);
    } finally {
      await rest(KESTREL).call('accounts.reopen', {});
    }
  }, LONG);
});
