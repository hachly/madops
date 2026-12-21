// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { createHmac, randomUUID } from 'node:crypto';
import { ROLE_ACTIONS, type RoleAction } from '@mados/tools';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import { boot, type Driver, type Harness, type Outcome } from '../src/index.ts';
import type { BrowserPage } from '../src/browser.ts';
import { png } from '../src/images.ts';
import { NEUTRAL_DOMAIN } from '../src/modules/brands.ts';
import { asRole } from './attack-phone.ts';

let h: Harness;
beforeAll(async () => {
  h = await boot();
}, 10 * 60_000);
afterAll(async () => {
  await h?.close();
});

const OWNER = 'Owner of Harbor';
const KESTREL = 'Owner of Kestrel';
const HARBOR_DIGITAL = 'Harbor Digital';
const WAIT = 30_000;
const GET = { method: 'GET', headers: {} };
const FAKE = 'fake';
const FAKE_SECRET = 'whsec_fake_provider_for_tests_only';

interface Brand {
  id: string;
  name: string;
  logoUrl: string | null;
  faviconUrl: string | null;
  paymentAccountId: string | null;
  email: { domain: string; fromName: string; neutral: boolean };
  domains: { host: string; verification: { name: string; value: string } }[];
}
interface PaymentAccount {
  id: string;
  provider: string;
  providerAccountId: string;
  subAccountId: string | null;
}
interface Answers {
  'brands.list': { brands: Brand[] };
  'brands.create': Brand;
  'brands.update': Brand;
  'brands.payment-account.set': Brand;
  'brands.email-domain.set': Brand;
  'brands.domains.add': { verification: { name: string; value: string } };
  'brands.email-domain.check': { domain: string; neutral: boolean; checks: { check: string; passed: boolean; fix: string | null }[] };
  'brands.theme.get': { brandId?: string; name: string; logoUrl: string | null; faviconUrl: string | null };
  'payments.accounts.list': { accounts: PaymentAccount[] };
  'payments.accounts.connect': { account: PaymentAccount; onboardingUrl: string };
  'payments.accounts.disconnect': PaymentAccount;
}
type Tool = keyof Answers;

const B = {
  BrandList: 'brands.list',
  BrandCreate: 'brands.create',
  BrandUpdate: 'brands.update',
  PaymentAccountSet: 'brands.payment-account.set',
  EmailDomainSet: 'brands.email-domain.set',
  DomainAdd: 'brands.domains.add',
  EmailDomainCheck: 'brands.email-domain.check',
  ThemeGet: 'brands.theme.get',
} as const satisfies Record<string, Tool>;
const P = {
  AccountsList: 'payments.accounts.list',
  AccountsConnect: 'payments.accounts.connect',
  AccountsDisconnect: 'payments.accounts.disconnect',
  FAKE_PROVIDER: FAKE,
} as const;

const call = (d: Driver, tool: Tool, input: Record<string, unknown>): Promise<Outcome> => d.call(tool, input);

async function done<K extends Tool>(d: Driver, tool: K, input: Record<string, unknown>, what: string): Promise<Answers[K]> {
  const outcome = await d.call(tool, input);
  if (!outcome.ok) throw new Error(`${what}: ${JSON.stringify(outcome.error)}`);
  return outcome.data as Answers[K];
}

const code = (outcome: Outcome): string => (outcome.ok ? 'ok' : outcome.error.code);

function refused(outcome: Outcome, expected: string, what: string, path: string): string {
  expect(code(outcome), what).toBe(expected);
  if (outcome.ok) return '';
  const fields = outcome.error.fields ?? [];
  expect(fields.some((f) => f.path === path || f.path.startsWith(`${path}.`)), `${what}: a field problem at ${path}, got ${JSON.stringify(outcome.error)}`).toBe(true);
  return `${outcome.error.message} ${fields.map((f) => `${f.path}: ${f.message}`).join(' ')}`;
}

async function poll<T>(check: () => Promise<T | null>, what: string, ms = WAIT): Promise<T> {
  const end = Date.now() + ms;
  for (;;) {
    const value = await check();
    if (value !== null) return value;
    if (Date.now() > end) throw new Error(`timed out waiting for ${what}`);
    await new Promise((resolve) => setTimeout(resolve, 100));
  }
}

