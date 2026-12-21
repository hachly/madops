// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { mkdirSync, readdirSync, statSync } from 'node:fs';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { currencyDisplay } from '@mados/shared/money';
import { dialablePhone, displayPhone, normalisePhone } from '@mados/shared/phone';
import type { Page } from '@playwright/test';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import type { Harness, Outcome } from '../src/index.ts';
import { BRAND, OWNER, bootPayments, ok, rest } from './attack-payments.ts';

const ADMIN = 'Acme Admin';
const LONG = 120_000;
const SCREENS = 15 * 60_000;

let h: Harness;
let acme: string;

beforeAll(async () => {
  h = await bootPayments();
  acme = h.world.subAccount('Acme').id;
  ok(
    await rest(h, OWNER, null).call('clients.update', {
      id: acme,
      country: 'GE',
      timeZone: 'Asia/Tbilisi',
      address: { lines: ['12 Rustaveli Avenue'], city: 'Tbilisi', postalCode: '0108', country: 'GE' },
      phone: '+995322123456',
    }),
    'making Acme a business in Tbilisi',
  );
  const lari = await h.pools.admin.query("UPDATE client_settings SET currency = 'GEL' WHERE sub_account_id = $1", [acme]);
  if (lari.rowCount !== 1) throw new Error(`putting Acme in lari changed ${lari.rowCount} settings rows, not one`);
}, 10 * 60_000);
afterAll(async () => {
  await h?.close();
});

const refusal = (outcome: Outcome) => (outcome.ok ? null : { code: outcome.error.code, path: outcome.error.fields?.[0]?.path ?? null, message: outcome.error.message });

describe("a business's profile outside the US", () => {
  it('keeps its country, currency and time zone, with an address that has no region and a four-digit postal code', async () => {
    const got = ok<{ country: string; currency: string; timeZone: string; address: { region?: string | null; postalCode: string | null; city: string } | null; phone: string | null }>(
      await rest(h, OWNER, null).call('clients.get', { id: acme }),
      'reading Acme',
    );
    expect({ country: got.country, currency: got.currency, timeZone: got.timeZone, city: got.address?.city, region: got.address?.region ?? null, postalCode: got.address?.postalCode, phone: got.phone }).toEqual({
      country: 'GE',
      currency: 'GEL',
      timeZone: 'Asia/Tbilisi',
      city: 'Tbilisi',
      region: null,
      postalCode: '0108',
      phone: '+995322123456',
    });
  }, LONG);

  it('keeps the currency it was made with once it has a price: neither its own Admin nor the Account changes it', async () => {
    ok(await rest(h, OWNER, 'Acme').call('payments.products.create', { name: 'Check-up', prices: [{ amount: { amountMicros: 80_000_000, currency: 'GEL' } }] }), 'a price in lari');
    const admin = refusal(await rest(h, ADMIN, 'Acme').call('clients.update', { id: acme, currency: 'EUR' }));
    const account = refusal(await rest(h, OWNER, null).call('clients.update', { id: acme, currency: 'EUR' }));
    const after = ok<{ currency: string }>(await rest(h, ADMIN, 'Acme').call('clients.get', { id: acme }), 'reading Acme again');
    expect({ admin: admin?.code, account: account?.code, after: after.currency }).toEqual({ admin: 'invalid_input', account: 'invalid_input', after: 'GEL' });
  }, LONG);
});

