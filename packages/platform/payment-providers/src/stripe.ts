// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { createHmac, randomUUID, timingSafeEqual } from 'node:crypto';
import { CARD_FIELDS_CHECKED, CARD_FIELDS_ERROR, CARD_FIELDS_HEIGHT, CARD_FIELDS_TOKEN, CARD_FIELDS_TOKENIZE, escapeHtml, withDetails } from '@mados/shared';
import {
  PROVIDER_BUSY,
  ProviderRefusal,
  type ChargeAnswer,
  type ChargeRequest,
  type FoundCharge,
  type PayerCheck,
  type PaymentMatch,
  type PaymentProvider,
  type ProviderEvent,
  type ProviderPrice,
  type ProviderProduct,
  type SaveCardAnswer,
  type SavedCardDetails,
  type SubscriptionCheckouts,
  type SubscriptionReference,
  type TaxAddress,
} from './index.ts';

const REFUND_FAILURES: Readonly<Record<string, string>> = {
  lost_or_stolen_card: "The customer's card was reported lost or stolen, so their bank could not take the refund. Refund them another way, such as by bank transfer.",
  expired_or_canceled_card: "The customer's card has expired or was cancelled, so their bank could not take the refund. Refund them another way, such as by bank transfer.",
  charge_for_pending_refund_disputed: 'The customer disputed this payment, so it cannot be refunded now. Answer the dispute instead.',
  insufficient_funds: 'The Payment account does not hold enough to make the refund. Add funds to it, then refund again.',
  declined: "The customer's bank declined the refund. Try again later, or refund them another way.",
  merchant_request: "The refund was cancelled at the business's own request.",
};
function refundFailure(code: string | null): string {
  return withDetails((code === null ? undefined : REFUND_FAILURES[code]) ?? 'The refund could not be made. Try again, or refund the customer another way.', code);
}

export const STRIPE_API_VERSION = '2026-10-28.endive';
const STRIPE_JS = 'https://js.stripe.com/endive/stripe.js';
export const STRIPE_HOOKS = '/hooks/stripe';
const PLATFORM = 'platform';
const FRESH_CARD_MS = 60 * 60 * 1000;
const ONBOARDING_LINK_MS = 30 * 24 * 3_600_000;
const CHECK_LINK_MS = 7 * 24 * 3_600_000;

export interface StripeOptions {
  secretKey: string;
  publishableKey: string;
  hookBase: string;
  eventSecret: string;
  linkKey: Uint8Array;
  tax?: boolean;
  apiVersion?: string;
  apiBase?: string;
  fetch: (url: string, init: RequestInit) => Promise<Response>;
  timeoutMs?: number;
  now?: () => number;
}

export interface StripeInbound {
  providerAccountId: string;
  event: ProviderEvent;
}

export interface StripeProvider extends PaymentProvider {
  readEvent(event: unknown, scope: 'account' | 'connect'): Promise<StripeInbound | null>;
  onboarding(token: string, back?: string): Promise<string | null>;
  onboardingAccount(token: string): string | null;
  fieldsPage(account: string, currency: string, country?: string | null): { html: string; headers: Record<string, string> };
  checkPage(token: string): Promise<{ html: string; headers: Record<string, string> } | null>;
}

const ZERO_DECIMAL = new Set(['BIF', 'CLP', 'DJF', 'GNF', 'JPY', 'KMF', 'KRW', 'MGA', 'PYG', 'RWF', 'VND', 'VUV', 'XAF', 'XOF', 'XPF']);
const THREE_DECIMAL = new Set(['BHD', 'JOD', 'KWD', 'OMR', 'TND']);

function stripeUnit(currency: string): number {
  if (ZERO_DECIMAL.has(currency)) return 1_000_000;
  if (THREE_DECIMAL.has(currency)) return 1_000;
  return 10_000;
}

export function toStripeAmount(amountMicros: number, currency: string): number {
  const code = currency.toUpperCase();
  const unit = stripeUnit(code);
  const whole = THREE_DECIMAL.has(code) ? 10_000 : unit;
  if (!Number.isSafeInteger(amountMicros) || amountMicros <= 0 || amountMicros % whole !== 0) {
    throw new ProviderRefusal('invalid_amount', `The payment provider cannot take ${amountMicros / 1_000_000} ${code} exactly.`);
  }
  return amountMicros / unit;
}

export function fromStripeAmount(amount: unknown, currency: string): number {
  return typeof amount === 'number' && Number.isSafeInteger(amount) ? amount * stripeUnit(currency.toUpperCase()) : 0;
}

type Json = Record<string, unknown>;

const rec = (v: unknown): Json => (v !== null && typeof v === 'object' && !Array.isArray(v) ? (v as Json) : {});
const str = (v: unknown): string | null => (typeof v === 'string' && v !== '' ? v : null);
const idOf = (v: unknown): string | null => str(v) ?? str(rec(v)['id']);

function stripeId(prefix: string, id: string): string {
  if (!new RegExp(`^${prefix}_[A-Za-z0-9_]+$`).test(id)) throw new ProviderRefusal('invalid_request', 'The payment provider does not know this payment.');
  return id;
}

const scalar = (v: unknown): string => (typeof v === 'string' ? v : typeof v === 'number' || typeof v === 'boolean' ? String(v) : '');

export function stripeForm(params: Json, prefix = '', out: [string, string][] = []): [string, string][] {
  for (const [key, value] of Object.entries(params)) {
    if (value === undefined || value === null) continue;
    const name = prefix === '' ? key : `${prefix}[${key}]`;
    if (Array.isArray(value)) {
      value.forEach((item: unknown, i) => {
        if (item !== null && typeof item === 'object') stripeForm(item as Json, `${name}[${i}]`, out);
        else out.push([`${name}[${i}]`, scalar(item)]);
      });
    } else if (typeof value === 'object') stripeForm(value as Json, name, out);
    else out.push([name, scalar(value)]);
  }
  return out;
}

interface Ask {
  account?: string;
  form?: Json;
  json?: Json;
  idempotencyKey?: string;
}

class StripeUnknown extends Error {
  constructor(message: string) {
    super(message);
    this.name = 'StripeUnknown';
  }
}

class StripeHeld extends Error {
  readonly intent: Json;
  constructor(intent: Json) {
    super('The payment waits for the payer to pass their bank check.');
    this.name = 'StripeHeld';
    this.intent = intent;
  }
}

function refusalWords(status: number, error: Json): string {
  const message = str(error['message']);
  if (status === 401 || status === 403) return 'Payments are not set up correctly on this server; nothing was charged.';
  if (status === 429) return 'The payment provider is busy; nothing was charged. Try again in a moment.';
  return message ?? 'The payment provider refused.';
}

function errorOf(status: number, body: unknown): Error {
  const error = rec(rec(body)['error']);
  const type = str(error['type']);
  const held = rec(error['payment_intent']);
  if (status === 402 && (error['code'] === 'authentication_required' || error['decline_code'] === 'authentication_required') && str(held['id']) !== null) return new StripeHeld(held);
  if (status >= 500 || status === 409 || type === 'idempotency_error' || type === 'api_error') return new StripeUnknown(`Stripe answered ${status}${type ? ` (${type})` : ''}`);
  if (status === 402 || status === 400 || status === 401 || status === 403 || status === 404 || status === 429) {
    const code = status === 429 ? PROVIDER_BUSY : (str(error['decline_code']) ?? str(error['code']) ?? (status === 401 || status === 403 ? 'provider_unavailable' : 'invalid_request'));
    return new ProviderRefusal(code, refusalWords(status, error));
  }
  return new StripeUnknown(`Stripe answered ${status}`);
}

function b64(buffer: Buffer): string {
  return buffer.toString('base64url');
}

function sign(key: Uint8Array, text: string): string {
  return b64(createHmac('sha256', key).update(text).digest());
}

