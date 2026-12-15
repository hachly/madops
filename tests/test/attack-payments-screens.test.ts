// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { Locator, Page } from '@playwright/test';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import { acceptanceTemplate } from '../src/acceptance/index.ts';
import type { Harness } from '../src/index.ts';
import { OWNER, ok, rest, usd, type Invoice, type Payment, type Product } from './attack-payments.ts';
import { bootLifecycle, payInvoice, person, sendInvoice } from './attack-payments-lifecycle.ts';

const LONG = 5 * 60_000;
const WAIT = 30_000;
const ADMIN = 'Acme Admin';

let h: Harness;
let kingsmead: string;

beforeAll(async () => {
  h = await bootLifecycle({ template: await acceptanceTemplate() });
  kingsmead = ok<{ id: string }>(await rest(h, OWNER, null).call('clients.create', { name: 'Kingsmead Dental', timeZone: 'Europe/London', country: 'GB', currency: 'GBP' }), 'making Kingsmead Dental').id;
}, 10 * 60_000);
afterAll(async () => {
  await h?.close();
});

const owner = () => rest(h);

async function acmePage(type: string): Promise<Page> {
  const browser = await h.browser();
  const page = await browser.page({ as: ADMIN, subAccount: 'Acme' });
  await page.setViewportSize({ width: 1440, height: 900 });
  await page.goto(browser.path('Acme', `payments?type=${type}`));
  return page;
}

async function kingsmeadPage(type: string): Promise<Page> {
  const browser = await h.browser();
  const page = await browser.page({ as: OWNER, subAccount: null });
  await page.setViewportSize({ width: 1440, height: 900 });
  await page.addInitScript({
    content: `(() => {
      const saved = JSON.parse(window.sessionStorage.getItem('madops.session') || 'null');
      if (saved && !saved.subAccounts.some((x) => x.id === ${JSON.stringify(kingsmead)})) {
        saved.subAccounts.push({ id: ${JSON.stringify(kingsmead)}, name: 'Kingsmead Dental' });
        window.sessionStorage.setItem('madops.session', JSON.stringify(saved));
      }
    })();`,
  });
  await page.goto(`/s/${kingsmead}/${type}`);
  return page;
}

const textOf = async (locator: Locator) => ((await locator.textContent({ timeout: WAIT })) ?? '').replace(/\s+/g, ' ').trim();

async function openInvoice(page: Page, invoice: Invoice): Promise<void> {
  await page.getByTestId(`invoice-row-${invoice.number}`).click({ timeout: WAIT });
  await page.getByTestId('invoice-editor').waitFor({ state: 'visible', timeout: WAIT });
}

describe('an invoice already paid', () => {
  it("regression: the preview's \"Amount due\" is what is still due, as the form beside it says", async () => {
    const who = await person(h, 'Marcus', 'Featherstone');
    const { invoice } = await payInvoice(h, await sendInvoice(h, who, [['Dental check-up and clean', 120]]));
    const page = await acmePage('invoices');
    await openInvoice(page, invoice);
    const form = page.getByTestId('invoice-due-amount');
    await expect.poll(() => textOf(form), { timeout: WAIT }).toMatch(/0\.00/);
    const shown = { form: await textOf(form), preview: await textOf(page.getByTestId('preview-total')) };
    expect(shown.preview, JSON.stringify(shown)).toBe(shown.form);
  }, LONG);

  it('regression: Record payment opened again after a part payment starts at what is left, not the amount typed before', async () => {
    const who = await person(h, 'Priscilla', 'Okwuosa');
    const invoice = await sendInvoice(h, who, [['Orthodontic retainer', 300]], { allowPartial: true });
    const page = await acmePage('invoices');
    await openInvoice(page, invoice);
    const open = async () => {
      await page.getByTestId('invoice-more').click({ timeout: WAIT });
      await page.getByTestId('invoice-record-payment').click({ timeout: WAIT });
      await page.getByTestId('payment-dialog').waitFor({ state: 'visible', timeout: WAIT });
    };
    await open();
    const amount = page.locator('#payment-amount');
    expect(Number(await amount.inputValue())).toBe(300);
    await amount.fill('100');
    await page.getByTestId('payment-submit').click();
    await page.getByTestId('payment-dialog').waitFor({ state: 'hidden', timeout: WAIT });
    await expect.poll(() => textOf(page.getByTestId('invoice-due-amount')), { timeout: WAIT }).toMatch(/200\.00/);
    await open();
    expect(Number(await amount.inputValue()), 'the amount Record payment starts with, 200 USD still being due').toBe(200);
  }, LONG);
});

