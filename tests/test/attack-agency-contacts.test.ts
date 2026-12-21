// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { newId } from '@mados/shared';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import type { Driver, Outcome } from '../src/index.ts';
import type { BrowserPage } from '../src/browser.ts';
import { JUNIPER, KESTREL, OWNER, bootAccount, brandNamed, ok, plan, rest, sellThrough, type AccountHarness } from './attack-account.ts';

let h: AccountHarness;
const sub = (name: string): string => h.world.subAccount(name).id;
const why = (outcome: Outcome): string => (outcome.ok ? 'ok' : `${outcome.error.code}: ${outcome.error.message}`);

interface Details {
  id: string;
  name: string;
  contactName: string | null;
  email: string | null;
  phone: string | null;
  website: string | null;
}

interface Sent {
  method: string;
  tool: string;
  body: string;
}

interface Opened {
  page: BrowserPage;
  sent: Sent[];
  api: string;
}

const DANA = { contactName: 'Dana Whitfield', email: 'dana.whitfield@lakesidephysio.example', phone: '+14155550123', website: 'https://lakesidephysio.example' };

beforeAll(async () => {
  h = await bootAccount();
}, 10 * 60_000);
afterAll(async () => {
  await h?.drop();
});

function answered(body: Record<string, unknown>, field: string): string {
  const data = (typeof body['data'] === 'object' && body['data'] !== null ? body['data'] : body) as Record<string, unknown>;
  const value = data[field];
  return typeof value === 'string' ? value : '';
}

const named = async (name: string): Promise<number> => Number((await h.pools.admin.query<{ n: string }>('SELECT count(*)::text AS n FROM sub_accounts WHERE name = $1', [name])).rows[0]?.n ?? 0);
const changes = (sent: readonly Sent[]) => sent.filter((s) => s.method !== 'GET');
const bodiesOf = (sent: readonly Sent[], tool: string): Record<string, unknown>[] => changes(sent).filter((s) => s.tool === tool).map((s) => JSON.parse(s.body || '{}') as Record<string, unknown>);

async function words(page: BrowserPage, max = 800): Promise<string> {
  const said = await page.locator('body').innerText({ timeout: 3_000 }).catch(() => '');
  return said.replace(/\s+/g, ' ').trim().slice(0, max);
}