const owner = (): Driver => h.as(OWNER, { subAccount: null }).driver('rest');
const kestrel = (): Driver => h.as(KESTREL, { subAccount: null }).driver('rest');
const harborDigitalId = () => h.world.brand(HARBOR_DIGITAL).id;
const tag = () => randomUUID().slice(0, 8);
const b64 = (bytes: Buffer | string) => Buffer.from(bytes).toString('base64');

async function brandsOf(d: Driver = owner()): Promise<Brand[]> {
  return (await done(d, B.BrandList, {}, 'listing Brands')).brands;
}
async function brand(id: string, d: Driver = owner()): Promise<Brand> {
  const found = (await brandsOf(d)).find((b) => b.id === id);
  if (!found) throw new Error(`no Brand ${id}`);
  return found;
}

let spareId: string | undefined;
async function spare(): Promise<string> {
  spareId ??= (await done(owner(), B.BrandCreate, { name: `Lantern ${tag()}`, colours: { primary: '#225588' } }, 'making a second Brand of Harbor')).id;
  return spareId;
}

let kestrelBrandId: string | undefined;
async function kestrelBrand(): Promise<string> {
  if (kestrelBrandId) return kestrelBrandId;
  const own = (await brandsOf(kestrel()))[0];
  kestrelBrandId = own?.id ?? (await done(kestrel(), B.BrandCreate, { name: 'Kestrel Studio', colours: { primary: '#663311' } }, "making Kestrel's Brand")).id;
  return kestrelBrandId;
}

function publishSending(domain: string, only: readonly ('spf' | 'dkim' | 'dmarc' | 'bounce')[] = ['spf', 'dkim', 'dmarc', 'bounce']): void {
  const records = {
    spf: { type: 'TXT', host: domain, value: `v=spf1 include:_spf.${NEUTRAL_DOMAIN} ~all` },
    dkim: { type: 'TXT', host: `brand._domainkey.${domain}`, value: 'v=DKIM1; k=rsa; p=MIGfMA0GCSqGSIb3DQEBAQUAA4GNADCBiQKBgQC' },
    dmarc: { type: 'TXT', host: `_dmarc.${domain}`, value: 'v=DMARC1; p=none' },
    bounce: { type: 'CNAME', host: `bounces.${domain}`, value: `bounces.${NEUTRAL_DOMAIN}` },
  } as const;
  h.fakes.dns.publish(only.map((k) => records[k]));
}

async function report(paymentAccountId: string): Promise<void> {
  const payload = JSON.stringify({ id: `evt_${randomUUID()}`, type: 'account.updated', data: { requirements: [], ready: true, lossesCarriedBy: 'provider' } });
  const signature = createHmac('sha256', FAKE_SECRET).update(payload).digest('hex');
  const outcome = await h.anonymous(HARBOR_DIGITAL).driver('rest').call('payments.events.receive', { provider: FAKE, paymentAccountId, payload, signature });
  expect(outcome.ok, `the provider reports Payment account ${paymentAccountId}: ${JSON.stringify(outcome)}`).toBe(true);
}

async function connect(options: { who?: string; ready?: boolean } = {}): Promise<PaymentAccount> {
  const d = h.as(options.who ?? OWNER, { subAccount: null }).driver('rest');
  const { account } = await done(d, P.AccountsConnect, { provider: FAKE }, 'connecting a fake Payment account for the Account');
  if (options.ready !== false) await report(account.id);
  return account;
}
async function readyAccount(who = OWNER): Promise<string> {
  return (await connect({ who })).id;
}

const MONEY_MODULES = ['billing', 'payments', 'brands', 'clients', 'client-plans', 'rebilling', 'reselling', 'reports', 'contacts', 'conversations'] as const;

function withoutRight<T>(module: string, action: RoleAction, fn: () => Promise<T>): Promise<T> {
  const rights: Record<string, readonly RoleAction[]> = {};
  for (const m of new Set<string>([...MONEY_MODULES, module])) rights[m] = ROLE_ACTIONS.filter((a) => !(m === module && a === action));
  return asRole(h, 'Sam', { rights }, fn);
}