describe('voiding an invoice', () => {
  it('regression: asks first: Void opens a question, closing it leaves the invoice sent, and only its confirm voids it', async () => {
    const who = await person(h, 'Winifred', 'Achterberg');
    const invoice = await sendInvoice(h, who, [['Fluoride treatment', 55]]);
    const page = await acmePage('invoices');
    await openInvoice(page, invoice);
    const statusNow = async () => ok<{ invoice: Invoice }>(await owner().call('payments.invoices.pdf', { id: invoice.id }), 'reading the invoice').invoice.status;
    await page.getByTestId('invoice-more').click({ timeout: WAIT });
    await page.getByTestId('invoice-void').click({ timeout: WAIT });
    const box = page.getByTestId('invoice-void-dialog');
    await box.waitFor({ state: 'visible', timeout: WAIT });
    await page.waitForTimeout(1_000);
    const whileAsked = await statusNow();
    await page.keyboard.press('Escape');
    await box.waitFor({ state: 'hidden', timeout: WAIT });
    const afterClosing = await statusNow();
    await page.getByTestId('invoice-more').click({ timeout: WAIT });
    await page.getByTestId('invoice-void').click({ timeout: WAIT });
    await page.getByTestId('invoice-void-dialog-confirm').click({ timeout: WAIT });
    await expect.poll(statusNow, { timeout: WAIT }).toBe('void');
    expect({ whileAsked, afterClosing }).toEqual({ whileAsked: 'sent', afterClosing: 'sent' });
  }, LONG);
});

describe('the transactions list', () => {
  it('regression: offers no Refund on the row of a payment refunded in full, and still offers it on one that is not', async () => {
    const refunded = await payInvoice(h, await sendInvoice(h, await person(h, 'Gwendolyn', 'Hartley'), [['Teeth whitening', 90]]));
    const kept: { payment: Payment } = await payInvoice(h, await sendInvoice(h, await person(h, 'Rupert', 'Anyanwu'), [['Night guard', 140]]));
    ok(await owner().call('payments.refunds.create', { paymentId: refunded.payment.id }), 'refunding the whitening in full');
    const page = await acmePage('transactions');
    await page.getByTestId(`refund-${kept.payment.id}`).waitFor({ state: 'visible', timeout: WAIT });
    expect(await page.getByTestId(`refund-${refunded.payment.id}`).count(), 'Refund buttons on the payment refunded in full').toBe(0);
  }, LONG);
});

describe('the product page', () => {
  it('regression: saving a new name leaves a price charged every 3 months as it was: the same price, still every 3 months', async () => {
    const made = ok<Product>(await owner().call('payments.products.create', { name: 'Quarterly hygiene visit', prices: [{ amount: usd(95), recurring: { interval: 'month', every: 3 } }] }), 'adding the product');
    const page = await acmePage(`products`);
    await page.goto((await h.browser()).path('Acme', `payments/products/${made.id}`));
    await page.getByTestId('product-page').waitFor({ state: 'visible', timeout: WAIT });
    await expect.poll(() => page.getByTestId('product-name').inputValue(), { timeout: WAIT }).toBe('Quarterly hygiene visit');
    await page.getByTestId('product-name').fill('Quarterly hygiene appointment');
    await page.getByTestId('product-submit').click();
    await expect.poll(async () => ok<Product>(await owner().call('payments.products.get', { id: made.id }), 'reading the product').name, { timeout: WAIT }).toBe('Quarterly hygiene appointment');
    const after = ok<Product>(await owner().call('payments.products.get', { id: made.id }), 'reading the product back');
    const selling = after.prices.filter((p) => p.active).map((p) => ({ id: p.id, amount: p.amount.amountMicros / 1e6, recurring: p.recurring }));
    expect(JSON.stringify({ name: after.name, selling })).toBe(JSON.stringify({ name: 'Quarterly hygiene appointment', selling: [{ id: made.prices[0]?.id, amount: 95, recurring: { interval: 'month', every: 3 } }] }));
  }, LONG);
});

