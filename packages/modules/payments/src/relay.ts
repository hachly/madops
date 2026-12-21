// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { createHmac } from 'node:crypto';
import { ProviderRefusal, type PaymentProvider, type SubscriptionCheckouts } from '@mados/payment-providers';
import type { Pool } from 'pg';
import { eventPaymentAccount } from './tools/events.ts';
import { defineSeam, type RelayConnector, type RelayFailure, type RelayRefusal, type Seam } from '@mados/relay';

type Account = Pick<PaymentProvider, 'connect' | 'charge' | 'refund' | 'saveCard' | 'startCardSetup' | 'confirmCardSetup'>;
type Optional = Required<Pick<PaymentProvider, 'checkTaxId' | 'payout' | 'findCharge' | 'cancelCharge' | 'findRefund'>>;

export interface RelayedPayments extends Account, Optional {
  currencies(o: { providerAccountId: string }): Promise<readonly string[]>;
  countries(o: Record<string, never>): Promise<readonly string[] | null>;
  tax(o: Parameters<NonNullable<PaymentProvider['tax']>>[0] & { providerAccountId: string }): Promise<{ amountMicros: number; rateBps: number }>;
  subscriptionStart: SubscriptionCheckouts['start'];
  subscriptionEnd: SubscriptionCheckouts['end'];
  subscriptionChange: NonNullable<SubscriptionCheckouts['change']>;
  subscriptionResume: NonNullable<SubscriptionCheckouts['resume']>;
}

const METHODS = [
  'connect',
  'charge',
  'refund',
  'saveCard',
  'startCardSetup',
  'confirmCardSetup',
  'currencies',
  'countries',
  'tax',
  'checkTaxId',
  'payout',
  'findCharge',
  'cancelCharge',
  'findRefund',
  'subscriptionStart',
  'subscriptionEnd',
  'subscriptionChange',
  'subscriptionResume',
] as const;

export const PAYMENT_EVENT = 'payments.events.receive';
export interface RelayedPaymentEvent {
  provider: string;
  providerAccountId: string;
  payload: string;
}

const NOT_FINAL = new Set(['action_required', 'processing', 'pending']);

export function paymentsSeam(provider: string): Seam<RelayedPayments> {
  return defineSeam<RelayedPayments>(`payments.provider.${provider}`, METHODS, {
    open(_method, answer) {
      if (!answer.ok) return true;
      const value = answer.value as { status?: unknown; check?: unknown } | null;
      return (typeof value?.status === 'string' && NOT_FINAL.has(value.status)) || (value?.check !== null && value?.check !== undefined);
    },
  });
}

export interface RelayPaymentsOptions {
  shape: Pick<PaymentProvider, 'id' | 'title' | 'methods'> & { chargeKeepsCard?: boolean; subscriptions?: boolean; needsCountry?: boolean };
  provider: string;
  signingSecret: (providerAccountId: string | null) => string;
  cardFields: (o: { providerAccountId: string; setupId: string }) => { url: string } | null;
  serves: () => boolean;
}

function keyOf(seam: string, method: string, args: readonly unknown[]): string | undefined {
  const key = (args[0] as { idempotencyKey?: unknown } | null | undefined)?.idempotencyKey;
  return typeof key === 'string' && key !== '' ? `${seam}:${method}:${key}` : undefined;
}

export function relayPaymentProvider(connector: RelayConnector, options: RelayPaymentsOptions): PaymentProvider {
  const seam = paymentsSeam(options.provider);
  const asked = connector.seam(seam, {
    key: (method, args) => keyOf(seam.name, method, args),
    subAccount: (method, args) => (method === 'connect' ? ((args[0] as { subAccountId?: string | null } | undefined)?.subAccountId ?? undefined) : undefined),
    revive: (failure: RelayFailure) => (failure.name === 'ProviderRefusal' ? new ProviderRefusal(failure.code ?? 'refused', failure.message) : Object.assign(new Error(failure.message), { name: failure.name })),
    refused: (refusal: RelayRefusal) => new ProviderRefusal(`relay_${refusal.code ?? String(refusal.status)}`, refusal.message),
  });
  const { shape } = options;
  return {
    id: shape.id,
    title: shape.title,
    methods: shape.methods,
    ...(shape.chargeKeepsCard === undefined ? {} : { chargeKeepsCard: shape.chargeKeepsCard }),
    ...(shape.needsCountry === undefined ? {} : { needsCountry: shape.needsCountry }),
    countries: () => asked.countries({}).catch(() => null),
    offered: () => options.serves(),
    connect: (o) => asked.connect(o),
    charge: (request) => asked.charge(request),
    refund: (o) => asked.refund(o),
    saveCard: (o) => asked.saveCard(o),
    startCardSetup: (o) => asked.startCardSetup(o),
    confirmCardSetup: (o) => asked.confirmCardSetup(o),
    cardFields(o) {
      const fields = options.cardFields(o);
      if (fields === null) throw new ProviderRefusal('relay_card_fields', 'The relay has not said where its card fields are yet; try again in a moment.');
      return fields;
    },
    signingSecret: options.signingSecret,
    currencies: (providerAccountId) => asked.currencies({ providerAccountId }),
    tax: (o) => (typeof o.providerAccountId === 'string' ? asked.tax({ ...o, providerAccountId: o.providerAccountId }) : Promise.resolve({ amountMicros: 0, rateBps: 0 })),
    checkTaxId: (o) => asked.checkTaxId(o),
    payout: (o) => asked.payout(o),
    findCharge: (o) => asked.findCharge(o),
    cancelCharge: (o) => asked.cancelCharge(o),
    findRefund: (o) => asked.findRefund(o),
    ...(shape.subscriptions
      ? { subscriptions: { start: (o) => asked.subscriptionStart(o), end: (o) => asked.subscriptionEnd(o), change: (o) => asked.subscriptionChange(o), resume: (o) => asked.subscriptionResume(o) } }
      : {}),
  };
}

