// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { Harness } from '../../tests/src/boot.ts';
import type { BrowserPage } from '../../tests/src/browser.ts';
import type { Driver, Outcome } from '../../tests/src/drivers.ts';
import type { Expect } from '../../tests/src/acceptance/types.ts';
import { ROLE_ACTIONS } from '../../packages/platform/tools/src/define-tool.ts';
import * as P from '../contracts/payments.ts';
import * as PL from '../contracts/platform.ts';
import type { In, Out } from '../contracts/shared.ts';
import { ACME_ADMIN, ACME_USER, HARBOR_DIGITAL, MONEY_MODULES, OWNER, signed, usd, type FakeEvent } from './money.ts';
import { cast, done, entries, poll, rest, userId, withRole, type Entry, ident } from './steps.ts';

export { P };

export type PaymentAccount = Out<typeof P.AccountsList>['accounts'][number];
export type Product = Out<typeof P.ProductCreate>;
export type Invoice = Out<typeof P.InvoiceCreate>;
export type Payment = Out<typeof P.CardCharge>;
export type Money = { amountMicros: number; currency: string };

export const ACCOUNT_TOOLS = ['payments.accounts.connect', 'payments.accounts.list', 'payments.events.receive'] as const;
export const INVOICE_TOOLS = [...ACCOUNT_TOOLS, 'contacts.create', 'payments.products.create', 'payments.invoices.create', 'payments.invoices.pdf'] as const;
export const SEND_TOOLS = [...INVOICE_TOOLS, 'payments.invoices.send', 'conversations.send'] as const;
export const PAY_TOOLS = [...SEND_TOOLS, 'payments.invoices.pay'] as const;
export const CARD_TOOLS = [...ACCOUNT_TOOLS, 'contacts.create', 'payments.cards.save'] as const;
export const CHECKOUT_TOOLS = [...ACCOUNT_TOOLS, 'payments.products.create', 'payments.checkouts.create', 'payments.checkouts.complete'] as const;

export function visitor(h: Harness, subAccount = 'Acme'): Driver {
  return h.anonymous(HARBOR_DIGITAL, subAccount).driver('rest');
}

export function tokenOf(url: string): string {
  const path = new URL(url).pathname.split('/').filter(Boolean);
  return path.at(-1) ?? '';
}

export function adminOf(subAccount: string | null): string {
  return subAccount === null ? OWNER : `${subAccount} Admin`;
}

export async function providerEvent(
  h: Harness,
  expect: Expect,
  paymentAccountId: string,
  event: FakeEvent,
  options: { provider?: string; secret?: string } = {},
): Promise<Out<typeof P.EventsReceive> & { eventId: string }> {
  const sent = paymentAccountId === 'platform' && event.data['accountId'] === undefined ? { ...event, data: { ...event.data, accountId: h.world.account('Harbor').id } } : event;
  const { payload, signature, id } = signed(sent, options.secret);
  const d = h.anonymous(HARBOR_DIGITAL).driver('rest');
  const outcome = await d.call(P.EventsReceive.name, { provider: options.provider ?? P.FAKE_PROVIDER, paymentAccountId, payload, signature });
  const data = expect.done<Out<typeof P.EventsReceive>>(outcome, `the provider's ${event.type} event`);
  return { ...data, eventId: id };
}

export async function accounts(h: Harness, expect: Expect, subAccount: string | null = 'Acme'): Promise<PaymentAccount[]> {
  return (await done(expect, h.as(adminOf(subAccount), { subAccount }).driver('rest'), P.AccountsList, {}, 'listing Payment accounts')).accounts;
}

export async function connectReady(
  h: Harness,
  expect: Expect,
  options: { subAccount?: string | null; who?: string; provider?: string } = {},
): Promise<PaymentAccount> {
  const subAccount = options.subAccount === undefined ? 'Acme' : options.subAccount;
  const d = h.as(options.who ?? adminOf(subAccount), { subAccount }).driver('rest');
  const { account } = await done(expect, d, P.AccountsConnect, { provider: options.provider ?? P.FAKE_PROVIDER }, 'connecting a Payment account');
  await providerEvent(h, expect, account.id, { type: 'account.updated', data: { ready: true, requirements: [], lossesCarriedBy: 'provider' } }, options.provider === undefined ? {} : { provider: options.provider });
  const ready = (await accounts(h, expect, subAccount)).find((a) => a.id === account.id);
  expect.ok(ready?.status === 'ready' && ready.canTakePayments, 'the account is ready after the provider says so');
  if (!ready) throw new Error('the connected account is not listed');
  return ready;
}