describe('the coupon dialog', () => {
  const coupons = async () => ok<{ coupons: { code: string; percentOffBps: number | null; endsAt: string | null }[] }>(await owner().call('payments.coupons.list', { limit: 200 }), 'listing coupons').coupons;
  async function dialog(): Promise<{ page: Page; box: Locator }> {
    const page = await acmePage('coupons');
    await page.getByTestId('new-coupons').click({ timeout: WAIT });
    const box = page.getByTestId('coupon-dialog');
    await box.waitFor({ state: 'visible', timeout: WAIT });
    return { page, box };
  }

  it('regression: "1,000" typed as the percentage makes no coupon of 1% off: it is refused in the dialog, as 1,000 is no percentage', async () => {
    const { page, box } = await dialog();
    await page.getByTestId('coupon-code').fill('SPRINGCLEAN');
    await page.getByTestId('coupon-percent').fill('1,000');
    const submit = page.getByTestId('coupon-submit');
    if (await submit.isEnabled()) await submit.click();
    await page.waitForTimeout(3_000);
    const made = (await coupons()).find((c) => c.code === 'SPRINGCLEAN');
    expect(JSON.stringify({ made: made ? `a coupon of ${(made.percentOffBps ?? 0) / 100}% off` : null, dialogStillOpen: await box.isVisible() })).toBe(JSON.stringify({ made: null, dialogStillOpen: true }));
  }, LONG);

  it('regression: a coupon ending on 30 June is still good on 30 June: it ends at the end of that day, not its first minute', async () => {
    const { page, box } = await dialog();
    await page.getByTestId('coupon-code').fill('MIDYEAR10');
    await page.getByTestId('coupon-percent').fill('10');
    await page.locator('#coupon-ends').fill('2027-06-30');
    await page.getByTestId('coupon-submit').click();
    await box.waitFor({ state: 'hidden', timeout: WAIT });
    const made = (await coupons()).find((c) => c.code === 'MIDYEAR10');
    expect(Date.parse(made?.endsAt ?? '') > Date.parse('2027-06-30T12:00:00Z'), `it ends at ${made?.endsAt}`).toBe(true);
  }, LONG);
});

describe('a Sub-account kept in pounds', () => {
  const signIn = async (box: Locator) => textOf(box.locator('span[aria-hidden]').filter({ hasText: /[$£€]|USD|GBP/ }).first());

  it('regression: Kingsmead Dental is kept in pounds', async () => {
    const read = ok<{ currency: string }>(await rest(h, OWNER, null).call('clients.get', { id: kingsmead }), 'reading Kingsmead Dental');
    expect(read.currency).toBe('GBP');
  });

  it('regression: a gift card issued from its dialog is in pounds, and the dialog shows the pound sign', async () => {
    const page = await kingsmeadPage('payments?type=gift-cards');
    await page.getByTestId('new-gift-cards').click({ timeout: WAIT });
    const box = page.getByTestId('gift-card-dialog');
    await box.waitFor({ state: 'visible', timeout: WAIT });
    const sign = await signIn(box);
    await page.locator('#gift-amount').fill('25');
    await page.getByTestId('gift-card-submit').click();
    await page.getByTestId('gift-card-code').waitFor({ state: 'visible', timeout: WAIT });
    const { rows } = await h.pools.admin.query<{ currency: string }>('SELECT currency FROM payments.gift_cards WHERE sub_account_id = $1', [kingsmead]);
    expect(JSON.stringify({ sign, issuedIn: rows.map((r) => r.currency) })).toBe(JSON.stringify({ sign: '£', issuedIn: ['GBP'] }));
  }, LONG);

  it('regression: a coupon for an amount off shows the pound sign', async () => {
    const page = await kingsmeadPage('payments?type=coupons');
    await page.getByTestId('new-coupons').click({ timeout: WAIT });
    const box = page.getByTestId('coupon-dialog');
    await box.waitFor({ state: 'visible', timeout: WAIT });
    await page.locator('#coupon-kind').click();
    await page.getByRole('option').nth(1).click({ timeout: WAIT });
    await page.locator('#coupon-amount').waitFor({ state: 'visible', timeout: WAIT });
    expect(await signIn(box)).toBe('£');
  }, LONG);

  it("regression: a new product's price field is in pounds", async () => {
    const page = await kingsmeadPage('payments/products/new');
    const box = page.getByTestId('product-page');
    await box.waitFor({ state: 'visible', timeout: WAIT });
    await page.locator('#price-amount-0').waitFor({ state: 'attached', timeout: WAIT });
    expect(await signIn(page.getByTestId('product-price-0'))).toBe('£');
  }, LONG);

  it('regression: a new estimate totals its lines in pounds', async () => {
    const page = await kingsmeadPage('payments/estimates/new');
    const box = page.getByTestId('estimate-editor');
    await box.waitFor({ state: 'visible', timeout: WAIT });
    await expect.poll(() => textOf(box.getByTestId('estimate-total')), { timeout: WAIT }).toMatch(/£/);
  }, LONG);

  it('regression: a new recurring invoice totals its lines in pounds', async () => {
    const page = await kingsmeadPage('payments?type=recurring');
    await page.getByTestId('new-recurring').click({ timeout: WAIT });
    const box = page.getByTestId('recurring-dialog');
    await box.waitFor({ state: 'visible', timeout: WAIT });
    const subtotal = box.getByTestId('lines-subtotal');
    await subtotal.waitFor({ state: 'visible', timeout: WAIT });
    await expect.poll(() => textOf(subtotal), { timeout: WAIT }).toMatch(/£/);
    expect(await textOf(subtotal)).not.toMatch(/\$/);
  }, LONG);
});