describe('prices and tax in a currency other than the dollar', () => {
  it("prices a line given without a currency in the business's own, with VAT inside the price, and prints a line in Cyrillic, Georgian and Armenian in fonts that draw them", async () => {
    const owner = rest(h, OWNER, 'Acme');
    const vat = ok<{ id: string }>(await owner.call('payments.taxes.create', { label: 'VAT', rateBps: 1800, region: { country: 'GE' } }), 'adding VAT at 18%');
    ok(await owner.call('payments.settings.update', { pricesIncludeTax: true }), 'prices include tax');
    const who = ok<{ id: string }>(await owner.call('contacts.create', { firstName: 'Nino', lastName: 'Beridze', email: 'nino@baysidedental.example' }), 'adding a Contact');
    const draft = ok<{ id: string; currency: string; total: { amountMicros: number; currency: string }; tax: { amountMicros: number } }>(
      await owner.call('payments.invoices.create', { contactId: who.id, lines: [{ description: 'Профессиональная чистка · კბილის გაწმენდა · Ատամների մաքրում', unitAmount: { amountMicros: 118_000_000 }, quantity: 1, taxRateId: vat.id }] }),
      'drafting an invoice',
    );
    const pdf = ok<{ pdfBase64: string }>(await owner.call('payments.invoices.pdf', { id: draft.id }), 'printing it');
    const bytes = Buffer.from(pdf.pdfBase64, 'base64').toString('latin1');
    expect({ currency: draft.currency, total: draft.total, tax: draft.tax.amountMicros, cyrillic: /\+NotoSans-/.test(bytes), georgian: /\+NotoSansGeorgian-/.test(bytes), armenian: /\+NotoSansArmenian-/.test(bytes) }).toEqual({
      currency: 'GEL',
      total: { amountMicros: 118_000_000, currency: 'GEL' },
      tax: 18_000_000,
      cyrillic: true,
      georgian: true,
      armenian: true,
    });
  }, LONG);

  it('writes a currency with its own sign where a language would write only its code, and keeps a shared sign as a code', () => {
    const shown = (locale: string, currency: string) => new Intl.NumberFormat(locale, { style: 'currency', currency, currencyDisplay: currencyDisplay(locale, currency) }).format(118).replace(/\s/g, ' ');
    expect({ gel: shown('en', 'GEL'), enGB: shown('en-GB', 'GEL'), usd: shown('en', 'USD'), cad: shown('en', 'CAD'), sgd: shown('en', 'SGD'), sek: shown('en', 'SEK') }).toEqual({
      gel: '₾118.00',
      enGB: '₾118.00',
      usd: '$118.00',
      cad: 'CA$118.00',
      sgd: 'SGD 118.00',
      sek: 'SEK 118.00',
    });
  });
});

describe('phone numbers in the business’s country', () => {
  it('reads a Contact’s local mobile number, written as people there write it, in its country', async () => {
    const who = ok<{ id: string }>(await rest(h, OWNER, 'Acme').call('contacts.create', { firstName: 'Giorgi', phone: '599 12 34 56' }), 'adding a Contact with a local number');
    const got = ok<{ phone: string | null }>(await rest(h, OWNER, 'Acme').call('contacts.get', { id: who.id }), 'reading the Contact');
    expect({ stored: got.phone, national: displayPhone('+995599123456', 'GE'), dialable: dialablePhone('0322 12 34 56', 'GE'), fromAbroad: normalisePhone('00995 599 123 456', 'US') }).toEqual({
      stored: '+995599123456',
      national: '599 12 34 56',
      dialable: '+995322123456',
      fromAbroad: '+995599123456',
    });
  }, LONG);
});

describe('taking payments where Stripe does not open accounts', () => {
  it("lists the business's country, and the provider that opens no accounts there as not serving it", async () => {
    const listed = ok<{ country: string | null; providers: { id: string; servesCountry: boolean | null; countries: string[] | null }[] }>(await rest(h, OWNER, 'Acme').call('payments.providers.list', {}), 'listing providers');
    const b = listed.providers.find((p) => p.id === 'fake-b');
    const fake = listed.providers.find((p) => p.id === 'fake');
    expect({ country: listed.country, fake: fake?.servesCountry, b: b?.servesCountry, bListsGeorgia: b?.countries?.includes('GE'), bListsUs: b?.countries?.includes('US') }).toEqual({
      country: 'GE',
      fake: true,
      b: false,
      bListsGeorgia: false,
      bListsUs: true,
    });
  }, LONG);

  it('refuses to open an account there with that provider before any onboarding, saying what the business can do instead, and opens nothing', async () => {
    const owner = rest(h, OWNER, 'Acme');
    const before = ok<{ accounts: { id: string }[] }>(await owner.call('payments.accounts.list', {}), 'listing accounts').accounts.length;
    const refused = refusal(await owner.call('payments.accounts.connect', { provider: 'fake-b' }));
    const after = ok<{ accounts: { id: string }[] }>(await owner.call('payments.accounts.list', {}), 'listing accounts again').accounts.length;
    expect({ code: refused?.code, path: refused?.path, after: after - before }).toEqual({ code: 'invalid_input', path: 'provider', after: 0 });
    expect(refused?.message).toContain('does not open accounts for businesses in Georgia (GE)');
    expect(refused?.message).toContain('payments.manual-methods.update');
  }, LONG);

  it('opens one for an owner whose business is registered in a country the provider serves', async () => {
    const opened = ok<{ onboardingUrl: string }>(await rest(h, OWNER, 'Acme').call('payments.accounts.connect', { provider: 'fake-b', country: 'US' }), 'connecting as a US business');
    expect(opened.onboardingUrl).toContain('/onboarding/');
  }, LONG);

  it('refuses a country it does not serve, named at Account scope, at its own field', async () => {
    const refused = refusal(await rest(h, OWNER, null).call('payments.accounts.connect', { provider: 'fake-b', country: 'GE' }));
    expect({ code: refused?.code, path: refused?.path }).toEqual({ code: 'invalid_input', path: 'country' });
  }, LONG);

  it('takes an invoice in its own currency paid by bank transfer, with no Payment account, by hand', async () => {
    const made = ok<{ id: string; currency: string }>(
      await rest(h, OWNER, null).call('clients.create', { name: 'Vake Family Dental', timeZone: 'Asia/Tbilisi', country: 'GE', currency: 'GEL' }),
      'making a business in lari',
    );
    const owner = (await h.signedIn(h.world.user(OWNER).email, { subAccountId: made.id })).driver('rest');
    ok(await owner.call('payments.manual-methods.update', { methods: [{ method: 'bank-transfer', on: true, instructions: 'Bank of Georgia, GE00BG0000000000000000, with the invoice number as the reference.' }] }), 'switching on bank transfer');
    const who = ok<{ id: string }>(await owner.call('contacts.create', { firstName: 'Tamar', email: 'tamar@baysidedental.example' }), 'adding a Contact');
    const draft = ok<{ id: string }>(await owner.call('payments.invoices.create', { contactId: who.id, lines: [{ description: 'Consultation', unitAmount: { amountMicros: 80_000_000 }, quantity: 1 }] }), 'drafting an invoice');
    const paid = ok<{ invoice: { status: string; currency: string; amountDue: { amountMicros: number } } }>(
      await owner.call('payments.invoices.record-payment', { id: draft.id, amount: { amountMicros: 80_000_000, currency: 'GEL' }, method: 'bank-transfer', note: 'Arrived at the bank' }),
      'recording the transfer',
    );
    expect({ made: made.currency, status: paid.invoice.status, currency: paid.invoice.currency, due: paid.invoice.amountDue.amountMicros }).toEqual({ made: 'GEL', status: 'paid', currency: 'GEL', due: 0 });
  }, LONG);
});

