// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { AsyncLocalStorage } from 'node:async_hooks';
import { createHmac } from 'node:crypto';
import { newId } from '@mados/shared';
import type pg from 'pg';
import { FAKE_SECRET, ProviderRefusal, fakeProvider, ownBusinessPayments, paymentsSeam, relayPaymentProvider, servedPayments, type FakeCardSaved, type FakeCharged, type FakePayoutAsked, type PaymentProvider } from '@mados/payments';
import { readOwnPayments } from '@mados/platform-module';
import { defineHarnessModule, type ExampleFill, type ObjectMakerContext, type RustSeam } from './define.ts';
import { moduleTools } from '../rust-tools.ts';
import { bridged, bridgeMethods } from '../rust-server.ts';
import type { FakeProviders } from '../fakes.ts';

async function readySeller(migrator: pg.Pool): Promise<string> {
  const { rows } = await migrator.query<{ id: string }>("SELECT id::text FROM accounts WHERE name = 'Juniper'");
  const juniper = rows[0]?.id;
  if (!juniper) throw new Error('the seed has no Juniper Account');
  await migrator.query(
    `INSERT INTO payments.accounts (account_id, id, provider, provider_account_id, status, losses_carried_by, is_default, created_at)
     SELECT $1, $2, 'fake', $3, 'ready', 'provider', true, now()
     WHERE NOT EXISTS (SELECT 1 FROM payments.accounts WHERE account_id = $1 AND sub_account_id IS NULL AND status = 'ready' AND deleted_at IS NULL)`,
    [juniper, newId(), `acct_fake_${newId().slice(-12)}`],
  );
  return juniper;
}

export async function readyPaymentAccount(migrator: pg.Pool, fakes: FakeProviders, context: Pick<ObjectMakerContext, 'call' | 'subAccountId'>): Promise<void> {
  const { rows } = await migrator.query(
    "SELECT 1 FROM payments.accounts WHERE sub_account_id IS NOT DISTINCT FROM $1::uuid AND status = 'ready' AND deleted_at IS NULL LIMIT 1",
    [context.subAccountId],
  );
  if (rows.length > 0) return;
  const { account } = (await context.call('payments.accounts.connect', { provider: 'fake' })) as { account: { id: string } };
  const payload = JSON.stringify({ id: `evt_${newId()}`, type: 'account.updated', data: { ready: true, requirements: [], lossesCarriedBy: 'provider' } });
  const signature = createHmac('sha256', FAKE_SECRET).update(payload).digest('hex');
  await fakes.webhook('fake', () => ({
    body: JSON.stringify({ provider: 'fake', paymentAccountId: account.id, payload, signature }),
    headers: { 'content-type': 'application/json' },
  }));
}

function throughRelay(fakes: FakeProviders, provider: PaymentProvider): PaymentProvider {
  fakes.relay.serve(paymentsSeam(provider.id), servedPayments(provider));
  return relayPaymentProvider(fakes.relay.connector, {
    shape: {
      id: provider.id,
      title: provider.title,
      methods: provider.methods,
      ...(provider.chargeKeepsCard === undefined ? {} : { chargeKeepsCard: provider.chargeKeepsCard }),
      ...(provider.needsCountry === undefined ? {} : { needsCountry: provider.needsCountry }),
      subscriptions: provider.subscriptions !== undefined,
    },
    provider: provider.id,
    signingSecret: (providerAccountId) => provider.signingSecret(providerAccountId),
    cardFields: (o) => provider.cardFields(o),
    serves: () => true,
  });
}

export const SECOND_PROVIDER_COUNTRIES: readonly string[] = ['AU', 'CA', 'DE', 'FR', 'GB', 'IE', 'JP', 'NZ', 'PT', 'SE', 'US'];

export const RELAY_STRIPE = 'stripe-relay';
export function relayPaymentSecret(providerAccountId: string | null): string {
  return createHmac('sha256', 'harness-relay-payment-events').update(providerAccountId ?? 'platform', 'utf8').digest('hex');
}

const relayStripes = new WeakMap<FakeProviders, PaymentProvider>();
export function relayStripeOf(fakes: FakeProviders): PaymentProvider {
  const made = relayStripes.get(fakes);
  if (made) return made;
  const platform = fakeProvider(fakes.payments, { id: 'stripe', title: "Stripe (the test relay's platform)" });
  fakes.relay.serve(paymentsSeam('stripe'), servedPayments(platform));
  const provider = relayPaymentProvider(fakes.relay.connector, {
    shape: { id: RELAY_STRIPE, title: 'Stripe (through the relay)', methods: platform.methods, ...(platform.chargeKeepsCard === undefined ? {} : { chargeKeepsCard: platform.chargeKeepsCard }), subscriptions: platform.subscriptions !== undefined },
    provider: 'stripe',
    signingSecret: relayPaymentSecret,
    cardFields: (o) => platform.cardFields(o),
    serves: () => true,
  });
  relayStripes.set(fakes, provider);
  return provider;
}