function fieldsScript(publishableKey: string, account: string, currency: string, country: string | null): string {
  const config = JSON.stringify({ key: publishableKey, account: account === PLATFORM ? null : account, currency: currency.toLowerCase(), country }).replace(/</g, '\\u003c');
  return `(() => {
  const config = ${config};
  const stripe = Stripe(config.key, config.account ? { stripeAccount: config.account } : {});
  const elements = stripe.elements({ mode: 'setup', currency: config.currency, paymentMethodCreation: 'manual', allowedPaymentMethodTypes: ['card'] });
  elements.create('payment', { layout: 'tabs', wallets: { link: 'never' }, ...(config.account ? { terms: { card: 'never' } } : {}), ...(config.country ? { defaultValues: { billingDetails: { address: { country: config.country } } } } : {}) }).mount('#fields');
  const answer = (message) => parent.postMessage(message, '*');
  new ResizeObserver(() => answer({ type: ${JSON.stringify(CARD_FIELDS_HEIGHT)}, height: Math.ceil(document.documentElement.scrollHeight) })).observe(document.body);
  addEventListener('message', async (event) => {
    if (event.source !== parent || !event.data || event.data.type !== ${JSON.stringify(CARD_FIELDS_TOKENIZE)}) return;
    const submitted = await elements.submit();
    if (submitted.error) return answer({ type: ${JSON.stringify(CARD_FIELDS_ERROR)}, message: submitted.error.message });
    const made = await stripe.createPaymentMethod({ elements });
    if (made.error) return answer({ type: ${JSON.stringify(CARD_FIELDS_ERROR)}, message: made.error.message });
    answer({ type: ${JSON.stringify(CARD_FIELDS_TOKEN)}, token: made.paymentMethod.id });
  });
})();`;
}

function checkScript(config: { key: string; account: string | null; secret: string | null; run: 'next' | 'confirm' | 'done' | 'over'; paymentMethod: string | null; message: string | null }): string {
  const data = JSON.stringify(config).replace(/</g, '\\u003c');
  return `(() => {
  const config = ${data};
  const framed = window.parent !== window;
  const said = document.getElementById('said');
  const button = document.getElementById('go');
  const tell = (ok, message) => {
    if (framed) parent.postMessage(ok ? { type: ${JSON.stringify(CARD_FIELDS_CHECKED)}, ok: true } : { type: ${JSON.stringify(CARD_FIELDS_CHECKED)}, ok: false, message: message || 'Your bank did not confirm it.' }, '*');
    said.textContent = ok ? 'Your bank confirmed it. You can close this page.' : (message || 'Your bank did not confirm it.');
    button.hidden = true;
  };
  if (config.run === 'done') return tell(true);
  if (config.run === 'over') return tell(false, config.message);
  const stripe = Stripe(config.key, config.account ? { stripeAccount: config.account } : {});
  const run = async () => {
    button.disabled = true;
    const answer = config.run === 'confirm'
      ? await stripe.confirmCardPayment(config.secret, { payment_method: config.paymentMethod })
      : await stripe.handleNextAction({ clientSecret: config.secret });
    if (answer.error) return tell(false, answer.error.message);
    const intent = answer.paymentIntent || answer.setupIntent;
    const status = intent ? intent.status : null;
    tell(status === 'succeeded' || status === 'processing' || status === 'requires_capture', null);
  };
  if (framed) run();
  else button.addEventListener('click', run);
})();`;
}

function shownAmount(micros: number, currency: string): string {
  try {
    return new Intl.NumberFormat('en', { style: 'currency', currency }).format(micros / 1_000_000);
  } catch {
    return `${micros / 1_000_000} ${currency}`;
  }
}

function stripePageHeaders(nonce: string): Record<string, string> {
  return {
    'content-type': 'text/html; charset=utf-8',
    'cache-control': 'no-store',
    'content-security-policy': `default-src 'none'; script-src 'nonce-${nonce}' https://js.stripe.com https://*.js.stripe.com; frame-src https://js.stripe.com https://*.js.stripe.com https://hooks.stripe.com; connect-src https://api.stripe.com https://*.stripe.com; img-src https://*.stripe.com data:; style-src 'unsafe-inline'; base-uri 'none'; form-action 'none'; frame-ancestors https:`,
    'referrer-policy': 'no-referrer',
  };
}

const COUNTRIES_KEPT_MS = 86_400_000;
const COUNTRIES_RETRY_MS = 300_000;