export async function paymentAccount(h: Harness, expect: Expect, subAccount: string | null = 'Acme'): Promise<PaymentAccount> {
  const list = await accounts(h, expect, subAccount);
  return list.find((a) => a.isDefault && a.canTakePayments) ?? list.find((a) => a.canTakePayments) ?? connectReady(h, expect, { subAccount });
}

export async function twoReady(h: Harness, expect: Expect, subAccount = 'Acme'): Promise<[PaymentAccount, PaymentAccount]> {
  const first = await paymentAccount(h, expect, subAccount);
  let second = (await accounts(h, expect, subAccount)).find((a) => a.id !== first.id && a.canTakePayments);
  second ??= await connectReady(h, expect, { subAccount });
  const admin = h.as(adminOf(subAccount), { subAccount }).driver('rest');
  if (!first.isDefault) await done(expect, admin, P.AccountsSetDefault, { id: first.id }, 'the first account is the default');
  return [first, second];
}

let products = 0;

export async function product(
  h: Harness,
  expect: Expect,
  options: { name?: string; oneTime?: Money | null; monthly?: Money | null; who?: string; subAccount?: string } = {},
): Promise<Product> {
  const prices: In<typeof P.ProductCreate>['prices'] = [];
  if (options.oneTime !== null) prices.push({ amount: options.oneTime ?? usd(49) });
  if (options.monthly !== null) prices.push({ amount: options.monthly ?? usd(19), recurring: { interval: 'month', every: 1 } });
  const d = rest(h, options.who ?? OWNER, options.subAccount ?? 'Acme');
  return done(expect, d, P.ProductCreate, { name: options.name ?? `Starter kit ${++products}`, prices }, `adding ${options.name ?? 'Starter kit'}`);
}

export function oneTime(p: Product) {
  const price = p.prices.find((x) => x.recurring === null && x.active);
  if (!price) throw new Error(`${p.name} has no one-time price`);
  return price;
}

export function monthly(p: Product) {
  const price = p.prices.find((x) => x.recurring !== null && x.active);
  if (!price) throw new Error(`${p.name} has no recurring price`);
  return price;
}

export async function draft(
  h: Harness,
  expect: Expect,
  contactId: string,
  options: { lines?: In<typeof P.InvoiceCreate>['lines']; who?: string; extra?: Partial<In<typeof P.InvoiceCreate>> } = {},
): Promise<Invoice> {
  await paymentAccount(h, expect);
  const lines = options.lines ?? [{ priceId: oneTime(await product(h, expect)).id, quantity: 1 }];
  return done(expect, rest(h, options.who ?? ACME_USER), P.InvoiceCreate, { contactId, lines, ...options.extra }, 'drafting an invoice');
}

export async function readInvoice(h: Harness, expect: Expect, id: string, who = OWNER): Promise<Invoice> {
  return (await done(expect, rest(h, who), P.InvoicePdf, { id }, 'reading the invoice')).invoice;
}

export async function send(h: Harness, expect: Expect, id: string, channels: ('email' | 'sms')[] = ['email'], who = ACME_USER): Promise<Out<typeof P.InvoiceSend>['invoices'][number]> {
  const out = await done(expect, rest(h, who), P.InvoiceSend, { ids: [id], channels }, `sending the invoice by ${channels.join(' and ')}`);
  const one = out.invoices[0];
  if (!one) throw new Error('the send answered no invoice');
  return one;
}

export async function sentInvoice(
  h: Harness,
  expect: Expect,
  options: { contact?: string; lines?: In<typeof P.InvoiceCreate>['lines']; extra?: Partial<In<typeof P.InvoiceCreate>> } = {},
): Promise<{ invoice: Invoice; contactId: string }> {
  const contact = await cast(h, expect, options.contact ?? 'Ada Lovelace');
  const d = await draft(h, expect, contact.id, { ...(options.lines ? { lines: options.lines } : {}), ...(options.extra ? { extra: options.extra } : {}) });
  return { invoice: (await send(h, expect, d.id)).invoice, contactId: contact.id };
}

