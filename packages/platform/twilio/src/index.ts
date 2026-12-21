// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { createHmac } from 'node:crypto';
import type { ProviderConnection } from '@mados/db';
import type { SendProvider } from '@mados/engine';
import type { Pool } from 'pg';
import { createClient, type TwilioClient, type TwilioHost } from './client.ts';
import { textRoutes, textUrls, type FrontRoute } from './front.ts';
import type { Transport } from './http.ts';
import { messagesProvider } from './messages.ts';
import { sendersPart } from './senders.ts';
import { numbersPart } from './numbers.ts';
import { createStore, type Store } from './store.ts';
import { reviewsPart } from './reviews.ts';
import { tokensPart } from './tokens.ts';
import { unheldPart } from './unheld.ts';
import { ownPart, type OwnVerdict } from './own.ts';
import { voicePart } from './voice.ts';
import { twilioBilledOn, type BilledRecord } from './billing.ts';
import { ecbRates, type Exchange } from './fx.ts';
import { numberPrices } from './pricing.ts';
import { twilioRates, type RatesRead } from './rates.ts';
import { twilioFeesOn, type SubaccountFee } from './usage.ts';

export { createClient } from './client.ts';
export { Unanswered, type HttpAnswer, type HttpRequest } from './http.ts';
export { verifiedPost } from './front.ts';
export { VoiceParams, twilioSignature } from './params.ts';
export { REVIEWS_PATH, TEXTS_PATH, TEXT_STATUS_PATH, VOICE_PATH } from './paths.ts';
export { numberPrices } from './pricing.ts';
export { feeKindOf, feesOf, type UsageRecordJson } from './usage.ts';
export { createStore, type Store } from './store.ts';
export { twilioRates, type ImportedRate, type RatesRead } from './rates.ts';

export interface TwilioParent {
  accountSid: string;
  username: string;
  password: string;
  isvProfile: string | null;
}

export interface TwilioSettings extends TwilioParent {
  portingEnabled?: boolean;
  mockBrands?: boolean;
  light: TwilioParent | null;
  noticesEmail: string | null;
  campaignUpdates?: boolean;
}

export interface TwilioOptions {
  settings: TwilioSettings;
  system: Pool;
  hookBase: string;
  numbersKey: Buffer;
  monthlyPrice: (type: 'local' | 'mobile' | 'toll-free', country: string) => number;
  findConnection: (provider: string, ref: string) => Promise<ProviderConnection | null>;
  deliver: (path: string, body: string) => Promise<Response>;
  onError?: (error: unknown) => void;
  sipLogin?: (address: string) => { username: string; password: string } | null;
  holdMusic?: string;
  hosts?: Partial<Record<TwilioHost, string>>;
  transport?: Transport;
  exchange?: Exchange;
}

export interface Twilio {
  client: TwilioClient;
  store: Store;
  carrier: TwilioCarrier;
  numberWebhooks: { secret(number: string): string; urls(path: string): Promise<readonly string[]> };
  sendProviders: Readonly<Record<string, SendProvider>>;
  routes: readonly FrontRoute[];
  sweepReviews(accountSid?: string): Promise<void>;
  sweepNumbers(): Promise<void>;
  inheritDialing(): Promise<void>;
  ownAccount(keys: Readonly<Record<string, string>>): Promise<OwnVerdict>;
  billedOn(day: string): Promise<BilledRecord[]>;
  feesOn(day: string): Promise<SubaccountFee[]>;
  rates: { readonly provider: 'twilio'; read(): Promise<RatesRead> };
}

const PROVIDER_NAME = 'twilio';

type Numbers = ReturnType<typeof numbersPart>;
type Voice = ReturnType<typeof voicePart>['carrier'];
type Tokens = Pick<ReturnType<typeof tokensPart>, 'softphoneToken'>;
type Reviews = ReturnType<typeof reviewsPart>['carrier'];
type Senders = ReturnType<typeof sendersPart>;

export interface TwilioCarrier extends Numbers, Voice, Tokens, Reviews, Senders {
  readonly provider: string;
  readonly soleProprietorConfirms: 'reply';
  whatsAppNumber(number: string, account: string): Promise<{ ok: true; ref: string } | { ok: false; reason: string }>;
  whatsAppCallPermission(user: string, business: string): Promise<boolean>;
  requestWhatsAppCallPermission(user: string, business: string): Promise<{ ok: true } | { ok: false; reason: string }>;
  portOutPin(ref: string): Promise<string | { ok: false; reason: string }>;
}

export function numberSecret(key: Buffer, number: string): string {
  return createHmac('sha256', key).update(`twilio-number\u0000${number}`).digest('hex');
}