export function stripeProvider(options: StripeOptions): StripeProvider {
  const api = (options.apiBase ?? 'https://api.stripe.com').replace(/\/+$/, '');
  const hooks = `${options.hookBase.replace(/\/+$/, '')}${STRIPE_HOOKS}`;
  const version = options.apiVersion ?? STRIPE_API_VERSION;
  const send = options.fetch;
  const now = options.now ?? Date.now;
  const timeoutMs = options.timeoutMs ?? 30_000;
  const live = /^(sk|rk)_live_/.test(options.secretKey);
  const currencyCache = new Map<string, { at: number; currencies: readonly string[] }>();
  let countryRead: { until: number; read: Promise<readonly string[] | null> } | null = null;
  async function readCountries(): Promise<readonly string[] | null> {
    try {
      const found: string[] = [];
      let after: string | null = null;
      for (let page = 0; page < 10; page++) {
        const answer: Json = await request('GET', '/v1/country_specs', { form: { limit: 100, ...(after === null ? {} : { starting_after: after }) } });
        const data = Array.isArray(answer['data']) ? answer['data'] : [];
        for (const spec of data) {
          const id = str(rec(spec)['id']);
          if (id !== null && /^[A-Za-z]{2}$/.test(id)) found.push(id.toUpperCase());
        }
        const last = str(rec(data.at(-1))['id']);
        if (answer['has_more'] !== true || last === null) break;
        after = last;
      }
      return found.length > 0 ? found : null;
    } catch {
      return null;
    }
  }
  const accountReads = new Map<string, { until: number; read: Promise<Json | null> }>();

  function readAccount(providerAccountId: string): Promise<Json | null> {
    const kept = accountReads.get(providerAccountId);
    if (kept && now() < kept.until) return kept.read;
    const read = (async (): Promise<Json | null> => {
      try {
        return await request('GET', providerAccountId === PLATFORM ? '/v1/account' : `/v1/accounts/${stripeId('acct', providerAccountId)}`);
      } catch {
        return null;
      }
    })();
    const entry = { until: Number.POSITIVE_INFINITY, read };
    accountReads.set(providerAccountId, entry);
    void read.then((account) => {
      if (accountReads.get(providerAccountId) !== entry) return;
      if (account === null) accountReads.delete(providerAccountId);
      else entry.until = now() + (account['details_submitted'] === true ? 3_600_000 : 60_000);
    });
    return read;
  }

  async function request(method: 'GET' | 'POST' | 'DELETE', path: string, ask: Ask = {}): Promise<Json> {
    const headers: Record<string, string> = { authorization: `Bearer ${options.secretKey}`, 'stripe-version': version };
    if (ask.account !== undefined && ask.account !== PLATFORM) headers['stripe-account'] = ask.account;
    if (ask.idempotencyKey !== undefined) headers['idempotency-key'] = ask.idempotencyKey;
    let url = `${api}${path}`;
    let body: string | undefined;
    if (method === 'GET' || method === 'DELETE') {
      const query = new URLSearchParams(stripeForm(ask.form ?? {})).toString();
      if (query !== '') url += `?${query}`;
    } else if (ask.json !== undefined) {
      headers['content-type'] = 'application/json';
      body = JSON.stringify(ask.json);
    } else {
      headers['content-type'] = 'application/x-www-form-urlencoded';
      body = new URLSearchParams(stripeForm(ask.form ?? {})).toString();
    }
    const answer = await send(url, { method, headers, ...(body === undefined ? {} : { body }), signal: AbortSignal.timeout(timeoutMs) });
    const text = await answer.text();
    let parsed: unknown;
    try {
      parsed = text === '' ? null : JSON.parse(text);
    } catch {
      parsed = null;
    }
    if (answer.ok) return rec(parsed);
    throw errorOf(answer.status, parsed);
  }

  async function readFirst(path: string, account: string): Promise<Json> {
    try {
      return await request('GET', path, { account });
    } catch (error) {
      if (error instanceof ProviderRefusal) throw error;
      throw new ProviderRefusal('provider_unavailable', 'The payment provider could not be reached, so nothing was charged or refunded. Try again in a moment.');
    }
  }

  const metadata = (o: { key?: string; customer?: string; account?: string; subAccountId?: string | null }): Json => ({
    ...(o.key === undefined ? {} : { mados_key: o.key }),
    ...(o.customer === undefined ? {} : { mados_customer: o.customer }),
    ...(o.account === undefined ? {} : { mados_account: o.account }),
    ...(o.subAccountId ? { mados_sub_account: o.subAccountId } : {}),
  });

  function matchesPayment(o: PaymentMatch & { providerAccountId: string; idempotencyKey: string }) {
    const amount = toStripeAmount(o.amountMicros, o.currency);
    return (row: Json): boolean => {
      const meta = rec(row['metadata']);
      return str(row['id']) !== null && meta['mados_key'] === o.idempotencyKey &&
        row['amount'] === amount && str(row['currency'])?.toUpperCase() === o.currency.toUpperCase() &&
        str(meta['mados_customer']) === o.customer &&
        (o.providerAccountId !== PLATFORM || (o.customer !== null && meta['mados_account'] === o.customer));
    };
  }

  const savedParts = (token: string): { customer: string; paymentMethod: string } | null => {
    const match = /^(cus_[A-Za-z0-9_]+):(pm_[A-Za-z0-9_]+)$/.exec(token);
    return match?.[1] && match[2] ? { customer: match[1], paymentMethod: match[2] } : null;
  };

  const cardOf = (pm: Json): Omit<SavedCardDetails, 'token'> | null => {
    const card = rec(pm['card']);
    const brand = str(card['brand']);
    const last4 = str(card['last4']);
    const expMonth = card['exp_month'];
    const expYear = card['exp_year'];
    if (pm['type'] !== 'card' || brand === null || last4 === null || typeof expMonth !== 'number' || typeof expYear !== 'number') return null;
    return { brand, last4, expMonth, expYear };
  };

  async function freshCard(account: string, token: string): Promise<{ pm: Json; customer: string | null }> {
    if (!/^pm_[A-Za-z0-9_]+$/.test(token)) throw new ProviderRefusal('invalid_card', 'The card was not recognised.');
    const pm = await readFirst(`/v1/payment_methods/${token}`, account);
    if (cardOf(pm) === null) throw new ProviderRefusal('invalid_card', 'The card was not recognised.');
    const customer = idOf(pm['customer']);
    const created = typeof pm['created'] === 'number' ? pm['created'] * 1000 : 0;
    if (customer !== null && now() - created > FRESH_CARD_MS) throw new ProviderRefusal('invalid_card', 'This card was not just entered; enter it again.');
    return { pm, customer };
  }

  const checkLink = (account: string, intentId: string): PayerCheck => {
    const body = `${account}.${intentId}.${Math.floor((now() + CHECK_LINK_MS) / 1000)}`;
    return { url: `${hooks}/check/${b64(Buffer.from(body))}.${sign(options.linkKey, body)}` };
  };

  const signedBody = (token: string): string | null => {
    const [body64, mac] = token.split('.');
    if (!body64 || !mac) return null;
    const body = Buffer.from(body64, 'base64url').toString();
    const expected = Buffer.from(sign(options.linkKey, body));
    const given = Buffer.from(mac);
    return expected.length === given.length && timingSafeEqual(expected, given) ? body : null;
  };

  const onboardingAccount = (token: string): string | null => {
    const body = signedBody(token);
    if (body === null) return null;
    const match = /^(acct_[A-Za-z0-9_]+)\.(\d+)$/.exec(body);
    if (!match?.[1] || !match[2] || Number(match[2]) * 1000 < now()) return null;
    return match[1];
  };

  const checkTarget = (token: string): { account: string; intentId: string } | null => {
    const body = signedBody(token);
    if (body === null) return null;
    const match = /^(acct_[A-Za-z0-9_]+|platform)\.((?:pi|seti)_[A-Za-z0-9_]+)\.(\d+)$/.exec(body);
    if (!match?.[1] || !match[2] || !match[3] || Number(match[3]) * 1000 < now()) return null;
    return { account: match[1], intentId: match[2] };
  };

  const waitsForPayer = (intent: Json): boolean => {
    const error = rec(intent['last_payment_error']);
    return intent['status'] === 'requires_payment_method' && (error['code'] === 'authentication_required' || error['decline_code'] === 'authentication_required') && (idOf(error['payment_method']) ?? idOf(intent['payment_method'])) !== null;
  };

  function intentState(intent: Json, account: string): FoundCharge {
    const id = str(intent['id']);
    if (id === null) throw new StripeUnknown('Stripe answered a payment with no id');
    const status = intent['status'];
    if (status === 'succeeded') return { id, status: 'succeeded' };
    if (status === 'requires_action' || waitsForPayer(intent)) return { id, status: 'action_required', check: checkLink(account, id) };
    if (status === 'requires_payment_method' || status === 'canceled') {
      const error = rec(intent['last_payment_error']);
      return { id, status: 'failed', reason: str(error['message']) ?? (status === 'canceled' ? 'The payment was cancelled.' : 'The card was declined.') };
    }
    return { id, status: 'processing' };
  }

  async function fresh(intent: Json, account: string): Promise<Json> {
    const id = str(intent['id']);
    if (id === null || (intent['status'] !== 'requires_action' && !waitsForPayer(intent))) return intent;
    try {
      return await request('GET', `/v1/payment_intents/${stripeId('pi', id)}`, { account });
    } catch {
      return intent;
    }
  }

  async function settled(answered: Json, account: string): Promise<ChargeAnswer> {
    const intent = await fresh(answered, account);
    const state = intentState(intent, account);
    if (state.status !== 'failed') return state;
    if (intent['status'] === 'requires_payment_method' || intent['status'] === 'canceled') {
      const error = rec(intent['last_payment_error']);
      throw new ProviderRefusal(str(error['decline_code']) ?? str(error['code']) ?? (intent['status'] === 'canceled' ? 'canceled' : 'card_declined'), state.reason);
    }
    throw new StripeUnknown(`Stripe left the payment ${String(intent['status'])}`);
  }

  async function charge(o: ChargeRequest): Promise<ChargeAnswer> {
    if (o.method !== 'card' && o.method !== 'apple-pay' && o.method !== 'google-pay') {
      throw new ProviderRefusal('method_unsupported', 'This payment method is not taken through Stripe here; pay by card.');
    }
    const account = o.providerAccountId;
    const currency = o.currency.toUpperCase();
    const amount = toStripeAmount(o.amountMicros, currency);
    let payWith: Json;
    if (o.savedToken !== undefined) {
      const saved = savedParts(o.savedToken);
      if (!saved) throw new ProviderRefusal('invalid_card', 'The saved card was not recognised.');
      payWith = { customer: saved.customer, payment_method: saved.paymentMethod, off_session: true };
    } else if (o.card !== undefined) {
      const typed = await freshCard(account, o.card);
      const keptFor = o.keepCard === undefined ? null : idOf((await readFirst(`/v1/setup_intents/${stripeId('seti', o.keepCard.setupId)}`, account))['customer']);
      const customer = keptFor ?? typed.customer;
      payWith = { payment_method: o.card, ...(customer === null ? {} : { customer }), ...(keptFor === null ? {} : { setup_future_usage: 'off_session' }) };
    } else {
      throw new ProviderRefusal('missing_card', 'No card was given.');
    }
    let intent: Json;
    try {
      intent = await request('POST', '/v1/payment_intents', {
        account,
        idempotencyKey: o.idempotencyKey,
        form: {
          amount,
          currency: currency.toLowerCase(),
          confirm: true,
          ...payWith,
          automatic_payment_methods: { enabled: true, allow_redirects: 'never' },
          description: o.description,
          metadata: {
            ...metadata({ key: o.idempotencyKey, customer: o.customer, ...(account === PLATFORM ? { account: o.customer } : {}), subAccountId: o.subAccountId }),
            ...(o.keepCard === undefined || o.card === undefined ? {} : { mados_setup: o.keepCard.setupId }),
            ...(o.walletTopUp === true ? { mados_wallet: 'topup' } : {}),
          },
        },
      });
    } catch (error) {
      if (!(error instanceof StripeHeld)) throw error;
      intent = error.intent;
    }
    return settled(intent, account);
  }

  async function freshSetup(setup: Json, account: string): Promise<Json> {
    const id = str(setup['id']);
    if (id === null || setup['status'] !== 'requires_action') return setup;
    try {
      return await request('GET', `/v1/setup_intents/${stripeId('seti', id)}`, { account });
    } catch {
      return setup;
    }
  }

  async function saveCard(o: { providerAccountId: string; card: string }): Promise<SaveCardAnswer> {
    const account = o.providerAccountId;
    const { pm, customer } = await freshCard(account, o.card);
    const card = cardOf(pm);
    if (!card) throw new ProviderRefusal('invalid_card', 'The card was not recognised.');
    if (customer !== null) return { status: 'saved', token: `${customer}:${o.card}`, ...card };
    const made = await request('POST', '/v1/customers', { account, idempotencyKey: `save-card:${o.card}:customer`, form: { metadata: { mados_card: o.card } } });
    const customerId = str(made['id']);
    if (customerId === null) throw new StripeUnknown('Stripe answered a customer with no id');
    const setup = await freshSetup(
      await request('POST', '/v1/setup_intents', {
        account,
        idempotencyKey: `save-card:${o.card}`,
        form: { customer: customerId, payment_method: o.card, confirm: true, usage: 'off_session', automatic_payment_methods: { enabled: true, allow_redirects: 'never' } },
      }),
      account,
    );
    const setupId = str(setup['id']);
    if (setup['status'] === 'requires_action' && setupId !== null) return { status: 'action_required', check: checkLink(account, setupId) };
    if (setup['status'] !== 'succeeded') {
      const error = rec(setup['last_setup_error']);
      throw new ProviderRefusal(str(error['decline_code']) ?? str(error['code']) ?? 'card_declined', str(error['message']) ?? 'The card was declined.');
    }
    return { status: 'saved', token: `${customerId}:${o.card}`, ...card };
  }

  async function platformAccountOf(paymentIntent: string | null): Promise<string | null> {
    if (paymentIntent === null) return null;
    try {
      const intent = await request('GET', `/v1/payment_intents/${stripeId('pi', paymentIntent)}`);
      return str(rec(intent['metadata'])['mados_account']);
    } catch (error) {
      if (error instanceof ProviderRefusal) return null;
      throw error;
    }
  }

  const onboardingLink = (providerAccountId: string): string => {
    const body = `${providerAccountId}.${Math.floor((now() + ONBOARDING_LINK_MS) / 1000)}`;
    return `${hooks}/onboarding/${b64(Buffer.from(body))}.${sign(options.linkKey, body)}`;
  };

  const referenceMetadata = (reference: SubscriptionReference): Json => (reference.kind === 'checkout' ? { mados_checkout: reference.id } : { mados_subscription: reference.id });

  const referenceOf = (md: Json): Json | null => {
    const checkout = str(md['mados_checkout']);
    const subscription = str(md['mados_subscription']);
    return subscription !== null ? { subscriptionId: subscription } : checkout !== null ? { checkoutId: checkout } : null;
  };

  async function invoicePayment(invoiceId: string, account: string): Promise<string | null> {
    const found = await request('GET', '/v1/invoice_payments', { account, form: { invoice: stripeId('in', invoiceId), limit: 3 } });
    const payments = Array.isArray(found['data']) ? found['data'].map(rec) : [];
    const paid = payments.find((p) => p['status'] === 'paid') ?? payments[0];
    const payment = rec(paid?.['payment']);
    return str(payment['payment_intent']);
  }

  async function keptCard(subscriptionId: string, account: string): Promise<Json | null> {
    const sub = await request('GET', `/v1/subscriptions/${stripeId('sub', subscriptionId)}`, { account });
    const customer = idOf(sub['customer']);
    const method = idOf(sub['default_payment_method']);
    if (customer === null || method === null) return null;
    const card = cardOf(await request('GET', `/v1/payment_methods/${stripeId('pm', method)}`, { account }));
    return card === null ? null : { token: `${customer}:${method}`, ...card };
  }

  async function readEvent(raw: unknown, scope: 'account' | 'connect'): Promise<StripeInbound | null> {
    const e = rec(raw);
    const id = str(e['id']);
    const type = str(e['type']);
    if (id === null || type === null || e['livemode'] !== live) return null;
    const named = str(e['account']);
    const providerAccountId = scope === 'connect' ? named : named === null ? PLATFORM : null;
    if (providerAccountId === null) return null;
    const object = rec(rec(e['data'])['object']);
    const md = rec(object['metadata']);
    const ours = providerAccountId === PLATFORM;
    const event = (t: string, data: Json): StripeInbound => ({ providerAccountId, event: { id, type: t, data } });
    const withAccount = async (data: Json, paymentIntent: string | null): Promise<Json | null> => {
      if (!ours) return data;
      const accountId = str(md['mados_account']) ?? (await platformAccountOf(paymentIntent));
      return accountId === null ? null : { ...data, accountId };
    };
    const currency = (str(object['currency']) ?? 'usd').toUpperCase();
    const key = str(md['mados_key']);

    switch (type) {
      case 'account.updated': {
        if (ours || str(object['id']) !== providerAccountId) return null;
        const requirements = rec(object['requirements']);
        const list = (v: unknown): unknown[] => (Array.isArray(v) ? (v as unknown[]) : []);
        const due = [...list(requirements['currently_due']), ...list(requirements['past_due'])].filter((r): r is string => typeof r === 'string');
        const losses = rec(rec(object['controller'])['losses'])['payments'];
        const disabled = requirements['disabled_reason'];
        return event('account.updated', {
          ready: rec(object['capabilities'])['card_payments'] === 'active',
          requirements: [...new Set(due)],
          ...(typeof disabled === 'string' && disabled !== '' ? { disabledReason: disabled } : {}),
          ...(losses === 'stripe' ? { lossesCarriedBy: 'provider' } : losses === 'application' ? { lossesCarriedBy: 'platform' } : {}),
        });
      }
      case 'payment_intent.succeeded': {
        const setupId = ours ? null : str(md['mados_setup']);
        const customer = idOf(object['customer']);
        const method = idOf(object['payment_method']);
        const card = setupId !== null && customer !== null && method !== null ? cardOf(await request('GET', `/v1/payment_methods/${stripeId('pm', method)}`, { account: providerAccountId })) : null;
        const data = await withAccount(
          {
            paymentId: str(object['id']),
            ...(key ? { idempotencyKey: key } : {}),
            ...(str(md['mados_customer']) === null ? {} : { providerCustomer: md['mados_customer'] }),
            ...(str(md['mados_wallet']) === 'topup' ? { walletTopUp: true } : {}),
            amountMicros: fromStripeAmount(object['amount_received'] ?? object['amount'], currency),
            currency,
            ...(card === null || setupId === null ? {} : { savedCard: { setupId, token: `${customer ?? ''}:${method ?? ''}`, ...card } }),
          },
          str(object['id']),
        );
        return data && event('payment.succeeded', data);
      }
      case 'payment_intent.payment_failed':
      case 'payment_intent.canceled': {
        if (type === 'payment_intent.payment_failed' && waitsForPayer(object)) return null;
        const error = rec(object['last_payment_error']);
        const data = await withAccount(
          {
            paymentId: str(object['id']),
            ...(key ? { idempotencyKey: key } : {}),
            reason: str(error['message']) ?? (type === 'payment_intent.canceled' ? 'The payment was cancelled.' : 'The payment failed.'),
            code: str(error['decline_code']) ?? str(error['code']) ?? (type === 'payment_intent.canceled' ? 'canceled' : 'payment_failed'),
          },
          str(object['id']),
        );
        return data && event('payment.failed', data);
      }
      case 'refund.created':
      case 'refund.updated':
      case 'refund.failed': {
        const status = object['status'];
        const done = status === 'succeeded' ? 'refund.succeeded' : status === 'failed' || status === 'canceled' ? 'refund.failed' : null;
        if (done === null) return null;
        const paymentIntent = idOf(object['payment_intent']);
        const data = await withAccount(
          {
            paymentId: paymentIntent,
            refundId: str(object['id']),
            amountMicros: fromStripeAmount(object['amount'], currency),
            currency,
            ...(key ? { idempotencyKey: key, reference: key } : {}),
            ...(done === 'refund.failed' ? { reason: refundFailure(str(object['failure_reason'])) } : {}),
          },
          paymentIntent,
        );
        return data && event(done, data);
      }
      case 'charge.dispute.created':
      case 'charge.dispute.funds_withdrawn':
      case 'charge.dispute.funds_reinstated':
      case 'charge.dispute.closed': {
        const status = str(object['status']) ?? '';
        const inquiry = status.startsWith('warning_');
        const stage =
          type === 'charge.dispute.created'
            ? inquiry
              ? null
              : 'dispute.created'
            : type === 'charge.dispute.funds_withdrawn'
              ? 'dispute.created'
              : type === 'charge.dispute.funds_reinstated'
                ? 'dispute.won'
                : status === 'won' || status === 'warning_closed' || status === 'prevented'
                  ? 'dispute.won'
                  : status === 'lost'
                    ? 'dispute.lost'
                    : null;
        if (stage === null) return null;
        const paymentIntent = idOf(object['payment_intent']);
        const fee = (Array.isArray(object['balance_transactions']) ? object['balance_transactions'] : [])
          .map(rec)
          .filter((bt) => str(bt['currency'])?.toUpperCase() === currency)
          .reduce((sum, bt) => sum + fromStripeAmount(bt['fee'], currency), 0);
        const disputeId = str(object['id']);
        const data = await withAccount(
          { paymentId: paymentIntent, ...(disputeId === null ? {} : { disputeId }), amountMicros: fromStripeAmount(object['amount'], currency), feeMicros: stage === 'dispute.created' ? fee : 0, currency },
          paymentIntent,
        );
        return data && event(stage, data);
      }
      case 'invoice.paid':
      case 'invoice.payment_failed': {
        if (ours) return null;
        const details = rec(rec(object['parent'])['subscription_details']);
        const reference = referenceOf(rec(details['metadata']));
        const invoiceId = str(object['id']);
        if (reference === null || invoiceId === null) return null;
        const paid = type === 'invoice.paid';
        const paymentId = (await invoicePayment(invoiceId, providerAccountId)) ?? invoiceId;
        const subscription = idOf(details['subscription']);
        const savedMethod = paid && object['billing_reason'] === 'subscription_create' && subscription !== null ? await keptCard(subscription, providerAccountId) : null;
        const ends = (Array.isArray(rec(object['lines'])['data']) ? (rec(object['lines'])['data'] as unknown[]) : []).map((line) => rec(rec(line)['period'])['end']).filter((end): end is number => typeof end === 'number');
        const latest = ends.reduce((a, b) => Math.max(a, b), 0);
        const periodEnd = latest === 0 ? null : new Date(latest * 1000).toISOString();
        return event(paid ? 'payment.succeeded' : 'payment.failed', {
          ...reference,
          ...(subscription === null ? {} : { providerSubscriptionId: subscription }),
          ...(periodEnd === null ? {} : { periodEnd }),
          paymentId,
          amountMicros: fromStripeAmount(paid ? object['amount_paid'] : object['amount_due'], currency),
          currency,
          ...(savedMethod === null ? {} : { savedMethod }),
          ...(paid ? {} : { reason: 'The payment for this period did not go through; Stripe tries it again.' }),
        });
      }
      case 'customer.subscription.deleted': {
        if (ours) return null;
        const reference = referenceOf(md);
        return reference === null ? null : event('subscription.updated', { ...reference, status: 'canceled' });
      }
      case 'setup_intent.succeeded': {
        if (ours) return null;
        const customer = idOf(object['customer']);
        const paymentMethod = idOf(object['payment_method']);
        const setupId = str(object['id']);
        if (customer === null || paymentMethod === null || setupId === null) return null;
        const card = cardOf(await request('GET', `/v1/payment_methods/${stripeId('pm', paymentMethod)}`, { account: providerAccountId }));
        if (!card) return null;
        return event('card.saved', { setupId, token: `${customer}:${paymentMethod}`, ...card });
      }
      default:
        return null;
    }
  }

  const PRORATION = { now: 'always_invoice', 'next-charge': 'create_prorations', renewal: 'none' } as const;

  async function runningFor(account: string, reference: SubscriptionReference, known: string | null): Promise<Json[]> {
    const named = known === null ? null : await readRunning(account, reference, known);
    if (named !== null) return [named];
    const key = reference.kind === 'checkout' ? 'mados_checkout' : 'mados_subscription';
    const found = await request('GET', '/v1/subscriptions/search', { account, form: { query: `metadata['${key}']:'${reference.id.replace(/['\\]/g, '\\$&')}' AND -status:'canceled'`, limit: 10 } });
    return (Array.isArray(found['data']) ? found['data'].map(rec) : []).filter((sub) => runsFor(reference, sub));
  }

  const runsFor = (reference: SubscriptionReference, sub: Json): boolean =>
    sub['status'] !== 'canceled' && sub['status'] !== 'incomplete_expired' && str(rec(sub['metadata'])[reference.kind === 'checkout' ? 'mados_checkout' : 'mados_subscription']) === reference.id;

  async function readRunning(account: string, reference: SubscriptionReference, id: string): Promise<Json | null> {
    if (!/^sub_[A-Za-z0-9_]+$/.test(id)) return null;
    try {
      const sub = await request('GET', `/v1/subscriptions/${id}`, { account });
      return runsFor(reference, sub) ? sub : null;
    } catch (error) {
      if (!(error instanceof ProviderRefusal)) throw error;
      return null;
    }
  }

  async function endable(account: string, reference: SubscriptionReference, named: string[]): Promise<string[]> {
    const ids = new Set<string>();
    for (const known of named) if ((await readRunning(account, reference, known)) !== null) ids.add(known);
    for (const sub of await runningFor(account, reference, null)) {
      const id = str(sub['id']);
      if (id !== null) ids.add(id);
    }
    return [...ids];
  }

  async function openPages(account: string, reference: SubscriptionReference): Promise<string[]> {
    const key = reference.kind === 'checkout' ? 'mados_checkout' : 'mados_subscription';
    const found: string[] = [];
    let after: string | null = null;
    for (let page = 0; page < 20; page++) {
      const listed = await request('GET', '/v1/checkout/sessions', { account, form: { status: 'open', limit: 100, ...(after === null ? {} : { starting_after: after }) } });
      const sessions = Array.isArray(listed['data']) ? listed['data'].map(rec) : [];
      for (const session of sessions) {
        const id = str(session['id']);
        if (id !== null && str(rec(session['metadata'])[key]) === reference.id) found.push(id);
      }
      after = str(sessions.at(-1)?.['id']);
      if (listed['has_more'] !== true || after === null) break;
    }
    return found;
  }

  async function readPage(account: string, id: string): Promise<Json | null> {
    try {
      return await request('GET', `/v1/checkout/sessions/${stripeId('cs', id)}`, { account });
    } catch (error) {
      if (!(error instanceof ProviderRefusal)) throw error;
      return null;
    }
  }

  const subscriptions: SubscriptionCheckouts = {
    async pageExpired(o) {
      const page = await readPage(o.providerAccountId, o.pageId);
      const key = o.reference.kind === 'subscription' ? 'mados_subscription' : 'mados_checkout';
      return page !== null && page['id'] === o.pageId && page['mode'] === 'subscription' && page['status'] === 'expired'
        && page['payment_status'] === 'unpaid' && page['subscription'] === null && rec(page['metadata'])[key] === o.reference.id;
    },
    async start(o) {
      const account = o.providerAccountId;
      const currency = o.price.currency.toUpperCase();
      if (!Number.isSafeInteger(o.quantity) || o.quantity < 1) throw new ProviderRefusal('invalid_request', 'A subscription charges at least one of its price.');
      if (o.setupFee !== null && o.setupFee.currency.toUpperCase() !== currency) throw new ProviderRefusal('invalid_request', "A setup fee is charged in the subscription's own currency.");
      const reference = referenceMetadata(o.reference);
      const product = await request('POST', '/v1/products', { account, idempotencyKey: `${o.idempotencyKey}:product`, form: { name: o.name, metadata: { ...reference, mados_key: o.idempotencyKey } } });
      const productId = str(product['id']);
      if (productId === null) throw new StripeUnknown('Stripe answered a product with no id');
      let coupon: string | null = null;
      if (o.discount !== null && (o.discount.percentOff !== null || o.discount.amountOffMicros !== null)) {
        const made = await request('POST', '/v1/coupons', {
          account,
          idempotencyKey: `${o.idempotencyKey}:coupon`,
          form: {
            ...(o.discount.percentOff !== null ? { percent_off: o.discount.percentOff } : { amount_off: toStripeAmount(o.discount.amountOffMicros ?? 0, currency), currency: currency.toLowerCase() }),
            ...(o.discount.months === null ? { duration: 'forever' } : { duration: 'repeating', duration_in_months: o.discount.months }),
            applies_to: { products: [productId] },
            metadata: { mados_key: o.idempotencyKey },
          },
        });
        coupon = str(made['id']);
      }
      const anchor = o.firstChargeAt === null || o.trialDays > 0 ? null : Math.floor(Date.parse(o.firstChargeAt) / 1000);
      const anchored = anchor !== null && Number.isFinite(anchor) && anchor * 1000 > now() + 3_600_000 ? anchor : null;
      const session = await request('POST', '/v1/checkout/sessions', {
        account,
        idempotencyKey: o.idempotencyKey,
        form: {
          mode: 'subscription',
          line_items: [
            { quantity: o.quantity, price_data: { currency: currency.toLowerCase(), unit_amount: toStripeAmount(o.price.amountMicros, currency), recurring: { interval: o.interval }, product: productId } },
            ...(o.setupFee === null ? [] : [{ quantity: 1, price_data: { currency: currency.toLowerCase(), unit_amount: toStripeAmount(o.setupFee.amountMicros, currency), product_data: { name: `${o.name}: setup fee` } } }]),
          ],
          subscription_data: {
            metadata: { ...reference, mados_key: o.idempotencyKey, mados_name: o.name },
            ...(o.trialDays > 0 ? { trial_period_days: o.trialDays } : {}),
            ...(anchored === null ? {} : { billing_cycle_anchor: anchored, proration_behavior: 'none' }),
          },
          ...(coupon === null ? {} : { discounts: [{ coupon }] }),
          ...(o.email === null ? {} : { customer_email: o.email }),
          success_url: o.returnUrl,
          cancel_url: o.returnUrl,
          metadata: { ...reference, mados_key: o.idempotencyKey },
        },
      });
      const id = str(session['id']);
      const url = str(session['url']);
      if (id === null || url === null) throw new StripeUnknown('Stripe answered a checkout page with no address');
      return { id, url };
    },
    async end(o) {
      const account = o.providerAccountId;
      const started: string[] = o.providerSubscriptionId ? [o.providerSubscriptionId] : [];
      for (const page of await openPages(account, o.reference)) {
        try {
          await request('POST', `/v1/checkout/sessions/${stripeId('cs', page)}/expire`, { account, idempotencyKey: `end:${page}:expire` });
        } catch (error) {
          if (!(error instanceof ProviderRefusal)) throw error;
          const session = await readPage(account, page);
          const sub = session === null ? null : idOf(session['subscription']);
          if (sub !== null) started.push(sub);
        }
      }
      for (const id of await endable(account, o.reference, started)) {
        if (o.atPeriodEnd) await request('POST', `/v1/subscriptions/${stripeId('sub', id)}`, { account, form: { cancel_at_period_end: true } });
        else await request('DELETE', `/v1/subscriptions/${stripeId('sub', id)}`, { account });
      }
    },
    async change(o) {
      const account = o.providerAccountId;
      const currency = o.price.currency.toUpperCase();
      if (!Number.isSafeInteger(o.quantity) || o.quantity < 1) throw new ProviderRefusal('invalid_request', 'A subscription charges at least one of its price.');
      const amount = toStripeAmount(o.price.amountMicros, currency);
      const running = await runningFor(account, o.reference, o.providerSubscriptionId);
      for (const sub of running) {
        const id = stripeId('sub', str(sub['id']) ?? '');
        const item = rec(Array.isArray(rec(sub['items'])['data']) ? (rec(sub['items'])['data'] as unknown[])[0] : null);
        const itemId = str(item['id']);
        const price = rec(item['price']);
        const productId = idOf(price['product']);
        if (itemId === null || productId === null) throw new StripeUnknown('Stripe answered a subscription with no item');
        const samePrice = price['unit_amount'] === amount && str(price['currency'])?.toUpperCase() === currency && rec(price['recurring'])['interval'] === o.interval;
        const sameName = str(rec(sub['metadata'])['mados_name']) === o.name;
        if (samePrice && sameName && item['quantity'] === o.quantity) continue;
        let product = productId;
        if (!sameName) {
          const made = await request('POST', '/v1/products', { account, idempotencyKey: `${o.idempotencyKey}:${id}:product`, form: { name: o.name, metadata: { mados_key: o.idempotencyKey } } });
          product = str(made['id']) ?? productId;
        }
        const periodEnd = typeof item['current_period_end'] === 'number' ? item['current_period_end'] : typeof sub['current_period_end'] === 'number' ? sub['current_period_end'] : null;
        const newInterval = rec(price['recurring'])['interval'] !== o.interval;
        const trialEnd = o.from === 'renewal' && newInterval && periodEnd !== null && periodEnd * 1000 > now() ? periodEnd : null;
        await request('POST', `/v1/subscriptions/${id}`, {
          account,
          idempotencyKey: `${o.idempotencyKey}:${id}`,
          form: {
            items: [samePrice && sameName ? { id: itemId, quantity: o.quantity } : { id: itemId, quantity: o.quantity, price_data: { currency: currency.toLowerCase(), product, unit_amount: amount, recurring: { interval: o.interval } } }],
            proration_behavior: PRORATION[o.from],
            ...(trialEnd === null ? {} : { trial_end: trialEnd }),
            metadata: { mados_name: o.name },
          },
        });
      }
      return { changed: running.length > 0 };
    },
    async resume(o) {
      const account = o.providerAccountId;
      const running = await runningFor(account, o.reference, o.providerSubscriptionId ?? null);
      for (const sub of running) {
        if (sub['cancel_at_period_end'] !== true) continue;
        await request('POST', `/v1/subscriptions/${stripeId('sub', str(sub['id']) ?? '')}`, { account, form: { cancel_at_period_end: false } });
      }
      return { resumed: running.length > 0 };
    },
  };

  const provider: StripeProvider = {
    id: 'stripe',
    title: 'Stripe',
    methods: ['card', 'apple-pay', 'google-pay'],
    chargeKeepsCard: true,
    needsCountry: true,
    countries() {
      if (countryRead && now() < countryRead.until) return countryRead.read;
      const read = readCountries();
      const entry = { until: Number.POSITIVE_INFINITY, read };
      countryRead = entry;
      void read.then((list) => {
        if (countryRead === entry) entry.until = now() + (list === null ? COUNTRIES_RETRY_MS : COUNTRIES_KEPT_MS);
      });
      return read;
    },
    async connect(o) {
      if (o.country === null) {
        throw new ProviderRefusal(
          'country_required',
          o.subAccountId === null ? "Stripe needs the business's country to open its account: name it." : "Stripe needs the business's country to open its account: name it, or set the Sub-account's country in Settings, Business profile.",
        );
      }
      const made = await request('POST', '/v2/core/accounts', {
        idempotencyKey: o.idempotencyKey || randomUUID(),
        json: {
          ...(o.label === null ? {} : { display_name: o.label }),
          identity: { country: o.country.toLowerCase() },
          dashboard: 'full',
          configuration: { merchant: { capabilities: { card_payments: { requested: true } } } },
          defaults: { responsibilities: { fees_collector: 'stripe', losses_collector: 'stripe' } },
          metadata: { mados_account: o.accountId, ...(o.subAccountId === null ? {} : { mados_sub_account: o.subAccountId }) },
        },
      });
      const providerAccountId = str(made['id']);
      if (providerAccountId === null) throw new StripeUnknown('Stripe answered a connected account with no id');
      try {
        await request('POST', '/v1/payment_method_domains', { account: providerAccountId, idempotencyKey: `domain:${providerAccountId}`, form: { domain_name: new URL(hooks).hostname } });
      } catch {
      }
      return { providerAccountId, onboardingUrl: onboardingLink(providerAccountId) };
    },
    onboardingLink: (o) => Promise.resolve({ onboardingUrl: onboardingLink(o.providerAccountId) }),
    charge,
    async refund(o) {
      const intent = await readFirst(`/v1/payment_intents/${stripeId('pi', o.paymentId)}`, o.providerAccountId);
      const currency = (str(intent['currency']) ?? 'usd').toUpperCase();
      const customer = str(rec(intent['metadata'])['mados_customer']);
      const accountId = o.providerAccountId === PLATFORM ? str(rec(intent['metadata'])['mados_account']) : null;
      const refund = await request('POST', '/v1/refunds', {
        account: o.providerAccountId,
        idempotencyKey: o.idempotencyKey,
        form: {
          payment_intent: o.paymentId,
          amount: toStripeAmount(o.amountMicros, currency),
          metadata: metadata({ key: o.idempotencyKey, ...(customer === null ? {} : { customer }), ...(accountId === null ? {} : { account: accountId }) }),
        },
      });
      const id = str(refund['id']);
      if (id === null) throw new StripeUnknown('Stripe answered a refund with no id');
      if (refund['status'] === 'failed' || refund['status'] === 'canceled') throw new ProviderRefusal('refund_failed', refundFailure(str(refund['failure_reason'])));
      return { id, status: refund['status'] === 'succeeded' ? 'succeeded' : 'pending' };
    },
    saveCard,
    async startCardSetup(o) {
      const customer = await request('POST', '/v1/customers', { account: o.providerAccountId, idempotencyKey: `${o.idempotencyKey}:customer`, form: { metadata: metadata({ customer: o.customer }) } });
      const customerId = str(customer['id']);
      if (customerId === null) throw new StripeUnknown('Stripe answered a customer with no id');
      const setup = await request('POST', '/v1/setup_intents', {
        account: o.providerAccountId,
        idempotencyKey: o.idempotencyKey,
        form: { customer: customerId, usage: 'off_session', automatic_payment_methods: { enabled: true, allow_redirects: 'never' }, metadata: metadata({ key: o.idempotencyKey, customer: o.customer }) },
      });
      const setupId = str(setup['id']);
      if (setupId === null) throw new StripeUnknown('Stripe answered a card setup with no id');
      return { setupId };
    },
    cardFields(o) {
      return { url: `${hooks}/fields?account=${encodeURIComponent(o.providerAccountId)}` };
    },
    wallets() {
      return { script: STRIPE_JS, key: options.publishableKey };
    },
    async confirmCardSetup(o) {
      if (!/^seti_[A-Za-z0-9_]+$/.test(o.setupId)) throw new ProviderRefusal('setup_unknown', 'The provider does not know this card setup.');
      await freshCard(o.providerAccountId, o.card);
      let setup: Json;
      try {
        setup = await request('POST', `/v1/setup_intents/${o.setupId}/confirm`, { account: o.providerAccountId, idempotencyKey: `confirm:${o.setupId}:${o.card}`, form: { payment_method: o.card } });
      } catch (error) {
        if (!(error instanceof ProviderRefusal) || error.code !== 'setup_intent_unexpected_state') throw error;
        setup = await request('GET', `/v1/setup_intents/${o.setupId}`, { account: o.providerAccountId });
        if (setup['status'] !== 'succeeded' || idOf(setup['payment_method']) !== o.card) throw error;
      }
      setup = await freshSetup(setup, o.providerAccountId);
      if (setup['status'] === 'succeeded') return { check: null };
      if (setup['status'] === 'requires_action') return { check: checkLink(o.providerAccountId, o.setupId) };
      const error = rec(setup['last_setup_error']);
      throw new ProviderRefusal(str(error['decline_code']) ?? str(error['code']) ?? 'card_declined', str(error['message']) ?? 'The card was declined.');
    },
    signingSecret: () => options.eventSecret,
    async currencies(providerAccountId) {
      const cached = currencyCache.get(providerAccountId);
      if (cached && now() - cached.at < 3_600_000) return cached.currencies;
      const account = await readAccount(providerAccountId);
      const country = account === null ? null : str(account['country']);
      if (country === null) return [];
      let spec: Json;
      try {
        spec = await request('GET', `/v1/country_specs/${encodeURIComponent(country)}`);
      } catch {
        return [];
      }
      const list = Array.isArray(spec['supported_payment_currencies']) ? spec['supported_payment_currencies'].filter((c): c is string => typeof c === 'string').map((c) => c.toUpperCase()) : [];
      currencyCache.set(providerAccountId, { at: now(), currencies: list });
      return list;
    },
    async profile(providerAccountId) {
      const account = await readAccount(providerAccountId);
      if (account === null) return { name: null, country: null };
      const name = str(rec(account['business_profile'])['name']) ?? str(rec(rec(account['settings'])['dashboard'])['display_name']);
      return { name, country: str(account['country'])?.toUpperCase() ?? null };
    },
    ...(options.tax
      ? {
          async tax(o: { amountMicros: number; delivery?: boolean; currency: string; address: TaxAddress | null; providerAccountId?: string | null }) {
            if (o.address === null || o.amountMicros <= 0) return { amountMicros: 0, rateBps: 0 };
            const currency = o.currency.toUpperCase();
            const calculation = await request('POST', '/v1/tax/calculations', {
              ...(o.providerAccountId === undefined || o.providerAccountId === null ? {} : { account: o.providerAccountId }),
              form: {
                currency: currency.toLowerCase(),
                line_items: [{ amount: toStripeAmount(o.amountMicros, currency), reference: 'plan', tax_behavior: 'exclusive' }],
                ...(o.delivery ? { shipping_cost: { amount: toStripeAmount(o.amountMicros, currency), tax_behavior: 'exclusive', tax_code: 'txcd_92010001' } } : {}),
                customer_details: {
                  address: { country: o.address.country, ...(o.address.region ? { state: o.address.region } : {}), ...(o.address.postalCode ? { postal_code: o.address.postalCode } : {}) },
                  address_source: 'billing',
                },
              },
            });
            if (o.delivery) {
              const taxed = fromStripeAmount(rec(calculation['shipping_cost'])['amount_tax'], currency);
              return { amountMicros: taxed, rateBps: Math.round((taxed * 10_000) / o.amountMicros), delivery: true };
            }
            const amountMicros = fromStripeAmount(calculation['tax_amount_exclusive'], currency);
            let percent = 0;
            let stated = false;
            for (const part of Array.isArray(calculation['tax_breakdown']) ? calculation['tax_breakdown'] : []) {
              const p = rec(part);
              const value = Number(rec(p['tax_rate_details'])['percentage_decimal']);
              if (Number(p['amount'] ?? 0) <= 0 || !Number.isFinite(value)) continue;
              percent += value;
              stated = true;
            }
            return { amountMicros, rateBps: stated ? Math.round(percent * 100) : Math.round((amountMicros * 10_000) / o.amountMicros) };
          },
          async recordTax(o: { amountMicros: number; currency: string; address: TaxAddress; reference: string; paymentId: string | null }) {
            if (o.amountMicros <= 0) return;
            const currency = o.currency.toUpperCase();
            const calculation = await request('POST', '/v1/tax/calculations', {
              idempotencyKey: `tax-calculation:${o.reference}`,
              form: {
                currency: currency.toLowerCase(),
                line_items: [{ amount: toStripeAmount(o.amountMicros, currency), reference: o.reference, tax_behavior: 'exclusive' }],
                customer_details: {
                  address: { country: o.address.country, ...(o.address.region ? { state: o.address.region } : {}), ...(o.address.postalCode ? { postal_code: o.address.postalCode } : {}) },
                  address_source: 'billing',
                },
              },
            });
            const id = str(calculation['id']);
            if (id === null) throw new StripeUnknown('Stripe answered a tax calculation with no id');
            const transaction = str((await request('POST', '/v1/tax/transactions/create_from_calculation', { idempotencyKey: `tax-transaction:${o.reference}`, form: { calculation: id, reference: o.reference } }))['id']);
            if (transaction !== null && o.paymentId !== null && /^pi_[A-Za-z0-9_]+$/.test(o.paymentId)) {
              await request('POST', `/v1/payment_intents/${o.paymentId}`, { idempotencyKey: `tax-kept:${o.reference}`, form: { metadata: { mados_tax_transaction: transaction } } });
            }
          },
          async reverseTax(o: { paymentId: string; refundId: string; amountMicros: number; currency: string }) {
            if (o.amountMicros <= 0) return;
            const intent = await request('GET', `/v1/payment_intents/${stripeId('pi', o.paymentId)}`);
            const transaction = str(rec(intent['metadata'])['mados_tax_transaction']);
            if (transaction === null) return;
            const currency = o.currency.toUpperCase();
            const paid = fromStripeAmount(intent['amount_received'] ?? intent['amount'], currency);
            const full = o.amountMicros >= paid;
            await request('POST', '/v1/tax/transactions/create_reversal', {
              idempotencyKey: `tax-reversal:${o.refundId}`,
              form: {
                mode: full ? 'full' : 'partial',
                original_transaction: transaction,
                reference: `refund:${o.refundId}`,
                ...(full ? {} : { flat_amount: -toStripeAmount(o.amountMicros, currency) }),
              },
            });
          },
        }
      : {}),
    async findCharge(o) {
      const matches = matchesPayment(o);
      if (o.paymentId !== undefined) {
        let intent: Json;
        try {
          intent = await request('GET', `/v1/payment_intents/${stripeId('pi', o.paymentId)}`, { account: o.providerAccountId });
        } catch (error) {
          if (error instanceof ProviderRefusal && error.code === 'resource_missing') return null;
          throw error;
        }
        return intent['id'] === o.paymentId && matches(intent) ? intentState(intent, o.providerAccountId) : null;
      }
      const query = `metadata['mados_key']:'${o.idempotencyKey.replace(/['\\]/g, '\\$&')}'`;
      let page: string | null = null;
      const seen = new Set<string>();
      for (;;) {
        const found: Json = await request('GET', '/v1/payment_intents/search', { account: o.providerAccountId, form: { query, limit: 100, page } });
        const intent = Array.isArray(found['data']) ? found['data'].map(rec).find(matches) : undefined;
        if (intent !== undefined) return intentState(intent, o.providerAccountId);
        if (found['has_more'] !== true) return null;
        page = str(found['next_page']);
        if (page === null || seen.has(page)) throw new StripeUnknown('Stripe returned no new cursor for the next page of payments.');
        seen.add(page);
      }
    },
    async findRefund(o) {
      const matches = matchesPayment(o);
      const payment = stripeId('pi', o.paymentId);
      let after: string | null = null;
      const seen = new Set<string>();
      for (;;) {
        const listed: Json = await request('GET', '/v1/refunds', { account: o.providerAccountId, form: { payment_intent: payment, limit: 100, starting_after: after } });
        const data = Array.isArray(listed['data']) ? listed['data'].map(rec) : [];
        const refund = data.find((r) => idOf(r['payment_intent']) === payment && matches(r));
        if (refund !== undefined) {
          const id = str(refund['id']);
          if (id === null) return null;
          const status = refund['status'];
          return { id, status: status === 'succeeded' ? 'succeeded' : status === 'failed' || status === 'canceled' ? 'failed' : 'pending' };
        }
        if (listed['has_more'] !== true) return null;
        after = str(data.at(-1)?.['id']);
        if (after === null || seen.has(after)) throw new StripeUnknown('Stripe returned no new cursor for the next page of refunds.');
        seen.add(after);
      }
    },
    async cancelCharge(o) {
      const path = `/v1/payment_intents/${stripeId('pi', o.paymentId)}`;
      try {
        return intentState(await request('POST', `${path}/cancel`, { account: o.providerAccountId, idempotencyKey: `cancel:${o.paymentId}` }), o.providerAccountId);
      } catch (error) {
        if (!(error instanceof ProviderRefusal) || error.code !== 'payment_intent_unexpected_state') throw error;
        return intentState(await request('GET', path, { account: o.providerAccountId }), o.providerAccountId);
      }
    },
    async detachCard(o) {
      const pm = o.card.includes(':') ? o.card.slice(o.card.indexOf(':') + 1) : o.card;
      await request('POST', `/v1/payment_methods/${stripeId('pm', pm)}/detach`, { account: o.providerAccountId, idempotencyKey: `detach:${pm}` });
    },
    subscriptions,
    async listProducts(o) {
      const account = o.providerAccountId;
      const limit = Math.min(Math.max(Math.trunc(o.limit ?? 20), 1), 100);
      const listed = await request('GET', '/v1/products', { account, form: { active: true, limit, ...(o.cursor === undefined ? {} : { starting_after: o.cursor }) } });
      const found = Array.isArray(listed['data']) ? listed['data'].map(rec) : [];
      const products: ProviderProduct[] = [];
      for (const product of found) {
        const id = str(product['id']);
        const name = str(product['name']);
        if (id === null || name === null) continue;
        const prices: ProviderPrice[] = [];
        let after: string | null = null;
        for (let page = 0; page < 5; page++) {
          const priced = await request('GET', '/v1/prices', { account, form: { product: id, active: true, limit: 100, ...(after === null ? {} : { starting_after: after }) } });
          const rowsOf = Array.isArray(priced['data']) ? priced['data'].map(rec) : [];
          for (const price of rowsOf) {
            const priceId = str(price['id']);
            const currency = str(price['currency'])?.toUpperCase() ?? null;
            const amount = price['unit_amount'];
            const cycle = price['recurring'] === null || price['recurring'] === undefined ? null : rec(price['recurring']);
            const interval = cycle === null ? null : cycle['interval'];
            const every = cycle === null ? 1 : cycle['interval_count'];
            if (priceId === null || currency === null || typeof amount !== 'number' || !Number.isSafeInteger(amount) || amount < 0 || price['billing_scheme'] !== 'per_unit') continue;
            if (cycle !== null && (cycle['usage_type'] === 'metered' || (interval !== 'day' && interval !== 'week' && interval !== 'month' && interval !== 'year') || typeof every !== 'number' || !Number.isSafeInteger(every) || every < 1)) continue;
            prices.push({ id: priceId, amountMicros: fromStripeAmount(amount, currency), currency, recurring: cycle === null ? null : { interval: interval as 'day' | 'week' | 'month' | 'year', every: every as number } });
          }
          after = str(rowsOf.at(-1)?.['id']);
          if (priced['has_more'] !== true || after === null) break;
        }
        products.push({ id, name, description: str(product['description']), prices: prices.reverse() });
      }
      const last = str(found.at(-1)?.['id']);
      return { products, cursor: listed['has_more'] === true ? last : null };
    },
    readEvent,
    async onboarding(token, back) {
      const account = onboardingAccount(token);
      if (account === null) return null;
      const query = back ? `?back=${encodeURIComponent(back)}` : '';
      const link = await request('POST', '/v2/core/account_links', {
        json: {
          account,
          use_case: { type: 'account_onboarding', account_onboarding: { refresh_url: `${hooks}/onboarding/${token}${query}`, return_url: `${hooks}/onboarded/${token}${query}` } },
        },
      });
      return str(link['url']);
    },
    onboardingAccount,
    fieldsPage(account, currency, country = null) {
      const nonce = randomUUID().replace(/-/g, '');
      const html = `<!doctype html><html><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1">
<style>body{margin:0;padding:4px;font:14px system-ui,sans-serif}</style>
<script src="${STRIPE_JS}" nonce="${nonce}"></script></head><body><div id="fields"></div>
<script nonce="${nonce}">${fieldsScript(options.publishableKey, account, currency, country)}</script></body></html>`;
      return { html, headers: stripePageHeaders(nonce) };
    },
    async checkPage(token) {
      const target = checkTarget(token);
      if (target === null) return null;
      const setup = target.intentId.startsWith('seti_');
      let intent: Json;
      try {
        intent = await request('GET', `/v1/${setup ? 'setup_intents' : 'payment_intents'}/${target.intentId}`, { account: target.account });
      } catch (error) {
        if (error instanceof ProviderRefusal) return null;
        throw error;
      }
      const status = intent['status'];
      const error = rec(intent['last_payment_error'] ?? intent['last_setup_error']);
      const run: 'next' | 'confirm' | 'done' | 'over' =
        status === 'succeeded' || status === 'processing' || status === 'requires_capture' ? 'done'
        : status === 'requires_action' ? 'next'
        : !setup && waitsForPayer(intent) ? 'confirm'
        : 'over';
      const currency = (str(intent['currency']) ?? 'usd').toUpperCase();
      const amount = shownAmount(fromStripeAmount(intent['amount'], currency), currency);
      const what = setup ? 'Your bank asks you to confirm the card you are saving.' : `Your bank asks you to confirm a payment of ${amount}${str(intent['description']) ? ` for ${str(intent['description'])}` : ''}.`;
      const nonce = randomUUID().replace(/-/g, '');
      const script = checkScript({
        key: options.publishableKey,
        account: target.account === PLATFORM ? null : target.account,
        secret: run === 'next' || run === 'confirm' ? str(intent['client_secret']) : null,
        run,
        paymentMethod: run === 'confirm' ? (idOf(error['payment_method']) ?? idOf(intent['payment_method'])) : null,
        message: run === 'over' ? (status === 'canceled' ? 'This payment was called off, so it can no longer be confirmed.' : (str(error['message']) ?? 'This can no longer be confirmed.')) : null,
      });
      const html = `<!doctype html><html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1"><title>Confirm with your bank</title>
<style>body{margin:0;padding:12px;font:15px system-ui,sans-serif;max-width:32rem}button{font:inherit;padding:8px 14px}</style>
<script src="${STRIPE_JS}" nonce="${nonce}"></script></head><body><p>${escapeHtml(what)}</p><p id="said" role="status" aria-live="polite"></p><button id="go" type="button">Confirm with your bank</button>
<script nonce="${nonce}">${script}</script></body></html>`;
      return { html, headers: stripePageHeaders(nonce) };
    },
  };
  return provider;
}