describe('the screens of a business outside the US', () => {
  const SIZES = [
    ['1440', { width: 1440, height: 900 }],
    ['390', { width: 390, height: 844 }],
  ] as const;

  function shotDir(): string {
    const logs = fileURLToPath(new URL('../../.check/logs/', import.meta.url));
    let newest = '';
    let at = 0;
    try {
      for (const name of readdirSync(logs)) {
        const s = statSync(join(logs, name));
        if (s.isDirectory() && s.mtimeMs > at) {
          at = s.mtimeMs;
          newest = name;
        }
      }
    } catch {
    }
    const dir = join(logs, newest, 'business-abroad');
    mkdirSync(dir, { recursive: true });
    return dir;
  }

  async function screens(name: string, open: { as?: string; subAccount?: string | null; host?: string }, url: string, ready: string, hooks: { before?: (page: Page) => Promise<void>; after?: (page: Page) => Promise<void> } = {}): Promise<string> {
    const browser = await h.browser();
    let words = '';
    for (const theme of ['light', 'dark'] as const) {
      for (const [label, size] of SIZES) {
        const page = await browser.page(open);
        try {
          await page.setViewportSize(size);
          await page.addInitScript({ content: `localStorage.setItem('madops.preferences', JSON.stringify({ theme: ${JSON.stringify(theme)}, timeZone: 'Asia/Tbilisi' }))` });
          if (hooks.before) await hooks.before(page);
          await page.goto(url);
          await page.locator(ready).first().waitFor({ state: 'visible', timeout: 30_000 });
          if (hooks.after) await hooks.after(page);
          await page.waitForTimeout(300);
          words = await page.locator('body').innerText();
          await page.screenshot({ path: join(shotDir(), `${name}-${label}-${theme}.png`), fullPage: true }).catch(() => undefined);
        } finally {
          await page.context().close();
        }
      }
    }
    return words;
  }

  const noProviderServes = async (page: Page): Promise<void> => {
    await page.route(/\/api\/payments\/providers\/list/, async (route) => {
      const response = await route.fetch();
      const body = (await response.json()) as { data?: { providers?: { servesCountry: boolean | null }[] } };
      for (const p of body.data?.providers ?? []) p.servesCountry = false;
      await route.fulfill({ response, json: body });
    });
  };

  it('says in Settings › Payments that no provider serves the country, pointing to bank transfer and cash, and which provider does not on its row', async () => {
    const unserved = await screens('payments-unserved', { as: OWNER, subAccount: 'Acme' }, `/s/${acme}/settings/payment-accounts`, '[data-testid="payments-unserved"]', { before: noProviderServes });
    const row = await screens('payments-providers', { as: OWNER, subAccount: 'Acme' }, `/s/${acme}/settings/payment-accounts`, '[data-testid="payment-provider-fake-b"]');
    expect({ notice: unserved.includes("Card payments aren't available in Georgia"), action: unserved.includes('Set up bank transfer and cash'), row: row.includes('Not in Georgia') }).toEqual({
      notice: true,
      action: true,
      row: true,
    });
  }, SCREENS);

  it("asks in the connect dialog for a country the provider serves, and connects nothing in the business's own", async () => {
    const browser = await h.browser();
    const seen: { warned: boolean; blocked: boolean }[] = [];
    for (const theme of ['light', 'dark'] as const) {
      const page = await browser.page({ as: OWNER, subAccount: 'Acme' });
      try {
        await page.addInitScript({ content: `localStorage.setItem('madops.preferences', JSON.stringify({ theme: ${JSON.stringify(theme)}, timeZone: 'Asia/Tbilisi' }))` });
        await page.goto(`/s/${acme}/settings/payment-accounts`);
        await page.getByTestId('connect-provider-fake-b').click({ timeout: 30_000 });
        await page.getByTestId('connect-not-in-country').waitFor({ state: 'visible', timeout: 30_000 });
        for (const [label, size] of SIZES) {
          await page.setViewportSize(size);
          await page.waitForTimeout(300);
          await page.screenshot({ path: join(shotDir(), `payments-connect-dialog-${label}-${theme}.png`) }).catch(() => undefined);
        }
        seen.push({ warned: (await page.getByTestId('connect-not-in-country').innerText()).includes('Georgia'), blocked: await page.getByTestId('connect-submit').isDisabled() });
      } finally {
        await page.context().close();
      }
    }
    expect(seen).toEqual([
      { warned: true, blocked: true },
      { warned: true, blocked: true },
    ]);
  }, SCREENS);

  it('shows the currency in the Business profile and on the agency client page, saying it changes only until the business has prices, invoices or payments, chooses it when a Sub-account is made, and offers bank transfer on a new invoice with no Payment account', async () => {
    const profile = await screens('business-profile', { as: OWNER, subAccount: 'Acme' }, `/s/${acme}/settings/business-profile`, '[data-testid="profile-currency"]');
    const client = await screens('agency-client', { as: OWNER, subAccount: null }, `/agency/clients/${acme}`, '[data-testid="client-currency"]');
    await screens('agency-create', { as: OWNER, subAccount: null }, '/agency/clients?create=1', '[data-testid="start-none"]', {
      after: async (page) => {
        await page.getByTestId('start-none').click();
        await page.getByTestId('client-currency').waitFor({ state: 'visible', timeout: 30_000 });
      },
    });
    const cedar = h.world.subAccount('Cedar').id;
    const invoice = await screens('invoice-no-account', { as: OWNER, subAccount: 'Cedar' }, `/s/${cedar}/payments/invoices/new`, '[data-testid="invoice-no-account"]');
    expect({
      profile: profile.includes('Georgian Lari') && profile.includes('Locked once there are prices, invoices or payments'),
      client: client.includes('Georgian Lari') && client.includes('Locked once there are prices, invoices or payments'),
      manual: invoice.includes('Set up bank transfer or cash'),
    }).toEqual({ profile: true, client: true, manual: true });
  }, SCREENS);

  it("shows an invoice to pay in the business's currency, with its sign, and how to pay by bank transfer", async () => {
    const owner = rest(h, OWNER, 'Acme');
    const host = h.world.brand(BRAND).host;
    ok(await owner.call('payments.manual-methods.update', { methods: [{ method: 'bank-transfer', on: true, instructions: 'Bank of Georgia, GE29BG7894545082100008, with the invoice number as the reference.' }] }), 'switching on bank transfer');
    const who = ok<{ id: string }>(await owner.call('contacts.create', { firstName: 'Ana', lastName: 'Kapanadze', email: 'ana.k@baysidedental.example' }), 'adding a Contact');
    const draft = ok<{ id: string }>(await owner.call('payments.invoices.create', { contactId: who.id, lines: [{ description: 'Teeth cleaning', unitAmount: { amountMicros: 120_000_000 }, quantity: 1 }] }), 'drafting an invoice');
    const sent = ok<{ invoices: { invoice: { payUrl: string } }[] }>(await owner.call('payments.invoices.send', { ids: [draft.id], channels: [] }), 'marking it sent');
    const payUrl = sent.invoices[0]?.invoice.payUrl ?? '';
    const words = await screens('invoice-pay', { host }, `https://${host}${new URL(payUrl).pathname}`, '[data-testid="invoice-pay"]');
    expect({ sign: words.includes('₾120.00'), bank: words.includes('Pay by bank transfer') }).toEqual({ sign: true, bank: true });
  }, SCREENS);
});