export function createTwilio(options: TwilioOptions): Twilio {
  const { settings } = options;
  const store = createStore(options.system);
  const light = settings.light;
  const parents = new Map<string, string>();
  const parentOf = async (account: string): Promise<string> => {
    if (account === settings.accountSid || account === light?.accountSid) return account;
    const known = parents.get(account);
    if (known !== undefined) return known;
    const found = (await store.parentOf(account)) ?? settings.accountSid;
    parents.set(account, found);
    return found;
  };
  const signIn = async (account: string) => {
    const parent = await parentOf(account);
    if (light !== null && parent === light.accountSid) return light;
    if (parent !== account) return null;
    const token = (await options.findConnection(PROVIDER_NAME, account))?.secrets[0];
    return token === undefined ? null : { username: account, password: token };
  };
  const client = createClient({
    credentials: settings,
    ...(light ? { parents: [light] } : {}),
    signIn,
    ...(options.hosts ? { hosts: options.hosts } : {}),
    ...(options.transport ? { transport: options.transport } : {}),
  });
  const texts = messagesProvider({ client, store, hookBase: options.hookBase });
  const voice = voicePart({
    client,
    store,
    hookBase: options.hookBase,
    findConnection: options.findConnection,
    deliver: options.deliver,
    ...(options.onError ? { onError: options.onError } : {}),
    ...(options.sipLogin ? { sipLogin: options.sipLogin } : {}),
    ...(options.holdMusic ? { holdMusic: options.holdMusic } : {}),
  });
  const tokens = tokensPart({ client });
  const exchange = options.exchange ?? ecbRates();
  const prices = numberPrices(client, Date.now, exchange);
  const numbers = numbersPart({ client, store, hookBase: options.hookBase, monthlyPrice: options.monthlyPrice, priceNow: (type, country) => prices.month(type, country), makeKey: (account) => tokens.makeKey(account), lightParent: light?.accountSid ?? null, parentOf, ...(options.onError ? { onError: options.onError } : {}), token: async (account) => (await options.findConnection(PROVIDER_NAME, account))?.secrets[0] ?? null });
  const reviews = reviewsPart({
    noticesEmail: settings.noticesEmail,
    portingEnabled: settings.portingEnabled ?? true,
    mockBrands: settings.mockBrands === true,
    campaignUpdates: settings.campaignUpdates === true,
    parentOf,
    takeNumber: (number, account) => numbers.buy(number, { account, bundleRef: null }),
    client,
    store,
    hookBase: options.hookBase,
    isvProfile: async (account) => (light !== null && (await parentOf(account)) === light.accountSid ? light.isvProfile : settings.isvProfile),
    findConnection: options.findConnection,
    deliver: options.deliver,
    ...(options.onError ? { onError: options.onError } : {}),
  });
  const own = ownPart({ client, store, hookBase: options.hookBase, remember: (account) => parents.set(account, account) });
  const senders = sendersPart({ client, store, findConnection: options.findConnection });
  const unheld = unheldPart({
    client,
    store,
    findConnection: options.findConnection,
    deliver: options.deliver,
    ...(options.onError ? { onError: options.onError } : {}),
    ...(options.onError ? { onReleased: (number: string, account: string) => options.onError?.(new Error(`twilio: released ${number} in ${account}, sold to us but held by no Sub-account`)) } : {}),
  });
  const carrier: TwilioCarrier = {
    provider: PROVIDER_NAME,
    soleProprietorConfirms: 'reply',
    ...numbers,
    ...voice.carrier,
    softphoneToken: (account, userId, key) => tokens.softphoneToken(account, userId, key),
    ...reviews.carrier,
    ...senders,
    whatsAppNumber: () => Promise.resolve({ ok: false as const, reason: 'WhatsApp calls are not set up with the carrier yet.' }),
    whatsAppCallPermission: () => Promise.resolve(false),
    requestWhatsAppCallPermission: () => Promise.resolve({ ok: false as const, reason: 'WhatsApp calls are not set up with the carrier yet.' }),
    async portOutPin(ref) {
      const held = await store.numberByRef(ref);
      const accountNumber = held === null ? null : held.accountSid.slice(-8);
      return {
        ok: false as const,
        reason: `Our carrier gives no port-out PIN for a number here. To move it, ask your new carrier to start the port${accountNumber === null ? '' : ` with the account number ${accountNumber}`}, the business name and address on the number; if they need a PIN (US local numbers), contact support and we get it from the carrier for you.`,
      };
    },
  };
  return {
    client,
    store,
    carrier,
    numberWebhooks: {
      secret: (number) => numberSecret(options.numbersKey, number),
      urls: () => Promise.resolve(textUrls(options.hookBase)),
    },
    sendProviders: { sms: texts, mms: texts },
    routes: [...textRoutes({ client, store, hookBase: options.hookBase, findConnection: options.findConnection, deliver: options.deliver, ...(options.onError ? { onError: options.onError } : {}) }), ...voice.routes, ...reviews.routes],
    sweepReviews: (accountSid) => reviews.sweep(accountSid),
    sweepNumbers: () => unheld.sweep(),
    inheritDialing: () => numbers.inheritDialingAll(),
    ownAccount: (keys) => own.connect(keys),
    billedOn: twilioBilledOn(client, options.system, exchange),
    feesOn: twilioFeesOn(client, options.system, exchange),
    rates: twilioRates(client, { exchange }),
  };
}