export function newCharge(h: Harness, before: number) {
  return h.fakes.payments.sent.slice(before).at(-1) ?? null;
}

export async function payAsVisitor(
  h: Harness,
  expect: Expect,
  invoice: Invoice,
  options: { amount?: Money; card?: string; method?: In<typeof P.InvoicePay>['method'] } = {},
): Promise<{ invoice: Invoice; payment: Payment }> {
  const before = h.fakes.payments.sent.length;
  const paid = await done(
    expect,
    visitor(h),
    P.InvoicePay,
    { token: tokenOf(invoice.payUrl), card: options.card ?? P.FAKE_CARD, ...(options.amount ? { amount: options.amount } : {}), ...(options.method ? { method: options.method } : {}) },
    'paying on the hosted page',
  );
  const charge = newCharge(h, before);
  if (charge && invoice.paymentAccountId && (options.method ?? 'card') === 'card') {
    await providerEvent(h, expect, invoice.paymentAccountId, {
      type: 'payment.succeeded',
      data: { paymentId: charge.id, amountMicros: charge.amountMicros, currency: charge.currency, invoiceId: invoice.id },
    });
  }
  return { invoice: await readInvoice(h, expect, invoice.id), payment: paid.payment };
}

export async function paidInvoice(h: Harness, expect: Expect, contact = 'Ada Lovelace'): Promise<{ invoice: Invoice; payment: Payment; contactId: string }> {
  const { invoice, contactId } = await sentInvoice(h, expect, { contact });
  const paid = await payAsVisitor(h, expect, invoice);
  expect.equal(paid.invoice.status, 'paid', 'the invoice is paid');
  return { ...paid, contactId };
}

export async function savedCard(h: Harness, expect: Expect, contactId: string, card: string = P.FAKE_CARD) {
  await paymentAccount(h, expect);
  return done(
    expect,
    rest(h, OWNER),
    P.CardSave,
    { contactId, card, agreement: 'I agree that Acme may charge this card for the amounts I agree to.' },
    'saving a card',
  );
}

export async function firstReceipt(h: Harness, payment: { status: string } | null, email: string | null | undefined, mails: number): Promise<void> {
  if (payment?.status !== 'succeeded' || !email) return;
  await poll(async () => (h.fakes.email.sent.slice(mails).some((m) => m.to.includes(email)) ? true : null), "the subscription's first receipt", 15_000);
}

export const SUBSCRIPTION_TOOLS = [...CARD_TOOLS, 'payments.products.create', 'payments.subscriptions.create'] as const;

export async function subscription(h: Harness, expect: Expect, contact = 'Ada Lovelace') {
  const c = await cast(h, expect, contact);
  const card = await savedCard(h, expect, c.id);
  const p = await product(h, expect);
  const mails = h.fakes.email.sent.length;
  const made = await done(expect, rest(h, OWNER), P.SubscriptionCreate, { contactId: c.id, priceId: monthly(p).id, paymentMethodId: card.id }, 'starting a subscription');
  await firstReceipt(h, made.payment, c.email, mails);
  return { ...made, product: p, contactId: c.id, card };
}

export async function buy(
  h: Harness,
  expect: Expect,
  items: { priceId: string; quantity?: number; variantId?: string }[],
  options: { email?: string; card?: string; couponCode?: string } = {},
): Promise<Out<typeof P.CheckoutComplete>> {
  await paymentAccount(h, expect);
  const v = visitor(h);
  const checkout = await done(
    expect,
    v,
    P.CheckoutCreate,
    {
      items: items.map((i) => ({ priceId: i.priceId, quantity: i.quantity ?? 1, ...(i.variantId ? { variantId: i.variantId } : {}) })),
      customer: { email: options.email ?? ident(h, 'ada@example.com') },
      ...(options.couponCode ? { couponCode: options.couponCode } : {}),
    },
    'starting a checkout',
  );
  return done(expect, v, P.CheckoutComplete, { id: checkout.id, card: options.card ?? P.FAKE_CARD }, 'paying the checkout');
}

export const ORDER_READ = ['payments.orders.list'] as const;

export async function orderAsStaff(h: Harness, expect: Expect, orderId: string | undefined): Promise<Out<typeof P.OrderList>['orders'][number]> {
  if (orderId === undefined) throw new Error('the checkout made no order');
  const order = (await done(expect, rest(h, OWNER), P.OrderList, { ids: [orderId], limit: 1 }, 'reading the order as staff')).orders[0];
  if (order === undefined) throw new Error(`staff read no order ${orderId}`);
  return order;
}