export function ownBusinessOf(fakes: FakeProviders, migrator: pg.Pool): PaymentProvider {
  let opened: string | null = null;
  const own = ownBusinessPayments(relayStripeOf(fakes), () => opened);
  return new Proxy(own, {
    get(target, name) {
      const value = Reflect.get(target, name) as unknown;
      if (typeof value !== 'function' || name === 'signingSecret' || name === 'offered') return value;
      return async (...args: unknown[]) => {
        opened = await readOwnPayments(migrator);
        return (value as (...a: unknown[]) => unknown).apply(target, args);
      };
    },
  });
}

const PROVIDER_METHODS = ['connect', 'countries', 'onboardingLink', 'charge', 'refund', 'saveCard', 'startCardSetup', 'confirmCardSetup', 'currencies', 'profile', 'tax', 'recordTax', 'reverseTax', 'payout', 'findCharge', 'cancelCharge', 'detachCard', 'findRefund', 'listProducts', 'disputes'] as const;
const OPTIONAL_METHODS = ['offered', 'countries', 'onboardingLink', 'wallets', 'profile', 'tax', 'recordTax', 'reverseTax', 'payout', 'findCharge', 'cancelCharge', 'detachCard', 'findRefund', 'subscriptions', 'listProducts', 'disputes'] as const;
const CHECKOUT_METHODS = ['pageExpired', 'start', 'end', 'change', 'preview', 'resume'] as const;
const OPTIONAL_CHECKOUT_METHODS = ['pageExpired', 'change', 'preview', 'resume'] as const;

function bridgeProviders(rust: RustSeam, providers: readonly PaymentProvider[], own: PaymentProvider | null, settle: () => Promise<void>): void {
  const add = (route: string, handler: Parameters<RustSeam['bridge']>[1]) => rust.bridge(route, handler);
  const shape = (p: PaymentProvider) => {
    const reach = p as unknown as Record<string, unknown>;
    const checkouts = (p.subscriptions ?? {}) as Record<string, unknown>;
    return {
      id: p.id,
      title: p.title,
      methods: p.methods,
      ...(p.offered ? { offered: p.offered() } : {}),
      ...(p.needsCountry === undefined ? {} : { needsCountry: p.needsCountry }),
      ...(p.chargeKeepsCard === undefined ? {} : { chargeKeepsCard: p.chargeKeepsCard }),
      offers: OPTIONAL_METHODS.filter((m) => reach[m] !== undefined),
      checkoutOffers: OPTIONAL_CHECKOUT_METHODS.filter((m) => checkouts[m] !== undefined),
      cardFieldsUrl: p.cardFields({ providerAccountId: '{providerAccountId}', setupId: '{setupId}' }).url,
      signingSecret: p.signingSecret(null),
      ...(p.wallets ? { wallets: p.wallets() } : {}),
    };
  };
  let bound = false;
  add('fakes/payment-providers/shapes', bridged(() => {
    if (!bound) {
      const server = rust.server();
      const each = server.each.bind(server);
      server.each = async (name, input) => {
        const result = await each(name, input);
        if (name === 'settle') await settle();
        return result;
      };
      bound = true;
    }
    return providers.map(shape);
  }));
  add('fakes/payment-providers/own', () => Promise.resolve(own ? shape(own) : null));
  for (const provider of own ? new Set([...providers, own]) : providers) {
    const reach = provider as unknown as Record<string, unknown>;
    bridgeMethods(add, `fakes/payment-providers/${provider.id}`, provider, PROVIDER_METHODS.filter((m) => typeof reach[m] === 'function'));
    const checkouts = provider.subscriptions as unknown as Record<string, unknown> | undefined;
    if (!checkouts) continue;
    for (const method of CHECKOUT_METHODS) {
      const run = checkouts[method];
      if (typeof run === 'function') add(`fakes/payment-providers/${provider.id}/subscriptions.${method}`, bridged((...args) => (run as (...a: unknown[]) => unknown).apply(checkouts, args)));
    }
  }
}