async function opened(path: string): Promise<Opened> {
  const browser = await h.browser();
  const page = await browser.page({ as: OWNER, subAccount: null });
  await page.setViewportSize({ width: 1440, height: 900 });
  const api = `${browser.origin}/api/`;
  const sent: Sent[] = [];
  page.on('request', (r) => {
    if (!r.url().startsWith(api)) return;
    sent.push({ method: r.method(), tool: new URL(r.url()).pathname.replace(/^\/api\//, '').split('/').join('.'), body: r.postData() ?? '' });
  });
  await page.goto(path);
  return { page, sent, api };
}

async function createDialog(): Promise<Opened> {
  const o = await opened('/agency/clients');
  await o.page.getByTestId('create-client-open').click({ timeout: 30_000 });
  await o.page.getByTestId('start-none').click({ timeout: 20_000 });
  await o.page.locator('#client-name').waitFor({ state: 'visible', timeout: 10_000 });
  return o;
}

async function submitted(o: Opened): Promise<{ status: number; body: Record<string, unknown> }> {
  const answered = o.page.waitForResponse((r) => r.url().startsWith(`${o.api}clients/create`) && r.request().method() !== 'GET', { timeout: 30_000 });
  await o.page.getByTestId('create-client-submit').click();
  const response = await answered.catch(() => null);
  expect(response, `the dialog sends clients.create; the page says: ${await words(o.page)}`).not.toBeNull();
  const body = ((await response?.json().catch(() => ({}))) ?? {}) as Record<string, unknown>;
  return { status: response?.status() ?? 0, body };
}

const rowOf = (page: BrowserPage, field: string) => page.locator('[data-slot="field-row"]', { has: page.locator(field) });

async function pick(page: BrowserPage, trigger: string, option: string | RegExp): Promise<void> {
  await page.locator(trigger).click();
  await page.getByRole('option', { name: option, exact: typeof option === 'string' }).click();
}

let made: Details | null = null;

describe('Create Sub-account, step two', () => {
  it("sends one clients.create with exactly the contact details typed, and clients.get answers them", async () => {
    const o = await createDialog();
    try {
      const name = 'Lakeside Physio';
      await o.page.locator('#client-contact-name').fill(DANA.contactName);
      await o.page.locator('#client-email').fill(DANA.email);
      await o.page.locator('#client-phone').fill(DANA.phone);
      await o.page.locator('#client-name').fill(name);
      await o.page.locator('#client-website').fill(DANA.website);
      const { status, body } = await submitted(o);
      expect(status, `created; the page says: ${await words(o.page)}`).toBe(200);
      const sentBodies = bodiesOf(o.sent, 'clients.create');
      expect(sentBodies.length, 'one clients.create').toBe(1);
      const input = sentBodies[0] ?? {};
      expect(input).toMatchObject({ name, ...DANA });
      expect(Object.keys(input).filter((k) => ['address', 'clientPlanId', 'snapshotId', 'starterId'].includes(k)), 'nothing typed is not sent').toEqual([]);
      const id = answered(body, 'id');
      const got = ok<Details>(await rest(h, OWNER).call('clients.get', { id }), 'the new client read back');
      expect({ contactName: got.contactName, email: got.email, phone: got.phone, website: got.website }).toEqual(DANA);
      made = got;
    } finally {
      await o.page.close();
    }
  }, 300_000);

  it('a malformed phone is shown at the phone field, and nothing is made', async () => {
    const o = await createDialog();
    try {
      const name = 'Harbourside Dental';
      await o.page.locator('#client-name').fill(name);
      await o.page.locator('#client-phone').fill('555-0123');
      const { status } = await submitted(o);
      expect(status, 'refused').toBe(400);
      const alert = rowOf(o.page, '#client-phone').getByRole('alert');
      const shown = await alert.waitFor({ state: 'visible', timeout: 10_000 }).then(() => true, () => false);
      expect(shown, `the phone field shows the refusal; the page says: ${await words(o.page)}`).toBe(true);
      expect(await alert.innerText(), 'the phone rule, at the phone field').toMatch(/international form/i);
      expect(await named(name), 'no Sub-account made').toBe(0);
    } finally {
      await o.page.close();
    }
  }, 300_000);

  it('a website that is not a web address is shown at the website field, and nothing is made', async () => {
    const o = await createDialog();
    try {
      const name = 'Elm Street Bakery';
      await o.page.locator('#client-name').fill(name);
      await o.page.locator('#client-website').fill('elm street bakery');
      const { status } = await submitted(o);
      expect(status, 'refused').toBe(400);
      const alert = rowOf(o.page, '#client-website').getByRole('alert');
      const shown = await alert.waitFor({ state: 'visible', timeout: 10_000 }).then(() => true, () => false);
      expect(shown, `the website field shows the refusal; the page says: ${await words(o.page)}`).toBe(true);
      expect(await alert.innerText()).toMatch(/web address/i);
      expect(await named(name), 'no Sub-account made').toBe(0);
    } finally {
      await o.page.close();
    }
  }, 300_000);

  it("an address with a street and no country is stopped at the country field before anything is sent; with its country and no city it goes to clients.create as given, in the country's currency, and clients.get answers it", async () => {
    const o = await createDialog();
    try {
      const name = 'Quayside Opticians';
      await o.page.locator('#client-name').fill(name);
      await o.page.locator('#client-street').fill('14 Quay Street');
      await o.page.getByTestId('create-client-submit').click();
      const countryAlert = rowOf(o.page, '#client-country').getByRole('alert');
      const stopped = await countryAlert.waitFor({ state: 'visible', timeout: 10_000 }).then(() => true, () => false);
      expect(stopped, `the country field asks for a country; the page says: ${await words(o.page)}`).toBe(true);
      expect(bodiesOf(o.sent, 'clients.create'), 'nothing sent while the country is missing').toEqual([]);
      await o.page.locator('#client-postal').fill('BS1 4DJ');
      await o.page.locator('#client-country').click();
      await o.page.keyboard.type('United Kingdom');
      await o.page.getByRole('option', { name: /United Kingdom/ }).first().click();
      const { status, body } = await submitted(o);
      expect(status, `created; the page says: ${await words(o.page)}`).toBe(200);
      const sent = bodiesOf(o.sent, 'clients.create').map((b) => [b['address'], b['country'], b['currency']]);
      expect(sent, "one clients.create with the address as given, its country and the country's currency").toEqual([[{ lines: ['14 Quay Street'], city: '', postalCode: 'BS1 4DJ', region: null, country: 'GB' }, 'GB', 'GBP']]);
      const got = ok<{ address: unknown; currency: string }>(await rest(h, OWNER).call('clients.get', { id: answered(body, 'id') }), 'the new client read back');
      expect({ address: got.address, currency: got.currency }).toMatchObject({ address: { lines: ['14 Quay Street'], city: '', postalCode: 'BS1 4DJ', country: 'GB' }, currency: 'GBP' });
    } finally {
      await o.page.close();
    }
  }, 300_000);

  it("a Client plan of a Brand with no Payment account is refused at the plan field, and no Sub-account is made", async () => {
    const brand = await brandNamed(rest(h), 'Bay');
    const coastal = ok<{ id: string; name: string }>(
      await rest(h, OWNER).call('client-plans.create', { brandId: brand.id, name: 'Coastal Care', price: { amountMicros: 59_000_000, currency: 'USD' }, interval: 'month' }),
      "a Client plan of 'Bay'",
    );
    const o = await createDialog();
    try {
      const name = 'Seaview Pilates';
      await o.page.locator('#client-name').fill(name);
      await pick(o.page, '#client-brand', 'Bay');
      await pick(o.page, '#client-plan', coastal.name);
      const { status } = await submitted(o);
      expect(status, 'refused').toBe(400);
      expect(bodiesOf(o.sent, 'clients.create').map((b) => b['clientPlanId'])).toEqual([coastal.id]);
      const alert = rowOf(o.page, '#client-plan').getByRole('alert');
      const shown = await alert.waitFor({ state: 'visible', timeout: 10_000 }).then(() => true, () => false);
      expect(shown, `the plan field shows the refusal; the page says: ${await words(o.page)}`).toBe(true);
      expect(await alert.innerText(), 'the refusal, at the plan field, says nothing was created').toMatch(/not created/i);
      expect(await o.page.getByTestId('create-client-payment').count(), 'no payment link').toBe(0);
      expect(await named(name), 'no Sub-account made').toBe(0);
    } finally {
      await o.page.close();
    }
  }, 300_000);

  it('a Client plan that starts shows the payment link clients.create answered, to copy or open', async () => {
    const harbor = await brandNamed(rest(h), 'Harbor Digital');
    await sellThrough(h, harbor.id);
    const family = await plan(h, harbor.id, ['contacts', 'conversations']);
    const familyName = ok<{ plans: { id: string; name: string }[] }>(await rest(h).call('client-plans.list', {}), 'the Client plans').plans.find((p) => p.id === family.id)?.name ?? '';
    const o = await createDialog();
    try {
      const name = 'Northgate Family Clinic';
      await o.page.locator('#client-name').fill(name);
      await pick(o.page, '#client-plan', familyName);
      const { status, body } = await submitted(o);
      expect(status, `created; the page says: ${await words(o.page)}`).toBe(200);
      const url = answered(body, 'paymentRequestUrl');
      expect(url, 'clients.create answered a payment link').toMatch(/^https:\/\//);
      const link = o.page.getByTestId('create-client-payment-link');
      await link.waitFor({ state: 'visible', timeout: 10_000 });
      expect(await link.inputValue()).toBe(url);
      expect(await o.page.getByTestId('create-client-payment-open').getAttribute('href')).toBe(url);
      expect(await named(name)).toBe(1);
    } finally {
      await o.page.close();
    }
  }, 300_000);
});

describe("a client's Contact card", () => {
  it('sends clients.update with the id and only the field changed, and an emptied field as null', async () => {
    const client = made ?? ok<Details>(await rest(h, OWNER).call('clients.create', { name: 'Lakeside Physio', timeZone: 'Europe/London', ...DANA }), 'a client with contact details');
    const o = await opened(`/agency/clients/${client.id}`);
    try {
      const card = o.page.getByTestId('client-contact');
      await card.waitFor({ state: 'visible', timeout: 30_000 });
      expect(await o.page.locator('#detail-phone').inputValue(), 'the card shows the phone held').toBe(DANA.phone);
      const save = async (what: string): Promise<void> => {
        const answered = o.page.waitForResponse((r) => r.url().startsWith(`${o.api}clients/update`) && r.request().method() !== 'GET', { timeout: 20_000 });
        await o.page.getByTestId('client-contact-save').click();
        expect((await answered.catch(() => null))?.status(), `${what}; the page says: ${await words(o.page)}`).toBe(200);
      };
      await o.page.locator('#detail-phone').fill('+14155550188');
      await save('the phone saved');
      await o.page.locator('#detail-email').fill('');
      await save('the email cleared');
      expect(bodiesOf(o.sent, 'clients.update'), 'each save sends the id and the one field changed').toEqual([
        { id: client.id, phone: '+14155550188' },
        { id: client.id, email: null },
      ]);
      const got = ok<Details>(await rest(h, OWNER).call('clients.get', { id: client.id }), 'the client read back');
      expect({ contactName: got.contactName, email: got.email, phone: got.phone, website: got.website }).toEqual({ ...DANA, phone: '+14155550188', email: null });
    } finally {
      await o.page.close();
    }
  }, 300_000);
});

describe('who reads and changes the contact details', () => {
  async function asNothing(d: Driver, what: string, tool: string, theirs: Record<string, unknown>, nothing: Record<string, unknown>): Promise<void> {
    const real = why(await d.call(tool, theirs));
    expect(real, `${what}: ${tool}`).toBe(why(await d.call(tool, nothing)));
    expect(real, `${what}: ${tool}`).toMatch(/^not_found/);
  }

  it("Acme's own Admin reads and changes Acme's, and finds Birch's exactly as an id that names nothing", async () => {
    const acme = rest(h, 'Acme Admin', 'Acme');
    ok(await acme.call('clients.get', { id: sub('Acme') }), "Acme's Admin reads Acme's details");
    ok(await acme.call('clients.update', { id: sub('Acme'), contactName: 'Priya Shah' }), "Acme's Admin sets Acme's contact name");
    await asNothing(acme, "Acme's Admin", 'clients.get', { id: sub('Birch') }, { id: newId() });
    await asNothing(acme, "Acme's Admin", 'clients.update', { id: sub('Birch'), contactName: 'Priya Shah' }, { id: newId(), contactName: 'Priya Shah' });
    const birch = ok<Details>(await rest(h, OWNER).call('clients.get', { id: sub('Birch') }), "Birch's details");
    expect(birch.contactName, "Birch's contact name is as it was").toBeNull();
  });

  it("the Owners of Juniper and Kestrel find Harbor's client exactly as an id that names nothing, and change nothing", async () => {
    const client = ok<Details>(await rest(h, OWNER).call('clients.create', { name: 'Riverside Vets', timeZone: 'Europe/London', ...DANA }), "Harbor's client with contact details");
    for (const [who, d] of [
      ['Juniper', rest(h, JUNIPER)],
      ['Kestrel', rest(h, KESTREL)],
    ] as const) {
      await asNothing(d, who, 'clients.get', { id: client.id }, { id: newId() });
      await asNothing(d, who, 'clients.update', { id: client.id, phone: '+14155550199', email: null }, { id: newId(), phone: '+14155550199', email: null });
      const listed = await d.call('clients.list', { limit: 100 });
      const ids = listed.ok ? (listed.data as { clients: { id: string }[] }).clients.map((c) => c.id) : [];
      expect(ids, `${who} lists none of Harbor's`).not.toContain(client.id);
    }
    const got = ok<Details>(await rest(h, OWNER).call('clients.get', { id: client.id }), "Harbor's client read back");
    expect({ contactName: got.contactName, email: got.email, phone: got.phone, website: got.website }).toEqual(DANA);
  });
});