export function withPaymentsRights<T>(h: Harness, actions: readonly string[], fn: () => Promise<T>, who = 'Sam'): Promise<T> {
  const rights: Record<string, readonly string[]> = {};
  for (const m of MONEY_MODULES) rights[m] = ROLE_ACTIONS;
  rights['payments'] = actions;
  return withRole(h, who, { rights }, fn);
}

export async function entriesBy(h: Harness, recordId: string, kind: string, id?: string): Promise<Entry[]> {
  return (await entries(h, recordId)).filter((e) => e.principalKind === kind && (id === undefined || e.principalId === id));
}

export async function loggedByAssistant(h: Harness, expect: Expect, recordId: string, grantId: string, user: string, what: string): Promise<void> {
  const last = (await entries(h, recordId)).at(-1);
  expect.equal([last?.principalKind, last?.principalId, last?.onBehalfOf], ['connected-assistant', grantId, userId(h, user)], `${what}: the Activity log names the assistant and its User`);
}

export async function eachSurface(h: Harness, who: string, subAccount: string, fn: (d: Driver) => Promise<Outcome>): Promise<Outcome[]> {
  const out: Outcome[] = [];
  for (const d of h.as(who, { subAccount }).drivers) out.push(await fn(d));
  return out;
}

export { ACME_ADMIN, ACME_USER, OWNER, usd };

export function clockDay(h: Harness, offset: number): string {
  return new Date(h.clock.now() + offset * 86_400_000).toISOString().slice(0, 10);
}

export type InvoiceFigure = { count: number; totals: { amountMicros: number; currency: string }[] };
export type InvoiceFigures = Record<'draft' | 'due' | 'received' | 'overdue', InvoiceFigure>;

export async function invoiceFigures(h: Harness, expect: Expect, what: string, who = ACME_USER): Promise<InvoiceFigures> {
  const out = await rest(h, who).call('payments.invoices.list', { limit: 1 });
  expect.ok(out.ok, `${what} (${out.ok ? 'ok' : out.error.message})`);
  const none = { count: Number.NaN, totals: [] };
  const figures = out.ok ? (out.data as { figures?: Partial<InvoiceFigures> }).figures : undefined;
  return { draft: figures?.draft ?? none, due: figures?.due ?? none, received: figures?.received ?? none, overdue: figures?.overdue ?? none };
}

export const figureTotal = (f: InvoiceFigure, currency: string): number => f.totals.find((t) => t.currency === currency)?.amountMicros ?? 0;

export async function weeklySchedule(h: Harness, expect: Expect, contactId: string, extra: { paymentMethodId?: string } = {}) {
  const lines = [{ priceId: oneTime(await product(h, expect)).id, quantity: 1 }];
  await paymentAccount(h, expect);
  return done(expect, rest(h, ACME_USER), P.ScheduleCreate, { contactId, lines, interval: 'week', startsOn: clockDay(h, 1), timeZone: 'UTC', count: 3, ...extra }, 'scheduling a weekly invoice from tomorrow');
}

export async function issuedInvoices(h: Harness, expect: Expect, scheduleId: string, n: number, what: string): Promise<string[]> {
  let last: string[] = [];
  const until = Date.now() + 15_000;
  for (;;) {
    last = (await done(expect, rest(h, ACME_USER), P.ScheduleUpdate, { id: scheduleId }, 'reading the schedule back')).issuedInvoiceIds;
    if (last.length >= n) return last;
    if (Date.now() > until) throw new Error(`${what}: the schedule has issued ${last.length} invoice(s), the harness clock at ${new Date(h.clock.now()).toISOString()}`);
    await new Promise((resolve) => setTimeout(resolve, 100));
  }
}

export function withPayLink(h: Harness, mark: number, to: string, invoice: { payUrl: string }) {
  const token = tokenOf(invoice.payUrl);
  return h.fakes.email.sent.slice(mark).filter((m) => m.to.includes(to) && JSON.stringify(m).includes(token));
}

const HOUR_MS = 60 * 60_000;

type SubscriptionOut = Out<typeof P.SubscriptionUpdate>['subscription'];