export default defineHarnessModule({
  name: 'payments',
  after: ['contacts'],
  compose({ pools, fakes, onError, options, harness, rust }) {
    const sold: (FakeCharged & { provider: string })[] = [];
    const held: (FakeCharged & { provider: string })[] = [];
    const unsettledCharges: (FakeCharged & { provider: string })[] = [];
    const reports = (provider: string) => (charged: FakeCharged) => {
      if (!charged.idempotencyKey.startsWith('account-sale:')) {
        if (fakes.payments.unknown.has(charged.paymentId) && !unsettledCharges.some((c) => c.paymentId === charged.paymentId)) unsettledCharges.push({ ...charged, provider });
        return;
      }
      (fakes.payments.unknown.has(charged.paymentId) ? held : sold).push({ ...charged, provider });
    };
    const unsettled = (provider: PaymentProvider): PaymentProvider => ({
      ...provider,
      charge: async (request) => {
        let answer;
        try {
          answer = await provider.charge(request);
        } catch (error) {
          const taken = error instanceof ProviderRefusal ? undefined : fakes.payments.sent.find((c) => c.idempotencyKey === `${provider.id}:${request.idempotencyKey}`);
          if (taken !== undefined && fakes.payments.unknown.has(taken.id)) {
            reports(provider.id)({ providerAccountId: request.providerAccountId, paymentId: taken.id, amountMicros: request.amountMicros, currency: request.currency, idempotencyKey: request.idempotencyKey });
          }
          throw error;
        }
        return fakes.payments.unknown.has(answer.id) ? { id: answer.id, status: 'processing' as const } : answer;
      },
    });
    const pagesAsAsked = (provider: PaymentProvider): PaymentProvider => {
      if (options.payments?.subscriptionPages !== false) return provider;
      const none = { ...provider };
      delete none.subscriptions;
      return none;
    };
    const cardsSaved: { provider: string; eventId: string; saved: FakeCardSaved; tries: number }[] = [];
    let cardTimer: ReturnType<typeof setTimeout> | null = null;
    let closed = false;
    const insideDelivery = new AsyncLocalStorage<true>();
    let delivering: Promise<void> | null = null;
    const deliverCards = (): Promise<void> => {
      delivering ??= insideDelivery.run(true, deliverQueued).finally(() => {
        delivering = null;
      });
      return delivering;
    };
    const drainCards = async () => {
      if (insideDelivery.getStore() === true) return;
      if (delivering !== null) await delivering;
      await deliverCards();
    };
    const deliverQueued = async () => {
      const again: typeof cardsSaved = [];
      for (let next = cardsSaved.shift(); next !== undefined; next = cardsSaved.shift()) {
        const { rows } = await pools.migrator.query<{ id: string }>('SELECT id::text FROM payments.accounts WHERE provider = $1 AND provider_account_id = $2', [next.provider, next.saved.providerAccountId]);
        const paymentAccountId = rows[0]?.id;
        if (paymentAccountId === undefined) continue;
        const { setupId, token, brand, last4, expMonth, expYear } = next.saved;
        const payload = JSON.stringify({ id: next.eventId, type: 'card.saved', data: { setupId, token, brand, last4, expMonth, expYear } });
        const signature = createHmac('sha256', FAKE_SECRET).update(payload).digest('hex');
        const provider = next.provider;
        const answer = await fakes.webhook(provider, () => ({ body: JSON.stringify({ provider, paymentAccountId, payload, signature }), headers: { 'content-type': 'application/json' } }));
        if (answer.status >= 400 && next.tries < 20) again.push({ ...next, tries: next.tries + 1 });
      }
      if (again.length > 0) {
        cardsSaved.push(...again);
        later(200);
      }
    };
    const later = (ms: number) => {
      if (closed || cardTimer !== null) return;
      cardTimer = setTimeout(() => {
        cardTimer = null;
        insideDelivery.exit(() => deliverCards()).catch((error: unknown) => onError('payments card.saved (fake provider)', error));
      }, ms);
    };
    const cardSaved = (provider: string) => (saved: FakeCardSaved) => {
      cardsSaved.push({ provider, eventId: `evt_${newId()}`, saved, tries: 0 });
      later(50);
    };
    const payoutsOwed = new Map<string, FakePayoutAsked & { provider: string }>();
    const payoutsReported = new Set<string>();
    const payoutAsked = (provider: string) => (asked: FakePayoutAsked) => {
      const key = `${provider}:${asked.idempotencyKey}`;
      if (!payoutsReported.has(key)) payoutsOwed.set(key, { ...asked, provider });
    };
    const deliverPayouts = async () => {
      for (const [key, owed] of [...payoutsOwed]) {
        const taken = fakes.payments.payouts.find((p) => p.idempotencyKey === key);
        if (taken !== undefined && fakes.payments.unknownPayouts.has(taken.id)) continue;
        payoutsOwed.delete(key);
        if (taken === undefined) continue;
        payoutsReported.add(key);
        const { rows } = await pools.migrator.query<{ id: string }>('SELECT id::text FROM payments.accounts WHERE provider = $1 AND provider_account_id = $2', [owed.provider, owed.providerAccountId]);
        const paymentAccountId = rows[0]?.id;
        if (paymentAccountId === undefined) continue;
        const payload = JSON.stringify({ id: `evt_${newId()}`, type: 'payout.paid', data: { payoutId: taken.id, idempotencyKey: owed.idempotencyKey } });
        const signature = createHmac('sha256', FAKE_SECRET).update(payload).digest('hex');
        await fakes.webhook(owed.provider, () => ({
          body: JSON.stringify({ provider: owed.provider, paymentAccountId, payload, signature }),
          headers: { 'content-type': 'application/json' },
        }));
      }
    };
    const providers = [
      unsettled(fakeProvider(fakes.payments, { onCharged: reports('fake'), onCardSaved: cardSaved('fake'), onPayout: payoutAsked('fake') })),
      unsettled(fakeProvider(fakes.payments, { id: 'fake-b', title: 'Second fake provider', countries: SECOND_PROVIDER_COUNTRIES, onCharged: reports('fake-b'), onCardSaved: cardSaved('fake-b'), onPayout: payoutAsked('fake-b') })),
    ]
      .map(pagesAsAsked)
      .map((provider) => (options.relay?.payments ? throughRelay(fakes, provider) : provider))
      .concat(options.relay?.payments ? [relayStripeOf(fakes)] : []);
    const deliverSold = async () => {
      for (let i = held.length - 1; i >= 0; i--) {
        const charge = held[i];
        if (charge === undefined || fakes.payments.unknown.has(charge.paymentId)) continue;
        const settled = held.splice(i, 1);
        if (!fakes.payments.declined.has(charge.paymentId)) sold.push(...settled);
      }
      const settledCharges: { charge: FakeCharged & { provider: string }; failed: { code: string; message: string } | null }[] = [];
      for (let i = unsettledCharges.length - 1; i >= 0; i--) {
        const charge = unsettledCharges[i];
        if (charge === undefined || fakes.payments.unknown.has(charge.paymentId)) continue;
        unsettledCharges.splice(i, 1);
        settledCharges.push({ charge, failed: fakes.payments.declined.get(charge.paymentId) ?? null });
      }
      for (const { charge, failed } of settledCharges) {
        const { rows } = await pools.migrator.query<{ id: string }>('SELECT id::text FROM payments.accounts WHERE provider = $1 AND provider_account_id = $2', [charge.provider, charge.providerAccountId]);
        const paymentAccountId = rows[0]?.id;
        if (paymentAccountId === undefined) continue;
        const payload = JSON.stringify(
          failed
            ? { id: `evt_${newId()}`, type: 'payment.failed', data: { paymentId: charge.paymentId, idempotencyKey: charge.idempotencyKey, reason: failed.message, code: failed.code } }
            : { id: `evt_${newId()}`, type: 'payment.succeeded', data: { paymentId: charge.paymentId, idempotencyKey: charge.idempotencyKey, amountMicros: charge.amountMicros, currency: charge.currency } },
        );
        const signature = createHmac('sha256', FAKE_SECRET).update(payload).digest('hex');
        await fakes.webhook(charge.provider, () => ({ body: JSON.stringify({ provider: charge.provider, paymentAccountId, payload, signature }), headers: { 'content-type': 'application/json' } }));
      }
      for (let next = sold.shift(); next !== undefined; next = sold.shift()) {
        const { rows } = await pools.migrator.query<{ id: string }>('SELECT id::text FROM payments.accounts WHERE provider = $1 AND provider_account_id = $2', [next.provider, next.providerAccountId]);
        const paymentAccountId = rows[0]?.id;
        if (paymentAccountId === undefined) continue;
        const payload = JSON.stringify({ id: `evt_${newId()}`, type: 'payment.succeeded', data: { paymentId: next.paymentId, amountMicros: next.amountMicros, currency: next.currency } });
        const signature = createHmac('sha256', FAKE_SECRET).update(payload).digest('hex');
        await fakes.webhook(next.provider, () => ({
          body: JSON.stringify({ provider: next.provider, paymentAccountId, payload, signature }),
          headers: { 'content-type': 'application/json' },
        }));
      }
    };
    const settle = async () => {
      await deliverSold();
      await drainCards();
      await deliverPayouts();
    };
    bridgeProviders(rust, providers, options.relay?.ownPayments ? relayStripeOf(fakes) : null, settle);
    const readyAccount = (context: Pick<ObjectMakerContext, 'call' | 'subAccountId'>): Promise<void> => readyPaymentAccount(pools.migrator, fakes, context);
    const payer = async (context: Pick<ObjectMakerContext, 'call' | 'subAccountId'>): Promise<string> => {
      await readyAccount(context);
      const tag = newId().slice(-8);
      const contact = await context.call('contacts.create', { firstName: `Payer ${tag}`, email: `payer-${tag}@example.com`, phone: `+1202555${String(Number.parseInt(tag, 16) % 10_000).padStart(4, '0')}` });
      return String(contact['id']);
    };
    const savedCard = async (context: Pick<ObjectMakerContext, 'call'>, contactId: string): Promise<string> => {
      const card = await context.call('payments.cards.save', { contactId, card: 'tok_fake_visa', agreement: 'I agree to future charges.' });
      return String(card['id']);
    };
    const cataloguePrice = async (context: Pick<ObjectMakerContext, 'call' | 'subAccountId'>, name: string, amountMicros: number): Promise<string> => {
      await readyAccount(context);
      const made = await context.call('payments.products.create', { name, prices: [{ amount: { amountMicros, currency: 'USD' } }] });
      const id = (made['prices'] as { id: string }[] | undefined)?.[0]?.id;
      if (id === undefined) throw new Error(`${name} has no price`);
      return id;
    };
    const recurringPrice = async (context: Pick<ObjectMakerContext, 'call' | 'subAccountId'>, name: string): Promise<string> => {
      await readyPaymentAccount(pools.migrator, fakes, context);
      const made = await context.call('payments.products.create', { name, prices: [{ amount: { amountMicros: 19_000_000, currency: 'USD' }, recurring: { interval: 'month', every: 1 } }] });
      const id = (made['prices'] as { id: string }[] | undefined)?.[0]?.id;
      if (id === undefined) throw new Error(`${name} has no price`);
      return id;
    };
    const secondAccount = async (context: Pick<ObjectMakerContext, 'call' | 'subAccountId'>): Promise<string> => {
      await readyPaymentAccount(pools.migrator, fakes, context);
      const { account } = (await context.call('payments.accounts.connect', { provider: 'fake-b' })) as { account: { id: string } };
      const payload = JSON.stringify({ id: `evt_${newId()}`, type: 'account.updated', data: { ready: true, requirements: [], lossesCarriedBy: 'provider' } });
      const signature = createHmac('sha256', FAKE_SECRET).update(payload).digest('hex');
      const answer = await fakes.webhook('fake-b', () => ({ body: JSON.stringify({ provider: 'fake-b', paymentAccountId: account.id, payload, signature }), headers: { 'content-type': 'application/json' } }));
      if (answer.status >= 400) throw new Error(`the second fake provider's account.updated was refused: ${answer.status} ${answer.body ?? ''}`);
      return account.id;
    };
    const openCheckout = async (context: Pick<ObjectMakerContext, 'call' | 'subAccountId'>): Promise<string> => {
      const tag = newId().slice(-8);
      const priceId = await cataloguePrice(context, `Kit ${tag}`, 20_000_000);
      const checkout = await context.call('payments.checkouts.create', { items: [{ priceId, quantity: 1 }], customer: { email: `pay-${tag}@example.com` } });
      return String(checkout['id']);
    };
    const paidOrder = async (context: Pick<ObjectMakerContext, 'call' | 'subAccountId'>, extra: Record<string, unknown> = {}): Promise<string> => {
      const checkoutId = await openCheckout(context);
      const paid = await context.call('payments.checkouts.complete', { id: checkoutId, card: 'tok_fake_visa', ...extra });
      await drainCards();
      const orderId = typeof paid['orderId'] === 'string' ? paid['orderId'] : (await pools.migrator.query<{ order_id: string | null }>('SELECT order_id::text FROM payments.checkouts WHERE id = $1', [checkoutId])).rows[0]?.order_id;
      if (typeof orderId !== 'string') throw new Error(`checkout ${checkoutId} made no order: ${JSON.stringify(paid)}`);
      return orderId;
    };
    const productReview = async (context: ObjectMakerContext): Promise<string> => {
      await context.call('payments.product-reviews.settings.update', { on: true });
      const tag = newId().slice(-8);
      const product = await context.call('payments.products.create', { name: `Teapot ${tag}`, prices: [{ amount: { amountMicros: 42_000_000, currency: 'USD' } }] });
      const contact = await context.call('contacts.create', { firstName: 'Ada', lastName: `Reviewer ${tag}`, email: `reviewer-${tag}@example.com` });
      const { rows } = await pools.migrator.query<{ id: string }>(
        `INSERT INTO payments.product_reviews (sub_account_id, account_id, id, product_id, contact_id, verified, via, rating, title, body, author, status, submitted_at)
         SELECT s.id, s.account_id, $2, $3, $4, false, 'product-page', 4, 'Keeps tea hot', 'Pours cleanly and looks lovely on the counter.', 'Ada R.', 'pending', now()
           FROM sub_accounts s WHERE s.id = $1 RETURNING id::text`,
        [context.subAccountId, newId(), String(product['id']), String(contact['id'])],
      );
      const id = rows[0]?.id;
      if (id === undefined) throw new Error(`no product review was written in ${context.subAccountId}`);
      return id;
    };
    const linkToken = (url: string): string => {
      const at = new URL(url);
      return at.searchParams.get('token') ?? at.pathname.split('/').filter(Boolean).at(-1) ?? '';
    };
    const exampleFills: Record<string, ExampleFill> = {
      'payments.links.create': async (context) => ({ items: [{ priceId: await cataloguePrice(context, `Link kit ${newId().slice(-8)}`, 15_000_000), quantity: 1 }] }),
      'payments.checkouts.create': async (context) => {
        const tag = newId().slice(-8);
        return { items: [{ priceId: await cataloguePrice(context, `Kit ${tag}`, 20_000_000), quantity: 1 }], customer: { email: `pay-${tag}@example.com` } };
      },
      'payments.checkouts.update': async ({ call }) => {
        const code = `SPRING${newId().slice(-8).toUpperCase()}`;
        await call('payments.coupons.create', { code, percentOffBps: 1_000 });
        return { code };
      },
      'payments.accounts.set-default': async (context) => ({ id: await secondAccount(context) }),
      'payments.gift-cards.redeem': async ({ call }) => ({ code: String((await call('payments.gift-cards.issue', { amount: { amountMicros: 50_000_000, currency: 'USD' } }))['code']) }),
      'payments.gift-cards.send': async ({ call }) => ({ id: String((await call('payments.gift-cards.issue', { amount: { amountMicros: 50_000_000, currency: 'USD' }, email: `gift-${newId().slice(-8)}@example.com` }))['id']) }),
      'payments.invoices.pay': async (context) => {
        const contactId = await payer(context);
        const made = await context.call('payments.invoices.create', { contactId, lines: [{ description: 'Setup', unitAmount: { amountMicros: 100_000_000, currency: 'USD' }, quantity: 1 }] });
        await context.call('payments.invoices.send', { ids: [made['id']], channels: ['email'] });
        const { rows } = await pools.migrator.query<{ pay_token: string | null }>('SELECT pay_token FROM payments.invoices WHERE id = $1', [made['id']]);
        const token = rows[0]?.pay_token;
        if (!token) throw new Error(`invoice ${String(made['id'])} has no page token after it was sent`);
        return { token };
      },
      'payments.estimates.respond': async (context) => {
        const contactId = await payer(context);
        const made = await context.call('payments.estimates.create', { contactIds: [contactId], lines: [{ description: 'Setup', unitAmount: { amountMicros: 100_000_000, currency: 'USD' }, quantity: 1 }], expiresOn: '2099-01-01' });
        await harness().as('Owner of Harbor', { subAccount: null }).driver('rest').call('wallet.topups.create', { amount: { amountMicros: 1_000_000_000, currency: 'USD' } });
        await context.call('payments.estimates.send', { id: made['id'], channels: ['email'] });
        const { rows } = await pools.migrator.query<{ recipient_tokens: { contactId: string; token: string }[] }>('SELECT recipient_tokens FROM payments.estimates WHERE id = $1', [made['id']]);
        const token = rows[0]?.recipient_tokens.find((t) => t.contactId === contactId)?.token;
        if (!token) throw new Error(`estimate ${String(made['id'])} has no page token for its Contact after it was sent`);
        return { token };
      },
      'payments.orders.fulfil': async ({ input }) => {
        const { rows } = await pools.migrator.query<{ lines: { id: string }[] }>('SELECT lines FROM payments.orders WHERE id = $1', [input['id']]);
        const lineId = rows[0]?.lines[0]?.id;
        if (lineId === undefined) throw new Error(`order ${String(input['id'])} has no line to fulfil`);
        return { lines: [{ lineId, quantity: 1 }] };
      },
      'payments.orders.update': async (context) => {
        const rate = await context.call('payments.shipping.create', { label: 'Courier', countries: ['US'], kind: 'flat', amount: { amountMicros: 5_000_000, currency: 'USD' } });
        const id = await paidOrder(context, { customer: { address: { lines: ['77 Sample Ct'], city: 'Dublin', region: 'OH', postalCode: '43017', country: 'US' } }, shippingRateId: rate['id'] });
        await context.call('payments.shipping.update', { id: rate['id'], active: false });
        return { id };
      },
      'payments.card-links.confirm': async (context) => {
        const contactId = await payer(context);
        const link = await context.call('payments.card-links.create', { contactId });
        return { token: linkToken(String(link['url'])) };
      },
    };
    return {
      tools: moduleTools('payments'),
      exampleFills,
      webhooks: { fake: 'payments.events.receive', 'fake-b': 'payments.events.receive' },
      close: () => {
        closed = true;
        if (cardTimer !== null) clearTimeout(cardTimer);
      },
      makers: {
        'payments.account-sales:sellerAccount': () => readySeller(pools.migrator),
        invoice: async (context) => {
          const contactId = await payer(context);
          const made = await context.call('payments.invoices.create', { contactId, lines: [{ description: 'Setup', unitAmount: { amountMicros: 100_000_000, currency: 'USD' }, quantity: 1 }] });
          return String(made['id']);
        },
        payment: async (context) => {
          const contactId = await payer(context);
          const made = await context.call('payments.invoices.create', { contactId, lines: [{ description: 'Setup', unitAmount: { amountMicros: 100_000_000, currency: 'USD' }, quantity: 1 }] });
          const paid = await context.call('payments.invoices.record-payment', { id: String(made['id']), amount: { amountMicros: 100_000_000, currency: 'USD' }, method: 'cash' });
          return String((paid['payment'] as { id: string }).id);
        },
        document: async (context) => {
          const contactId = await payer(context);
          const body = { format: 1, kind: 'print', body: [{ type: 'heading', props: { text: 'Agreement' } }, { type: 'signature', props: { signer: 'Client' } }] };
          const template = await context.call('payments.documents.templates.create', { title: `Agreement ${newId().slice(-8)}`, body });
          const made = await context.call('payments.documents.create', { templateId: String(template['id']), contactId });
          return String(made['id']);
        },
        payout: async (context) => {
          await readyAccount(context);
          const { rows } = await pools.migrator.query<{ id: string }>(
            `INSERT INTO payments.payouts (sub_account_id, account_id, id, payment_account_id, recipient_name, recipient_email, amount_micros, currency, description, reference_module, reference_id, status, provider_payout_id, created_at, settled_at)
             SELECT s.id, s.account_id, $2, a.id, 'Ada Lovelace', 'ada@example.com', 25000000, 'USD', 'Affiliate commissions', 'affiliates', $3, 'paid', $4, now(), now()
               FROM sub_accounts s JOIN payments.accounts a ON a.account_id = s.account_id AND a.sub_account_id = s.id AND a.status = 'ready' AND a.deleted_at IS NULL
              WHERE s.id = $1 ORDER BY a.id LIMIT 1 RETURNING id::text`,
            [context.subAccountId, newId(), newId(), `po_fake_${newId().slice(-12)}`],
          );
          const id = rows[0]?.id;
          if (id === undefined) throw new Error('the place has no ready Payment account to pay out from');
          return id;
        },
        'payments.subscriptions:subscription': async (context) => {
          const contactId = await payer(context);
          const tag = newId().slice(-8);
          const card = await context.call('payments.cards.save', { contactId, card: 'tok_fake_visa', agreement: 'I agree to future charges.' });
          const plan = await context.call('payments.products.create', {
            name: `Plan ${tag}`,
            prices: [{ amount: { amountMicros: 19_000_000, currency: 'USD' }, recurring: { interval: 'month', every: 1 } }],
          });
          const priceId = (plan['prices'] as { id: string }[] | undefined)?.[0]?.id;
          if (priceId === undefined) throw new Error(`Plan ${tag} has no price`);
          const made = await context.call('payments.subscriptions.create', { contactId, priceId, paymentMethodId: String(card['id']) });
          const id = String((made['subscription'] as { id: string }).id);
          if (context.tool === 'payments.subscriptions.retry') {
            await pools.migrator.query("UPDATE payments.subscriptions SET status = 'past-due', failed_at = now(), retry_count = 0, retrying = false WHERE id = $1", [id]);
          }
          return id;
        },
        'payments.coupons:coupon': async (context) => {
          const made = await context.call('payments.coupons.create', { code: `SAVE${newId().slice(-8).toUpperCase()}`, percentOffBps: 1000 });
          return String(made['id']);
        },
        'payments.payment-link:contact': payer,
        'payments.card-links:contact': payer,
        'payments.checkout-pages:checkout': openCheckout,
        'payments.checkouts:checkout': openCheckout,
        'payments.links:link': async (context) => {
          const priceId = await cataloguePrice(context, `Link kit ${newId().slice(-8)}`, 15_000_000);
          const made = await context.call('payments.links.create', { items: [{ priceId, quantity: 1 }] });
          return String(made['id']);
        },
        'payments.cards:paymentMethod': async (context) => savedCard(context, await payer(context)),
        'payments.subscriptions:price': (context) => recurringPrice(context, `Monthly ${newId().slice(-8)}`),
        'payments.subscriptions:paymentMethod': async (context) => {
          await readyAccount(context);
          const contactId = context.made['contactId'];
          return savedCard(context, typeof contactId === 'string' ? contactId : await payer(context));
        },
        'payments.subscriptions:toPaymentAccount': (context) => secondAccount(context),
        'payments.processing-fees:paymentAccount': async (context) => {
          await readyAccount(context);
          const { accounts } = (await context.call('payments.accounts.list', {})) as { accounts: { id: string; canTakePayments: boolean }[] };
          const ready = accounts.find((a) => a.canTakePayments);
          if (!ready) throw new Error('the place has no ready Payment account');
          return ready.id;
        },
        'payments.inventory:variant': async (context) => {
          await readyAccount(context);
          const tag = newId().slice(-8);
          const product = await context.call('payments.products.create', { name: `Shirt ${tag}`, prices: [{ amount: { amountMicros: 25_000_000, currency: 'USD' } }] });
          const changed = await context.call('payments.products.update', { id: product['id'], options: [{ option: 'Size', values: ['S', 'M'] }], variants: [{ options: { Size: 'S' }, stock: 10 }, { options: { Size: 'M' }, stock: 10 }] });
          const id = (changed['variants'] as { id: string }[] | undefined)?.[0]?.id;
          if (id === undefined) throw new Error(`Shirt ${tag} has no variant`);
          return id;
        },
        'payments.product-reviews:productReview': (context) => productReview(context),
        'payments.product-reviews:review': (context) => productReview(context),
        'payments.product-reviews:reply': (context) => productReview(context),
        'payments.product-reviews:order': async (context) => {
          await context.call('payments.product-reviews.settings.update', { on: true });
          return paidOrder(context);
        },
        'payments.orders:order': async (context) => {
          const checkoutId = await openCheckout(context);
          const paid = await context.call('payments.checkouts.complete', { id: checkoutId, card: 'tok_fake_visa' });
          await drainCards();
          const orderId = typeof paid['orderId'] === 'string' ? paid['orderId'] : (await pools.migrator.query<{ order_id: string | null }>('SELECT order_id::text FROM payments.checkouts WHERE id = $1', [checkoutId])).rows[0]?.order_id;
          if (typeof orderId !== 'string') throw new Error(`checkout ${checkoutId} made no order: ${JSON.stringify(paid)}`);
          return orderId;
        },
        'payments.cards:card': async (context) => savedCard(context, await payer(context)),
        'payments.cards:contact': async (context) => {
          const contactId = await payer(context);
          await savedCard(context, contactId);
          return contactId;
        },
        'payments.upsells:checkout': async (context) => {
          await readyAccount(context);
          const tag = newId().slice(-8);
          const email = `upsell-${tag}@example.com`;
          await context.call('contacts.create', { firstName: `Buyer ${tag}`, email });
          const priceOf = async (name: string, amountMicros: number) => {
            const made = await context.call('payments.products.create', { name, prices: [{ amount: { amountMicros, currency: 'USD' } }] });
            const id = (made['prices'] as { id: string }[] | undefined)?.[0]?.id;
            if (id === undefined) throw new Error(`${name} has no price`);
            return id;
          };
          const bought = await priceOf(`Kit ${tag}`, 20_000_000);
          const offered = await priceOf(`Extra ${tag}`, 10_000_000);
          const checkout = await context.call('payments.checkouts.create', { items: [{ priceId: bought, quantity: 1 }], customer: { email }, upsell: [offered] });
          const id = String(checkout['id']);
          await context.call('payments.checkouts.complete', { id, card: 'tok_fake_visa' });
          for (let tries = 0; tries < 100; tries++) {
            await drainCards();
            const { rows } = await pools.migrator.query(
              'SELECT 1 FROM payments.checkouts c JOIN payments.card_links l ON l.sub_account_id = c.sub_account_id AND l.account_id = c.account_id AND l.id = c.card_link_id WHERE c.id = $1 AND l.card_id IS NOT NULL',
              [id],
            );
            if (rows.length > 0) return id;
            await new Promise((resolve) => setTimeout(resolve, 50));
          }
          throw new Error('the fake provider never saved the card the checkout was paid with');
        },
      },
    };
  },
});