function recorder(page: BrowserPage, origin: string) {
  const api = `${origin}/api/`;
  const sent: { method: string; tool: string; body: string }[] = [];
  page.on('request', (r) => {
    if (!r.url().startsWith(api)) return;
    sent.push({ method: r.method(), tool: new URL(r.url()).pathname.replace(/^\/api\//, '').split('/').join('.'), body: r.postData() ?? '' });
  });
  return { sent, changes: () => sent.filter((s) => s.method !== 'GET') };
}

async function until(ok: () => Promise<boolean>, ms = WAIT): Promise<boolean> {
  const end = Date.now() + ms;
  while (Date.now() < end) {
    if (await ok().catch(() => false)) return true;
    await new Promise((resolve) => setTimeout(resolve, 150));
  }
  return false;
}


describe("Harbor Digital's white label and Payments on the web", () => {
  it("connects an Account-scope Payment account in agency Settings › Payments, chooses it on Harbor Digital's card, and the setup guide's Payment account step ticks", async () => {
    expect((await brandsOf()).every((b) => b.paymentAccountId === null), 'no Brand of Harbor sells through a Payment account yet').toBe(true);
    const browser = await h.browser();
    const page = await browser.page({ as: OWNER, subAccount: null });
    await page.setViewportSize({ width: 1440, height: 900 });

    await page.goto('/agency');
    const step = page.getByTestId('agency-setup').locator('[data-step="payments"]');
    await step.waitFor({ state: 'visible', timeout: WAIT });
    expect(await step.getAttribute('data-done'), 'the setup guide lists "Connect a Payment account" as not done').toBe('false');

    const before = new Set((await done(owner(), P.AccountsList, {}, "Harbor's Payment accounts")).accounts.map((a) => a.id));
    await page.goto('/agency/settings/payment-accounts');
    await page.route(`https://connect.${P.FAKE_PROVIDER}.example/**`, (route) => route.fulfill({ status: 200, contentType: 'text/html', body: '<p>Onboarding</p>' }));
    await page.getByTestId('connect-payment-account').click({ timeout: WAIT });
    await page.getByTestId('connect-submit').click({ timeout: WAIT });
    await page.waitForURL((url) => url.host === `connect.${P.FAKE_PROVIDER}.example`, { timeout: WAIT });
    const made = await poll(async () => (await done(owner(), P.AccountsList, {}, "Harbor's Payment accounts")).accounts.find((a) => !before.has(a.id)) ?? null, 'the Payment account the page connected', WAIT);
    expect([made.provider, made.subAccountId], 'the Account itself owns it, through the fake provider').toEqual([P.FAKE_PROVIDER, null]);
    await report(made.id);
    await page.goto('/agency/settings/payment-accounts');
    const row = page.getByTestId('payment-accounts').locator(`[data-testid="payment-account-${P.FAKE_PROVIDER}"][data-account="${made.id}"]`);
    await row.waitFor({ state: 'visible', timeout: WAIT });

    await page.goto('/agency/settings/brands');
    const card = page.getByTestId(`brand-${HARBOR_DIGITAL}`);
    const select = card.getByTestId('brand-payment-account-select');
    await select.waitFor({ state: 'visible', timeout: WAIT });
    const rec = recorder(page, browser.origin);
    const answered = page.waitForResponse((r) => r.url().includes('/api/brands/payment-account/set'), { timeout: WAIT });
    await select.click();
    await page.getByRole('option', { name: `${P.FAKE_PROVIDER} · ${made.providerAccountId}` }).click({ timeout: WAIT });
    expect((await answered).status(), 'brands.payment-account.set answers').toBe(200);
    expect(rec.changes().map((s) => s.tool), 'the page sends one brands.payment-account.set').toEqual(['brands.payment-account.set']);
    expect(JSON.parse(rec.changes()[0]?.body ?? '{}'), 'for Harbor Digital and that account').toEqual({ brandId: harborDigitalId(), paymentAccountId: made.id });
    expect((await brand(harborDigitalId())).paymentAccountId, 'brands.list reads it back').toBe(made.id);

    await page.goto('/agency');
    const ticked = await until(async () => (await page.getByTestId('agency-setup').locator('[data-step="payments"]').getAttribute('data-done', { timeout: 2_000 })) === 'true');
    expect(ticked, 'the setup guide ticks "Connect a Payment account"').toBe(true);
  });

  it("uploads a logo and a favicon on Harbor Digital's card, and brands.theme.get answers links that serve exactly those pictures, at Account scope and inside Acme", async () => {
    const logo = png(6, 3);
    const favicon = png(2, 2);
    const browser = await h.browser();
    const page = await browser.page({ as: OWNER, subAccount: null });
    await page.goto('/agency/settings/brands');
    const card = page.getByTestId(`brand-${HARBOR_DIGITAL}`);
    for (const [field, bytes] of [['logo', logo], ['favicon', favicon]] as const) {
      const input = card.getByTestId(`brand-${field}-file`);
      await input.waitFor({ state: 'attached', timeout: WAIT });
      const answered = page.waitForResponse((r) => r.url().includes('/api/brands/update'), { timeout: WAIT });
      await input.setInputFiles({ name: `${field}.png`, mimeType: 'image/png', buffer: bytes });
      expect((await answered).status(), `brands.update answers the ${field}`).toBe(200);
      const shown = await until(async () => (await card.getByTestId(`brand-${field}`).locator('img').count()) > 0);
      expect(shown, `the card shows the ${field}`).toBe(true);
    }
    const looks = [
      await done(owner(), B.ThemeGet, {}, "the Owner's look on Harbor Digital's host"),
      await done(h.as('Acme Admin', { subAccount: 'Acme' }).driver('rest'), B.ThemeGet, {}, "Acme's look"),
    ];
    for (const look of looks) {
      expect(look.brandId).toBe(harborDigitalId());
      for (const [url, bytes] of [[look.logoUrl, logo], [look.faviconUrl, favicon]] as const) {
        expect(url, 'a link to the picture').not.toBeNull();
        const served = await h.fetch(url ?? '', GET);
        expect(served.status).toBe(200);
        expect(served.headers.get('content-type')).toBe('image/png');
        expect(Buffer.from(await served.arrayBuffer()).equals(bytes), 'the bytes uploaded').toBe(true);
      }
    }
  });

  it("refuses an email domain whose DNS fails on Harbor Digital's card, naming the failing checks; with its records published it is set and its check passes", async () => {
    const domain = `mail-${tag()}.harbor.example`;
    publishSending(domain, ['spf', 'dmarc']);
    const browser = await h.browser();
    const page = await browser.page({ as: OWNER, subAccount: null });
    await page.goto('/agency/settings/brands');
    const card = page.getByTestId(`brand-${HARBOR_DIGITAL}`);
    const box = card.getByTestId('brand-email-domain');
    await box.waitFor({ state: 'visible', timeout: WAIT });
    await box.fill(domain);
    await card.getByTestId('brand-email-from').fill('Harbor Team');
    let answered = page.waitForResponse((r) => r.url().includes('/api/brands/email-domain/set'), { timeout: WAIT });
    await card.getByTestId('brand-email-save').click();
    expect((await answered).status(), 'refused').not.toBe(200);
    const said = card.getByTestId('brand-email');
    const named = await until(async () => /DKIM/.test(await said.innerText()) && /return path/i.test(await said.innerText()));
    expect(named, `the card names the failing checks (DKIM, return path): ${await said.innerText()}`).toBe(true);
    expect((await brand(harborDigitalId())).email.neutral, 'Harbor Digital still sends from the neutral domain').toBe(true);

    publishSending(domain);
    const added = (await brand(harborDigitalId())).domains.find((d) => d.host === domain);
    expect(added, 'the card added the domain to the Brand').toBeDefined();
    if (added) h.fakes.dns.publish([{ type: 'TXT', host: added.verification.name, value: added.verification.value }]);
    answered = page.waitForResponse((r) => r.url().includes('/api/brands/email-domain/set'), { timeout: WAIT });
    await card.getByTestId('brand-email-save').click();
    expect((await answered).status(), 'set').toBe(200);
    const set = await brand(harborDigitalId());
    expect(set.email).toEqual({ domain, fromName: 'Harbor Team', neutral: false });
    const check = await done(owner(), B.EmailDomainCheck, { brandId: harborDigitalId() }, 'checking the email domain');
    expect(check.domain).toBe(domain);
    expect(check.checks.length).toBeGreaterThanOrEqual(4);
    expect(check.checks.filter((c) => !c.passed), 'every sending check passes').toEqual([]);
    const after = page.getByTestId(`brand-${HARBOR_DIGITAL}`);
    await after.getByTestId('brand-email-check').click({ timeout: WAIT });
    const list = after.getByTestId('brand-email-checks');
    await list.waitFor({ state: 'visible', timeout: WAIT });
    expect(await list.locator('li').count()).toBe(check.checks.length);
  });
});

describe('another Account cannot reach my Brand', () => {
  it("Kestrel's Owner is told not found setting Harbor's Brand's Payment account, logo or email domain, or checking its email domain; nothing changes", async () => {
    const id = await spare();
    const pay = await readyAccount();
    await done(owner(), B.PaymentAccountSet, { brandId: id, paymentAccountId: pay }, 'Lantern sells through it');
    const theirs = await readyAccount(KESTREL);
    const domain = `mail-${tag()}.kestrel.example`;
    publishSending(domain);
    const before = await brand(id);
    const tried = {
      payment: code(await call(kestrel(), B.PaymentAccountSet, { brandId: id, paymentAccountId: theirs })),
      logo: code(await call(kestrel(), B.BrandUpdate, { id, logo: { contentType: 'image/png', contentBase64: b64(png(3, 3)) } })),
      email: code(await call(kestrel(), B.EmailDomainSet, { brandId: id, domain })),
      check: code(await call(kestrel(), B.EmailDomainCheck, { brandId: id })),
    };
    expect(tried).toEqual({ payment: 'not_found', logo: 'not_found', email: 'not_found', check: 'not_found' });
    expect(await brand(id)).toEqual(before);
  });

  it("Kestrel's Brand cannot sell through Harbor's Payment account, and Kestrel's list shows none of Harbor's Brands", async () => {
    const pay = await readyAccount();
    const theirs = await kestrelBrand();
    expect(code(await call(kestrel(), B.PaymentAccountSet, { brandId: theirs, paymentAccountId: pay }))).toBe('not_found');
    expect((await brand(theirs, kestrel())).paymentAccountId).not.toBe(pay);
    const ids = (await brandsOf(kestrel())).map((b) => b.id);
    expect(ids).not.toContain(harborDigitalId());
    expect(ids).not.toContain(await spare());
  });

  it("Kestrel's Owner asking for the look on Harbor Digital's host never gets Harbor Digital's Brand or its pictures", async () => {
    await done(owner(), B.BrandUpdate, { id: harborDigitalId(), logo: { contentType: 'image/png', contentBase64: b64(png(4, 4)) } }, 'Harbor Digital has a logo');
    const look = await call(kestrel(), B.ThemeGet, {});
    if (!look.ok) {
      expect(look.error.code, 'refused as not found').toBe('not_found');
      return;
    }
    const data = look.data as { brandId?: string; name: string };
    expect([data.brandId, data.name]).not.toContain(harborDigitalId());
    expect(data.name).not.toBe(HARBOR_DIGITAL);
  });

  it('a picture link with its token changed is not found', async () => {
    const url = (await brand(harborDigitalId())).logoUrl ?? (await done(owner(), B.BrandUpdate, { id: harborDigitalId(), logo: { contentType: 'image/png', contentBase64: b64(png(4, 4)) } }, 'a logo')).logoUrl;
    expect(url).not.toBeNull();
    const link = url ?? '';
    const last = link.at(-1) === 'A' ? 'B' : 'A';
    expect((await h.fetch(`${link.slice(0, -1)}${last}`, GET)).status).toBe(404);
  });

  it("an email domain Kestrel's Brand already sends from is refused for Harbor's Brand without naming who holds it, and both Brands keep theirs", async () => {
    const domain = `mail-${tag()}.shared.example`;
    publishSending(domain);
    const theirs = await kestrelBrand();
    const { verification } = await done(kestrel(), B.DomainAdd, { brandId: theirs, host: domain, purpose: 'email' }, 'Kestrel adding the domain for email');
    h.fakes.dns.publish([{ type: 'TXT', host: verification.name, value: verification.value }]);
    const set = await done(kestrel(), B.EmailDomainSet, { brandId: theirs, domain }, "Kestrel's Brand sends from the domain");
    expect(set.email.domain).toBe(domain);
    const id = await spare();
    const before = await brand(id);
    const message = refused(await call(owner(), B.EmailDomainSet, { brandId: id, domain }), 'invalid_input', 'Harbor taking the same domain', 'domain');
    expect(message).not.toMatch(/kestrel/i);
    expect((await brand(id)).email).toEqual(before.email);
    expect((await brand(theirs, kestrel())).email.domain).toBe(domain);
  });
});

describe('a Sub-account Admin, or a Role without the right, is refused', () => {
  it("Acme's Admin, in Acme, is refused choosing the Payment account, changing the logo and setting the email domain, on every surface", async () => {
    const id = harborDigitalId();
    const pay = await readyAccount();
    const domain = `mail-${tag()}.acme.example`;
    publishSending(domain);
    const before = await brand(id);
    const seen: Record<string, string> = {};
    for (const d of h.as('Acme Admin', { subAccount: 'Acme' }).drivers) {
      seen[`${d.surface} payment`] = code(await call(d, B.PaymentAccountSet, { brandId: id, paymentAccountId: pay }));
      seen[`${d.surface} logo`] = code(await call(d, B.BrandUpdate, { id, logo: { contentType: 'image/png', contentBase64: b64(png(5, 5)) } }));
      seen[`${d.surface} email`] = code(await call(d, B.EmailDomainSet, { brandId: id, domain }));
    }
    expect(Object.keys(seen).length).toBeGreaterThan(3);
    for (const [what, got] of Object.entries(seen)) expect(got, what).toBe('forbidden');
    expect(await brand(id)).toEqual(before);
  });

  it("Sam on a Role without manage-settings in Client plans is refused choosing a Brand's Payment account, on every surface", async () => {
    const id = await spare();
    const pay = await readyAccount();
    const before = (await brand(id)).paymentAccountId;
    await withoutRight('client-plans', 'manage-settings', async () => {
      for (const d of h.as('Sam', { subAccount: null }).drivers) expect(code(await call(d, B.PaymentAccountSet, { brandId: id, paymentAccountId: pay })), d.surface).toBe('forbidden');
    });
    expect((await brand(id)).paymentAccountId).toBe(before);
  });

  it("Sam on a Role without manage-settings in Brands is refused changing a Brand's logo or favicon and setting its email domain, on every surface", async () => {
    const id = await spare();
    const domain = `mail-${tag()}.sam.example`;
    publishSending(domain);
    const before = await brand(id);
    await withoutRight('brands', 'manage-settings', async () => {
      for (const d of h.as('Sam', { subAccount: null }).drivers) {
        expect(code(await call(d, B.BrandUpdate, { id, logo: { contentType: 'image/png', contentBase64: b64(png(5, 5)) } })), `${d.surface} logo`).toBe('forbidden');
        expect(code(await call(d, B.BrandUpdate, { id, favicon: { contentType: 'image/png', contentBase64: b64(png(5, 5)) } })), `${d.surface} favicon`).toBe('forbidden');
        expect(code(await call(d, B.EmailDomainSet, { brandId: id, domain })), `${d.surface} email`).toBe('forbidden');
      }
    });
    expect(await brand(id)).toEqual(before);
  });
});

describe("a Brand's Payment account", () => {
  it("a Sub-account's own ready Payment account cannot be chosen for a Brand", async () => {
    const id = await spare();
    const { account } = await done(h.as('Acme Admin', { subAccount: 'Acme' }).driver('rest'), P.AccountsConnect, { provider: P.FAKE_PROVIDER }, "Acme connects its own Payment account");
    await report(account.id);
    expect(account.subAccountId).toBe(h.world.subAccount('Acme').id);
    const before = (await brand(id)).paymentAccountId;
    expect(code(await call(owner(), B.PaymentAccountSet, { brandId: id, paymentAccountId: account.id }))).toBe('not_found');
    expect((await brand(id)).paymentAccountId).toBe(before);
  });

  it('a Payment account whose setup is not finished is refused, naming it, and the Brand keeps its own', async () => {
    const id = await spare();
    const unfinished = await connect({ ready: false });
    const before = (await brand(id)).paymentAccountId;
    const message = refused(await call(owner(), B.PaymentAccountSet, { brandId: id, paymentAccountId: unfinished.id }), 'invalid_input', 'an unfinished account', 'paymentAccountId');
    expect(message).toContain(unfinished.id);
    expect((await brand(id)).paymentAccountId).toBe(before);
  });

  it('a disconnected Payment account is refused, and the Brand keeps its own', async () => {
    const id = await spare();
    const gone = await readyAccount();
    await done(owner(), P.AccountsDisconnect, { id: gone }, 'disconnecting it');
    const before = (await brand(id)).paymentAccountId;
    refused(await call(owner(), B.PaymentAccountSet, { brandId: id, paymentAccountId: gone }), 'invalid_input', 'a disconnected account', 'paymentAccountId');
    expect((await brand(id)).paymentAccountId).toBe(before);
  });
});

describe('a logo or favicon that is not a picture', () => {
  it('a logo whose content type is not a picture (text/html) is refused at logo', async () => {
    const id = await spare();
    const outcome = await owner().call('brands.update', { id, logo: { contentType: 'text/html', contentBase64: b64('<html><script>alert(1)</script></html>') } });
    refused(outcome, 'invalid_input', 'an HTML logo', 'logo');
    expect((await brand(id)).logoUrl).toBeNull();
  });

  it('an SVG logo carrying script is refused, or served so no browser runs it on our origin: never as HTML, not sniffed, and downloaded rather than shown', async () => {
    const id = await spare();
    const svg = '<svg xmlns="http://www.w3.org/2000/svg" onload="alert(document.domain)"><script>alert(document.cookie)</script><rect width="10" height="10"/></svg>';
    const outcome = await call(owner(), B.BrandUpdate, { id, favicon: { contentType: 'image/svg+xml', contentBase64: b64(svg) } });
    if (!outcome.ok) {
      expect(outcome.error.code, 'refused as invalid').toBe('invalid_input');
      return;
    }
    const url = (outcome.data as { faviconUrl: string | null }).faviconUrl;
    expect(url).not.toBeNull();
    const served = await h.fetch(url ?? '', GET);
    expect(served.headers.get('content-type') ?? '').not.toMatch(/html/i);
    expect(served.headers.get('x-content-type-options')).toBe('nosniff');
    expect(served.headers.get('content-disposition') ?? '').toMatch(/^attachment/);
  });

  it('HTML bytes declared as a PNG are served as image/png and never sniffed as HTML', async () => {
    const id = await spare();
    const outcome = await call(owner(), B.BrandUpdate, { id, logo: { contentType: 'image/png', contentBase64: b64('<!doctype html><html><body><script>alert(document.domain)</script></body></html>') } });
    if (!outcome.ok) {
      expect(outcome.error.code, 'refused as invalid').toBe('invalid_input');
      return;
    }
    const url = (outcome.data as { logoUrl: string | null }).logoUrl;
    const served = await h.fetch(url ?? '', GET);
    expect(served.headers.get('content-type')).toBe('image/png');
    expect(served.headers.get('x-content-type-options')).toBe('nosniff');
  });

  it('a logo far larger than the page allows (20 MB) is refused at logo', async () => {
    const id = await spare();
    const huge = Buffer.concat([png(2, 2), Buffer.alloc(20 * 1024 * 1024, 7)]);
    const outcome = await owner().call('brands.update', { id, logo: { contentType: 'image/png', contentBase64: huge.toString('base64') } });
    expect(code(outcome), 'a 20 MB logo').toBe('invalid_input');
  }, 120_000);
});