export async function readSubscription(h: Harness, expect: Expect, id: string): Promise<SubscriptionOut> {
  const list = expect.done<{ subscriptions: SubscriptionOut[] }>(await rest(h, OWNER).call('payments.subscriptions.list', { limit: 200 }), 'listing subscriptions');
  const found = list.subscriptions.find((s) => s.id === id);
  if (!found) throw new Error(`the subscription ${id} is not listed`);
  return found;
}

export async function subscriptionPayments(h: Harness, expect: Expect, contactId: string, subscriptionId: string) {
  const list = await done(expect, rest(h, OWNER), P.TransactionList, { contactId, kind: 'payment', limit: 200 }, 'listing the Contact\'s payments');
  return list.transactions.filter((t) => t.subscriptionId === subscriptionId).sort((a, b) => Date.parse(a.at) - Date.parse(b.at));
}

export async function passPeriodEnd(h: Harness, expect: Expect, subscriptionId: string): Promise<void> {
  const sub = await readSubscription(h, expect, subscriptionId);
  const ms = Math.max(Date.parse(sub.currentPeriodEnd) - h.clock.now(), 0) + HOUR_MS;
  await h.clock.advance(ms);
}

export async function passDays(h: Harness, days: number): Promise<void> {
  await h.clock.advance(days * 24 * HOUR_MS);
}

export async function statusBecomes(h: Harness, expect: Expect, subscriptionId: string, status: string, what: string): Promise<SubscriptionOut> {
  const until = Date.now() + 10_000;
  for (;;) {
    const sub = await readSubscription(h, expect, subscriptionId);
    if (sub.status === status) return sub;
    if (Date.now() > until) {
      throw new Error(`${what}: the subscription is ${sub.status}, not ${status}, with its period ending ${sub.currentPeriodEnd} and the harness clock at ${new Date(h.clock.now()).toISOString()}`);
    }
    await new Promise((resolve) => setTimeout(resolve, 100));
  }
}

export async function succeeded(h: Harness, expect: Expect, contactId: string, subscriptionId: string) {
  return (await subscriptionPayments(h, expect, contactId, subscriptionId)).filter((p) => p.status === 'succeeded');
}

export function bankOf(h: Harness, contactId: string) {
  const fake = h.fakes.payments;
  const original = fake.charge;
  let declines = 0;
  let gate: Promise<void> | null = null;
  let waiting = 0;
  const attempts: string[] = [];
  fake.charge = async (charge) => {
    if (charge.customer !== contactId) return original.call(fake, charge);
    attempts.push(charge.description);
    if (gate) {
      waiting++;
      await gate;
      waiting--;
    }
    if (declines > 0) {
      declines--;
      fake.failNext({ code: 'card_declined', message: 'Your card was declined.' });
    }
    return original.call(fake, charge);
  };
  return {
    decline(n = 1) {
      declines = n;
    },
    hold(): () => void {
      let release = () => {};
      gate = new Promise<void>((resolve) => {
        release = resolve;
      });
      return () => {
        gate = null;
        release();
      };
    },
    waiting: () => waiting,
    attempts: () => [...attempts],
    restore() {
      fake.charge = original;
    },
  };
}

export async function attentionAbout(h: Harness, expect: Expect, ids: readonly string[]): Promise<Out<typeof PL.NeedsAttentionList>['items']> {
  const { items } = await done(expect, rest(h, ACME_ADMIN), PL.NeedsAttentionList, {}, "reading Acme's Admin's Needs attention");
  return items.filter((item) => (item.about !== null && ids.includes(item.about.id)) || ids.some((id) => JSON.stringify(item).includes(id)));
}

export const TYPED_CARD = { number: '4242424242424242', expiry: '12 / 34', code: '737' } as const;

export function holds(body: string, value: string): boolean {
  return body.includes(`"${value}"`) || new RegExp(`(^|[=&])${value}($|&)`).test(body);
}

export async function rowsHolding(h: Harness, text: string): Promise<string[]> {
  const { rows: tables } = await h.pools.admin.query<{ s: string; t: string }>(
    "SELECT table_schema AS s, table_name AS t FROM information_schema.tables WHERE table_type = 'BASE TABLE' AND table_schema NOT IN ('pg_catalog', 'information_schema')",
  );
  const quote = (name: string) => `"${name.replaceAll('"', '""')}"`;
  const hits: string[] = [];
  for (const { s, t } of tables) {
    const { rows } = await h.pools.admin.query(`SELECT 1 FROM ${quote(s)}.${quote(t)} x WHERE x::text LIKE $1 LIMIT 1`, [`%${text}%`]);
    if (rows.length > 0) hits.push(`${s}.${t}`);
  }
  return hits;
}