export function servedPayments(adapter: PaymentProvider): RelayedPayments {
  const lacks = (what: string) => (): never => {
    throw new ProviderRefusal('not_offered', `${adapter.title} does not ${what} here.`);
  };
  const subscriptions = adapter.subscriptions;
  return {
    connect: (o) => adapter.connect(o),
    charge: (request) => adapter.charge(request),
    refund: (o) => adapter.refund(o),
    saveCard: (o) => adapter.saveCard(o),
    startCardSetup: (o) => adapter.startCardSetup(o),
    confirmCardSetup: (o) => adapter.confirmCardSetup(o),
    currencies: (o) => adapter.currencies(o.providerAccountId),
    countries: () => adapter.countries?.() ?? Promise.resolve(null),
    tax: (o) => adapter.tax?.(o) ?? Promise.resolve({ amountMicros: 0, rateBps: 0 }),
    checkTaxId: (o) => adapter.checkTaxId?.(o) ?? Promise.resolve(null),
    payout: (o) => adapter.payout?.(o) ?? Promise.reject(new ProviderRefusal('not_offered', `${adapter.title} pays nothing out here.`)),
    findCharge: (o) => adapter.findCharge?.(o) ?? Promise.resolve(null),
    cancelCharge: (o) => adapter.cancelCharge?.(o) ?? Promise.reject(new ProviderRefusal('not_offered', `${adapter.title} calls no charge off here.`)),
    findRefund: (o) => adapter.findRefund?.(o) ?? Promise.resolve(null),
    subscriptionStart: (o) => (subscriptions ? subscriptions.start(o) : Promise.resolve().then(lacks('run subscriptions'))),
    subscriptionEnd: (o) => (subscriptions ? subscriptions.end(o) : Promise.resolve()),
    subscriptionChange: (o) => subscriptions?.change?.(o) ?? Promise.resolve({ changed: false }),
    subscriptionResume: (o) => subscriptions?.resume?.(o) ?? Promise.resolve({ resumed: false }),
  };
}

export interface RelayPaymentEventsOptions {
  system: Pool;
  provider: string;
  providerId: string;
  secret: (providerAccountId: string) => string;
  deliver: (body: string) => Promise<Response>;
  ownAccount?: () => Promise<string | null> | string | null;
  platformSecret?: string;
}

export function relayPaymentEvents(options: RelayPaymentEventsOptions): (body: string) => Promise<Response> {
  return async (body) => {
    let event: Partial<RelayedPaymentEvent>;
    try {
      event = JSON.parse(body) as Partial<RelayedPaymentEvent>;
    } catch {
      return Response.json({ error: 'The event is not JSON.' }, { status: 400 });
    }
    if (event.provider !== options.provider || typeof event.providerAccountId !== 'string' || event.providerAccountId === '' || typeof event.payload !== 'string') {
      return Response.json({ error: 'The event names no connected account.' }, { status: 400 });
    }
    if (options.ownAccount !== undefined && (await options.ownAccount()) === event.providerAccountId) {
      const signature = createHmac('sha256', options.platformSecret ?? options.secret(PLATFORM_PAYMENT_ACCOUNT)).update(event.payload, 'utf8').digest('hex');
      return options.deliver(JSON.stringify({ provider: options.providerId, paymentAccountId: PLATFORM_PAYMENT_ACCOUNT, payload: event.payload, signature }));
    }
    const paymentAccountId = await eventPaymentAccount(options.system, options.providerId, event.providerAccountId);
    if (paymentAccountId === null) return Response.json({ data: { applied: false } });
    const signature = createHmac('sha256', options.secret(event.providerAccountId)).update(event.payload, 'utf8').digest('hex');
    return options.deliver(JSON.stringify({ provider: options.providerId, paymentAccountId, payload: event.payload, signature }));
  };
}

export const PLATFORM_PAYMENT_ACCOUNT = 'platform';

export function ownBusinessPayments(relayed: PaymentProvider, account: () => string | null): PaymentProvider {
  const own = (named: string | null | undefined): string => {
    if (named !== PLATFORM_PAYMENT_ACCOUNT && named !== null && named !== undefined) return named;
    const opened = account();
    if (opened === null) throw new ProviderRefusal('provider_unavailable', "This install's own payment account at its relay is not opened yet: open it in the Relay settings.");
    return opened;
  };
  return new Proxy(relayed, {
    get(target, name) {
      const value = Reflect.get(target, name) as unknown;
      if (typeof value !== 'function' || name === 'signingSecret' || name === 'offered') return value;
      return (o: unknown, ...rest: unknown[]) => {
        const call = value as (...args: unknown[]) => unknown;
        if (name === 'currencies') return call.call(target, own(o as string), ...rest);
        if (o !== null && typeof o === 'object' && 'providerAccountId' in o) return call.call(target, { ...o, providerAccountId: own((o as { providerAccountId?: string | null }).providerAccountId) }, ...rest);
        return call.call(target, o, ...rest);
      };
    },
  });
}