async function typeCard(page: BrowserPage): Promise<boolean> {
  for (const frame of page.frames()) {
    const number = frame.getByLabel(/card number/i).first();
    if ((await number.count()) === 0) continue;
    await number.fill(TYPED_CARD.number);
    await frame.getByLabel(/expir/i).first().fill(TYPED_CARD.expiry);
    await frame.getByLabel(/security code|cvc|cvv/i).first().fill(TYPED_CARD.code);
    return true;
  }
  return false;
}

export async function payOnCheckoutPage(h: Harness, expect: Expect, checkoutId: string, what: string): Promise<{ sent: { url: string; body: string }[] }> {
  const browser = await h.browser();
  const page = await browser.page({});
  const sent: { url: string; body: string }[] = [];
  page.on('request', (r) => {
    if (!r.url().startsWith('data:')) sent.push({ url: r.url(), body: r.postData() ?? '' });
  });
  await page.goto(`${browser.origin}/checkouts/${checkoutId}`);
  const pay = page.getByRole('button', { name: /^pay\b/i }).first();
  const shown = await pay.waitFor({ state: 'visible', timeout: 20_000 }).then(
    () => true,
    () => false,
  );
  const text = shown ? '' : (await page.locator('body').innerText().catch(() => '')).replace(/\s+/g, ' ').slice(0, 200);
  expect.ok(shown, `${what}: the checkout page shows what it sells and a button to pay; it shows "${text}"`);
  await page.locator('iframe').first().waitFor({ state: 'attached', timeout: 15_000 }).catch(() => undefined);
  let filled = false;
  for (let tries = 0; tries < 50 && !filled; tries++) {
    filled = await typeCard(page);
    if (!filled) await page.waitForTimeout(100);
  }
  expect.ok(filled, `${what}: the page shows the provider's card fields (a "Card number" field)`);
  await pay.click();
  const paid = await page.getByText(/^paid$/i).first().waitFor({ state: 'visible', timeout: 20_000 }).then(
    () => true,
    () => false,
  );
  const now = paid ? '' : (await page.locator('body').innerText().catch(() => '')).replace(/\s+/g, ' ').slice(0, 300);
  expect.ok(paid, `${what}: the page says it is paid; it shows "${now}"`);
  return { sent };
}

export async function addCardOnPage(h: Harness, expect: Expect, url: string, what: string): Promise<{ sent: { url: string; body: string }[]; agreement: string }> {
  const browser = await h.browser();
  const page = await browser.page({});
  const sent: { url: string; body: string }[] = [];
  page.on('request', (r) => {
    if (r.url().startsWith(browser.origin)) sent.push({ url: r.url(), body: r.postData() ?? '' });
  });
  const link = new URL(url);
  await page.goto(`${browser.origin}${link.pathname}${link.search}`);
  const agree = page.getByRole('checkbox').first();
  const shown = await agree.waitFor({ state: 'visible', timeout: 15_000 }).then(
    () => true,
    () => false,
  );
  const text = shown ? '' : (await page.locator('body').innerText().catch(() => '')).replace(/\s+/g, ' ').slice(0, 200);
  expect.ok(shown, `${what}: the page the link opens (${link.pathname}) shows a card form with the agreement to future charges; it shows "${text}" (apps/web serves no page for this link: apps/web/src/money/routes.tsx has no route for it)`);
  const agreement = (await page.getByText(/agree/i).first().innerText().catch(() => '')).trim();
  const filled = await typeCard(page);
  expect.ok(filled, `${what}: the page shows the provider's card fields (a "Card number" field)`);
  await agree.check();
  await page.getByRole('button', { name: /save|add card|agree/i }).first().click();
  const saved = await page.getByText(/saved|added|thank/i).first().waitFor({ state: 'visible', timeout: 15_000 }).then(
    () => true,
    () => false,
  );
  expect.ok(saved, `${what}: the page says the card is saved`);
  return { sent, agreement };
}
