// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { createHash, randomUUID } from 'node:crypto';
import { CARD_FIELDS_CHECKED, CARD_FIELDS_ERROR, CARD_FIELDS_TOKEN, CARD_FIELDS_TOKENIZE, own } from '@mados/shared';
import { monthsAfter } from '@mados/shared/local-time';
import { share } from '@mados/shared/money';

export type PaymentMethodKind = 'card' | 'apple-pay' | 'google-pay' | 'bank-debit' | 'bank-transfer' | 'pay-later';

export class ProviderRefusal extends Error {
  readonly code: string;
  constructor(code: string, message: string) {
    super(message);
    this.name = 'ProviderRefusal';
    this.code = code;
  }
}

export const PROVIDER_BUSY = 'rate_limited';
export const CARD_DECLINED = 'card_declined';
export const PAYER_MUST_APPROVE = 'payer_must_approve';

export interface ChargeRequest {
  providerAccountId: string;
  amountMicros: number;
  currency: string;
  method: PaymentMethodKind;
  card?: string;
  savedToken?: string;
  customer: string;
  description: string;
  subAccountId: string | null;
  idempotencyKey: string;
  keepCard?: { setupId: string };
  walletTopUp?: true;
}

export interface SavedCardDetails {
  token: string;
  brand: string;
  last4: string;
  expMonth: number;
  expYear: number;
}

export interface PayerCheck {
  url: string;
}

export type ChargeAnswer = { id: string; status: 'succeeded' | 'processing' } | { id: string; status: 'action_required'; check: PayerCheck };

export interface FoundRefund {
  id: string;
  status: 'succeeded' | 'pending' | 'failed';
}

export type FoundCharge = { id: string; status: 'succeeded' | 'processing' } | { id: string; status: 'failed'; reason: string } | { id: string; status: 'action_required'; check: PayerCheck };

export type SaveCardAnswer = ({ status: 'saved' } & SavedCardDetails) | { status: 'action_required'; check: PayerCheck };

export async function opensIn(provider: Pick<PaymentProvider, 'countries'>, country: string): Promise<boolean | null> {
  if (!provider.countries) return true;
  const list = await provider.countries().catch(() => null);
  return list === null ? null : list.includes(country.toUpperCase());
}

export interface TaxAddress {
  country: string;
  region: string | null;
  postalCode: string | null;
}

export interface PaymentMatch {
  customer: string | null;
  amountMicros: number;
  currency: string;
}

export interface PaymentProvider {
  readonly id: string;
  readonly title: string;
  readonly methods: readonly PaymentMethodKind[];
  offered?(): boolean;
  connect(o: { accountId: string; subAccountId: string | null; label: string | null; country: string | null; idempotencyKey?: string }): Promise<{ providerAccountId: string; onboardingUrl: string }>;
  readonly needsCountry?: boolean;
  countries?(): Promise<readonly string[] | null>;
  onboardingLink?(o: { providerAccountId: string }): Promise<{ onboardingUrl: string }>;
  charge(request: ChargeRequest): Promise<ChargeAnswer>;
  refund(o: { providerAccountId: string; paymentId: string; amountMicros: number; idempotencyKey: string }): Promise<{ id: string; status?: 'succeeded' | 'pending' }>;
  saveCard(o: { providerAccountId: string; card: string }): Promise<SaveCardAnswer>;
  startCardSetup(o: { providerAccountId: string; customer: string; idempotencyKey: string }): Promise<{ setupId: string }>;
  cardFields(o: { providerAccountId: string; setupId: string }): { url: string };
  wallets?(): { script: string; key: string } | null;
  confirmCardSetup(o: { providerAccountId: string; setupId: string; card: string }): Promise<{ check: PayerCheck | null }>;
  signingSecret(providerAccountId: string | null): string;
  currencies(providerAccountId: string): Promise<readonly string[]>;
  profile?(providerAccountId: string): Promise<{ name: string | null; country: string | null }>;
  tax?(o: { amountMicros: number; delivery?: boolean; currency: string; address: TaxAddress | null; providerAccountId?: string | null }): Promise<{ amountMicros: number; rateBps: number; delivery?: boolean }>;
  recordTax?(o: { amountMicros: number; currency: string; address: TaxAddress; reference: string; paymentId: string | null }): Promise<void>;
  reverseTax?(o: { paymentId: string; refundId: string; amountMicros: number; currency: string }): Promise<void>;
  payout?(o: PayoutRequest): Promise<{ id: string; status: 'paid' | 'pending' }>;
  findCharge?(o: PaymentMatch & { providerAccountId: string; idempotencyKey: string; paymentId?: string }): Promise<FoundCharge | null>;
  cancelCharge?(o: { providerAccountId: string; paymentId: string }): Promise<FoundCharge>;
  detachCard?(o: { providerAccountId: string; card: string }): Promise<void>;
  findRefund?(o: PaymentMatch & { providerAccountId: string; paymentId: string; idempotencyKey: string }): Promise<FoundRefund | null>;
  subscriptions?: SubscriptionCheckouts;
  listProducts?(o: { providerAccountId: string; cursor?: string; limit?: number }): Promise<{ products: ProviderProduct[]; cursor: string | null }>;
  disputes?(providerAccountId: string): Promise<ProviderDispute[] | null>;
  chargeKeepsCard?: boolean;
}

export interface ProviderDispute {
  id: string;
  type: string;
  data: { disputeId: string; paymentId: string } & Record<string, unknown>;
}

export interface ProviderPrice {
  id: string;
  amountMicros: number;
  currency: string;
  recurring: { interval: 'day' | 'week' | 'month' | 'year'; every: number } | null;
}

export interface ProviderProduct {
  id: string;
  name: string;
  description: string | null;
  prices: ProviderPrice[];
}

export interface SubscriptionReference {
  kind: 'checkout' | 'subscription';
  id: string;
}

export interface SubscriptionCheckoutRequest {
  providerAccountId: string;
  reference: SubscriptionReference;
  name: string;
  price: { amountMicros: number; currency: string };
  quantity: number;
  interval: 'month' | 'year';
  trialDays: number;
  setupFee: { amountMicros: number; currency: string } | null;
  firstChargeAt: string | null;
  discount: { percentOff: number | null; amountOffMicros: number | null; months: number | null } | null;
  email: string | null;
  returnUrl: string;
  idempotencyKey: string;
}

export type SubscriptionChangeFrom = 'now' | 'next-charge' | 'renewal';

export interface SubscriptionChangeRequest {
  providerAccountId: string;
  reference: SubscriptionReference;
  providerSubscriptionId: string | null;
  name: string;
  price: { amountMicros: number; currency: string };
  quantity: number;
  interval: 'month' | 'year';
  from: SubscriptionChangeFrom;
  endsCoupon?: boolean;
  prorationDate?: string | null;
  idempotencyKey: string;
}

export interface SubscriptionChangePreview {
  dueMicros: number;
  prorationMicros: number;
  periodEnd: string | null;
  applied?: boolean;
}

export interface SubscriptionCheckouts {
  pageExpired?(o: { providerAccountId: string; reference: SubscriptionReference; pageId: string }): Promise<boolean>;
  start(o: SubscriptionCheckoutRequest): Promise<{ id: string; url: string }>;
  end(o: { providerAccountId: string; reference: SubscriptionReference; atPeriodEnd: boolean; providerSubscriptionId?: string | null }): Promise<string | null | undefined>;
  change?(o: SubscriptionChangeRequest): Promise<{ changed: boolean; periodEnd?: string | null }>;
  preview?(o: SubscriptionChangeRequest): Promise<SubscriptionChangePreview | null>;
  resume?(o: { providerAccountId: string; reference: SubscriptionReference; providerSubscriptionId?: string | null; latePayment?: boolean }): Promise<{ resumed: boolean; payUrl?: string | null }>;
}

export interface FakeSubscription {
  provider: string;
  providerAccountId: string;
  reference: SubscriptionReference;
  page?: { id: string; status: 'open' | 'complete' | 'expired' };
  name: string;
  price: { amountMicros: number; currency: string };
  quantity: number;
  interval: 'month' | 'year';
  trialDays: number;
  setupFee: { amountMicros: number; currency: string } | null;
  firstChargeAt: string | null;
  discount: SubscriptionCheckoutRequest['discount'];
  changed: SubscriptionChangeFrom | null;
  ended: 'now' | 'period-end' | null;
  paidFrom?: string;
  paidUntil?: string;
  paidMonths?: number;
  billed?: { priceMicros: number; quantity: number };
  waiting?: number;
  taken?: number[];
  declines?: boolean | 'bank-asks';
  owes?: string | null;
}

export interface PayoutRequest {
  providerAccountId: string;
  recipient: { name: string; email: string };
  amountMicros: number;
  currency: string;
  description: string;
  idempotencyKey: string;
}

export interface ProviderEvent {
  id: string;
  type: string;
  data: Record<string, unknown>;
}

export interface FakePaymentsLike {
  charge(charge: { amountMicros: number; currency: string; customer: string; description: string; subAccountId?: string; idempotencyKey: string }): Promise<{ id: string }>;
  refund(chargeId: string, amountMicros: number, idempotencyKey?: string): Promise<{ id: string }>;
  taken?(idempotencyKey: string): { id: string; status: 'succeeded' | 'processing' | 'failed'; reason?: string } | undefined;
  takenById?(chargeId: string): { idempotencyKey: string; status: 'succeeded' | 'processing' | 'failed'; reason?: string } | undefined;
  refundTaken?(idempotencyKey: string): { id: string } | undefined;
  payout?(payout: { amountMicros: number; currency: string; destination: string; description: string; idempotencyKey?: string }): Promise<{ id: string; status: 'paid' | 'pending' }>;
  readonly disputes?: Map<string, ProviderDispute[]>;
  readonly taxRecords?: Map<string, { amountMicros: number; currency: string; paymentId: string | null; reversals: { refundId: string; amountMicros: number }[] }>;
  readonly subscriptions?: Map<string, FakeSubscription>;
  readonly catalogue?: ProviderProduct[];
  readonly detachedCards?: { provider: string; providerAccountId: string; card: string }[];
}

export const FAKE_CATALOGUE: readonly ProviderProduct[] = [
  { id: 'prod_fake_kit', name: 'Starter kit', description: 'Everything to get going.', prices: [{ id: 'price_fake_kit', amountMicros: 49_000_000, currency: 'USD', recurring: null }] },
  { id: 'prod_fake_care', name: 'Care plan', description: null, prices: [{ id: 'price_fake_care_month', amountMicros: 19_000_000, currency: 'USD', recurring: { interval: 'month', every: 1 } }] },
];

export const FAKE_SECRET = 'whsec_fake_provider_for_tests_only';

export const FAKE_CURRENCIES: readonly string[] = ['USD', 'EUR', 'GBP', 'CAD', 'AUD', 'NZD', 'JPY', 'CHF', 'SEK', 'NOK', 'DKK', 'PLN', 'CZK', 'MXN', 'BRL', 'SGD', 'HKD', 'INR', 'ZAR', 'AED'];

export const FAKE_TAX_BPS = 800;

interface FakeCard {
  refuse?: { code: string; message: string };
  check?: true;
  brand: string;
  last4: string;
  expMonth?: number;
  expYear: number;
}

export const FAKE_CARD_CHECK = 'tok_fake_3ds';

const FAKE_CARDS: Record<string, FakeCard> = {
  tok_fake_visa: { brand: 'visa', last4: '4242', expYear: 2030 },
  [FAKE_CARD_CHECK]: { check: true, brand: 'visa', last4: '3184', expYear: 2030 },
  tok_fake_declined: { refuse: { code: 'card_declined', message: 'Your card was declined.' }, brand: 'visa', last4: '0002', expYear: 2030 },
  tok_fake_3ds_fails: { refuse: { code: 'authentication_failed', message: "Your bank's extra check failed, so the card was not charged." }, brand: 'visa', last4: '3155', expYear: 2030 },
  tok_fake_expired: { refuse: { code: 'expired_card', message: 'Your card has expired.' }, brand: 'visa', last4: '0069', expYear: 2020 },
};

const FAKE_PM = /^fake_pm_([a-z]+)_(\d{4})(?:_(\d{2})_(\d{4}))?$/;

function fakeCard(token: string): FakeCard | undefined {
  const bare = token.replace(/^saved_/, '');
  const known = own(FAKE_CARDS, bare);
  if (known) return known;
  const match = FAKE_PM.exec(bare);
  if (!match?.[1] || !match[2]) return undefined;
  const expMonth = match[3] === undefined ? 12 : Number(match[3]);
  const expYear = match[4] === undefined ? 2030 : Number(match[4]);
  return { brand: match[1], last4: match[2], expMonth, expYear };
}

const FAKE_FIELDS_HTML = String.raw`<!doctype html><html><head><meta charset="utf-8"><style>
body{font:14px system-ui,sans-serif;margin:0;padding:4px}label{display:block;margin:6px 0 2px}input{width:100%;box-sizing:border-box;padding:6px;font:inherit}
.row{display:flex;gap:8px}.row>div{flex:1}</style></head><body>
<label for="n">Card number</label><input id="n" inputmode="numeric" autocomplete="cc-number">
<div class="row"><div><label for="e">Expiry date</label><input id="e" placeholder="MM / YY" autocomplete="cc-exp"></div>
<div><label for="c">Security code</label><input id="c" inputmode="numeric" autocomplete="cc-csc"></div></div>
<script>
const brands = { 3: 'amex', 4: 'visa', 5: 'mastercard', 6: 'discover' };
const tests = { '4000000000000002': 'tok_fake_declined', '4000002500003155': 'tok_fake_3ds' };
addEventListener('message', (event) => {
  if (event.source !== parent || !event.data || event.data.type !== '${CARD_FIELDS_TOKENIZE}') return;
  const number = document.getElementById('n').value.replace(/\D/g, '');
  const expiry = /^\s*(\d{1,2})\s*\/\s*(\d{2}|\d{4})\s*$/.exec(document.getElementById('e').value);
  const code = document.getElementById('c').value.replace(/\D/g, '');
  const month = expiry ? Number(expiry[1]) : 0;
  const year = expiry ? (expiry[2].length === 2 ? 2000 + Number(expiry[2]) : Number(expiry[2])) : 0;
  let answer;
  if (number.length < 12 || number.length > 19) answer = { type: '${CARD_FIELDS_ERROR}', message: 'Your card number is incomplete.' };
  else if (month < 1 || month > 12) answer = { type: '${CARD_FIELDS_ERROR}', message: "Your card's expiry date is incomplete." };
  else if (code.length < 3) answer = { type: '${CARD_FIELDS_ERROR}', message: "Your card's security code is incomplete." };
  else answer = { type: '${CARD_FIELDS_TOKEN}', token: tests[number] || 'fake_pm_' + (brands[number[0]] || 'card') + '_' + number.slice(-4) + '_' + String(month).padStart(2, '0') + '_' + year };
  parent.postMessage(answer, '*');
});
</script></body></html>`;

const FAKE_CHECK_HTML = String.raw`<!doctype html><html><head><meta charset="utf-8"><title>Bank check</title></head><body style="font:14px system-ui,sans-serif;margin:0;padding:8px">
<p id="said">The fake bank's check passed.</p>
<script>if (parent !== window) parent.postMessage({ type: '${CARD_FIELDS_CHECKED}', ok: true }, '*');</script></body></html>`;

const fakeCheck = (): PayerCheck => ({ url: `data:text/html;base64,${Buffer.from(FAKE_CHECK_HTML).toString('base64')}` });

export interface FakeCardSaved extends SavedCardDetails {
  providerAccountId: string;
  setupId: string;
}

function refusalOf(error: unknown): Error {
  if (error instanceof ProviderRefusal) return error;
  const e = error as { code?: unknown; message?: unknown } | null;
  if (e === null || typeof e !== 'object' || typeof e.code !== 'string') return error instanceof Error ? error : new Error('The payment provider gave no answer.');
  return new ProviderRefusal(e.code, typeof e.message === 'string' ? e.message : 'The payment provider refused.');
}

export interface FakePayoutAsked {
  providerAccountId: string;
  idempotencyKey: string;
}

export interface FakeCharged {
  providerAccountId: string;
  paymentId: string;
  amountMicros: number;
  currency: string;
  idempotencyKey: string;
}

export const nextPeriodEnd = (from: number, interval: 'month' | 'year'): string => new Date(monthsAfter(from, interval === 'year' ? 12 : 1)).toISOString();

function periodAt(running: FakeSubscription, interval: 'month' | 'year', at: number): [number, number] {
  let [from, until] = [Date.parse(running.paidFrom ?? ''), Date.parse(running.paidUntil ?? '')];
  if (interval !== running.interval) for (until = Date.parse(nextPeriodEnd(from, interval)); until <= at; until = Date.parse(nextPeriodEnd(from, interval))) from = until;
  return [from, until];
}

function prorated(running: FakeSubscription, o: SubscriptionChangeRequest): SubscriptionChangePreview {
  const { price, quantity, interval, discount } = running;
  const trialEnd = Date.parse(running.paidUntil ?? '');
  if (!running.billed && trialEnd <= Date.parse(o.prorationDate ?? '')) {
    Object.assign(running, { billed: { priceMicros: price.amountMicros, quantity }, paidFrom: running.paidUntil, paidUntil: nextPeriodEnd(trialEnd, interval) });
  }
  const { billed, paidFrom, paidUntil } = running;
  const applied = price.amountMicros === o.price.amountMicros && price.currency === o.price.currency && quantity === o.quantity && interval === o.interval && running.name === o.name && !(o.endsCoupon && discount);
  if (applied || o.from === 'renewal' || !billed || !paidFrom || !paidUntil) return { dueMicros: 0, prorationMicros: 0, periodEnd: paidUntil ?? running.firstChargeAt, applied };
  const [from, end] = [Date.parse(paidFrom), Date.parse(paidUntil)];
  const at = Math.min(end, Math.max(from, Math.floor(Date.parse(o.prorationDate ?? paidFrom) / 1000) * 1000));
  const [start, until] = periodAt(running, o.interval, at);
  const cents = (micros: number, left: number) => Math.round((micros * left) / 10_000) * 10_000;
  const cost = (micros: number, ends = false) => (ends ? micros : discount?.percentOff ? micros * (1 - discount.percentOff / 100) : Math.max(0, micros - (discount?.amountOffMicros ?? 0)));
  const prorationMicros = cents(cost(o.price.amountMicros * o.quantity, o.endsCoupon), (until - at) / (until - start)) - cents(cost(billed.priceMicros * billed.quantity), (end - at) / (end - from));
  const total = prorationMicros + (running.waiting ?? 0);
  const dueMicros = o.from === 'next-charge' ? 0 : total < 0 ? Math.max(total, Math.min(prorationMicros, 0)) : total;
  return { dueMicros, prorationMicros, periodEnd: new Date(until).toISOString(), applied };
}

export function fakeProvider(
  payments: FakePaymentsLike,
  options: {
    id?: string;
    title?: string;
    secret?: string;
    taxBps?: number;
    countries?: readonly string[];
    onCharged?: (charged: FakeCharged) => void;
    onCardSaved?: (saved: FakeCardSaved) => void;
    onPayout?: (asked: FakePayoutAsked) => void;
  } = {},
): PaymentProvider {
  const id = options.id ?? 'fake';
  const secret = options.secret ?? FAKE_SECRET;
  const taxBps = options.taxBps ?? FAKE_TAX_BPS;
  const checking = new Set<string>();
  const answers = new Map<string, { asked: string; answer: Promise<{ changed: boolean; periodEnd?: string | null }> }>();
  const saveCard = (o: { card: string }): Promise<SaveCardAnswer> => {
    const known = o.card.startsWith('saved_') ? undefined : fakeCard(o.card);
    if (!known) return Promise.reject(new ProviderRefusal('invalid_card', 'The card was not recognised.'));
    if (known.refuse) return Promise.reject(new ProviderRefusal(known.refuse.code, known.refuse.message));
    if (known.check && !checking.delete(o.card)) {
      checking.add(o.card);
      return Promise.resolve({ status: 'action_required', check: fakeCheck() });
    }
    return Promise.resolve({ status: 'saved', token: `saved_${o.card}`, brand: known.brand, last4: known.last4, expMonth: known.expMonth ?? 12, expYear: known.expYear });
  };
  interface Held {
    request: ChargeRequest;
    state: 'waiting' | 'cancelled' | { chargeId: string };
    shown?: boolean;
  }
  const keptWith = (r: ChargeRequest): void => {
    const known = r.card === undefined ? undefined : fakeCard(r.card);
    if (r.keepCard === undefined || r.card === undefined || known === undefined) return;
    options.onCardSaved?.({ token: `saved_${r.card}`, brand: known.brand, last4: known.last4, expMonth: known.expMonth ?? 12, expYear: known.expYear, providerAccountId: r.providerAccountId, setupId: r.keepCard.setupId });
  };
  const held = new Map<string, Held>();
  const profiles = new Map<string, { name: string | null; country: string | null }>();
  const heldId = (key: string) => `pi_${id.replace(/\W/g, '')}_check_${createHash('sha256').update(key).digest('hex').slice(0, 24)}`;
  async function charge(r: ChargeRequest): Promise<{ id: string }> {
    try {
      return await payments.charge({ amountMicros: r.amountMicros, currency: r.currency, customer: r.customer, description: r.description, ...(r.subAccountId === null ? {} : { subAccountId: r.subAccountId }), idempotencyKey: `${id}:${r.idempotencyKey}` });
    } catch (error) {
      throw refusalOf(error);
    }
  }
  const pass = async (paymentId: string, h: Held): Promise<FoundCharge> => {
    if (h.state === 'cancelled') return { id: paymentId, status: 'failed', reason: 'The payment was cancelled before the bank check was passed.' };
    if (h.state === 'waiting') {
      h.state = { chargeId: (await charge(h.request)).id };
      keptWith(h.request);
    }
    return { id: paymentId, status: 'succeeded' };
  };
  const checkedSetups = new Set<string>();
  const chargeIdOf = (paymentId: string): string => {
    const h = held.get(paymentId);
    return h && typeof h.state === 'object' ? h.state.chargeId : paymentId;
  };
  const payOut = payments.payout?.bind(payments);
  const payout = payOut
    ? async (o: PayoutRequest): Promise<{ id: string; status: 'paid' | 'pending' }> => {
        try {
          const made = await payOut({ amountMicros: o.amountMicros, currency: o.currency, destination: o.recipient.email, description: o.description, idempotencyKey: `${id}:${o.idempotencyKey}` });
          options.onPayout?.({ providerAccountId: o.providerAccountId, idempotencyKey: o.idempotencyKey });
          return made;
        } catch (error) {
          const refused = refusalOf(error);
          if (!(refused instanceof ProviderRefusal)) options.onPayout?.({ providerAccountId: o.providerAccountId, idempotencyKey: o.idempotencyKey });
          throw refused;
        }
      }
    : undefined;
  return {
    ...(payout ? { payout } : {}),
    id,
    title: options.title ?? 'Fake provider',
    methods: ['card', 'apple-pay', 'google-pay', 'bank-debit'],
    chargeKeepsCard: true,
    ...(options.countries === undefined ? {} : { countries: () => Promise.resolve(options.countries ?? null) }),
    connect(o) {
      if (o.country !== null && options.countries !== undefined && !options.countries.includes(o.country.toUpperCase())) {
        return Promise.reject(new ProviderRefusal('country_unsupported', `${options.title ?? 'Fake provider'} does not open accounts for businesses in ${o.country}.`));
      }
      const providerAccountId = `acct_${id}_${randomUUID().replace(/-/g, '').slice(0, 16)}`;
      profiles.set(providerAccountId, { name: o.label, country: o.country });
      return Promise.resolve({ providerAccountId, onboardingUrl: `https://connect.${id}.example/onboarding/${providerAccountId}` });
    },
    onboardingLink: (o) => Promise.resolve({ onboardingUrl: `https://connect.${id}.example/onboarding/${o.providerAccountId}` }),
    async charge(request) {
      const token = request.card ?? request.savedToken;
      let known: FakeCard | undefined;
      if (request.method === 'card' || request.method === 'apple-pay' || request.method === 'google-pay') {
        if (!token) throw new ProviderRefusal('missing_card', 'No card was given.');
        known = fakeCard(token);
        if (!known) throw new ProviderRefusal('invalid_card', 'The card was not recognised.');
        if (known.refuse) throw new ProviderRefusal(known.refuse.code, known.refuse.message);
      }
      if (known?.check) {
        const pid = heldId(`${request.providerAccountId}:${request.idempotencyKey}`);
        const h = held.get(pid);
        if (h === undefined) {
          held.set(pid, { request, state: 'waiting' });
          return { id: pid, status: 'action_required', check: fakeCheck() };
        }
        const now = await pass(pid, h);
        if (now.status === 'failed') throw new ProviderRefusal('canceled', now.reason);
        return { id: pid, status: 'succeeded' };
      }
      try {
        const charged = await payments.charge({
          amountMicros: request.amountMicros,
          currency: request.currency,
          customer: request.customer,
          description: request.description,
          ...(request.subAccountId === null ? {} : { subAccountId: request.subAccountId }),
          idempotencyKey: `${id}:${request.idempotencyKey}`,
        });
        if (request.method !== 'bank-debit') options.onCharged?.({ providerAccountId: request.providerAccountId, paymentId: charged.id, amountMicros: request.amountMicros, currency: request.currency, idempotencyKey: request.idempotencyKey });
        keptWith(request);
        return { id: charged.id, status: request.method === 'bank-debit' ? ('processing' as const) : ('succeeded' as const) };
      } catch (error) {
        throw refusalOf(error);
      }
    },
    async refund(o) {
      try {
        return await payments.refund(chargeIdOf(o.paymentId), o.amountMicros, `${id}:${o.idempotencyKey}`);
      } catch (error) {
        throw refusalOf(error);
      }
    },
    saveCard,
    startCardSetup() {
      return Promise.resolve({ setupId: `seti_${id}_${randomUUID().replace(/-/g, '')}` });
    },
    cardFields() {
      return { url: `data:text/html;base64,${Buffer.from(FAKE_FIELDS_HTML).toString('base64')}` };
    },
    async confirmCardSetup(o) {
      if (!o.setupId.startsWith(`seti_${id}_`)) throw new ProviderRefusal('setup_unknown', 'The provider does not know this card setup.');
      const known = fakeCard(o.card);
      const asked = `${o.setupId}:${o.card}`;
      if (checkedSetups.has(asked)) return { check: null };
      const saved = await saveCard({ card: o.card });
      const card = saved.status === 'saved' ? saved : await saveCard({ card: o.card });
      if (card.status !== 'saved') throw new Error('the fake saved no card after its check');
      options.onCardSaved?.({ token: card.token, brand: card.brand, last4: card.last4, expMonth: card.expMonth, expYear: card.expYear, providerAccountId: o.providerAccountId, setupId: o.setupId });
      if (known?.check) checkedSetups.add(asked);
      return { check: known?.check ? fakeCheck() : null };
    },
    signingSecret: () => secret,
    currencies: () => Promise.resolve(FAKE_CURRENCIES),
    disputes: (providerAccountId) => Promise.resolve(payments.disputes?.get(providerAccountId) ?? null),
    profile: (providerAccountId) => Promise.resolve(profiles.get(providerAccountId) ?? { name: null, country: null }),
    tax(o) {
      if (o.address === null) return Promise.resolve({ amountMicros: 0, rateBps: 0 });
      return Promise.resolve({ amountMicros: o.amountMicros <= 0 ? 0 : share(o.amountMicros, taxBps, 10_000, o.currency), rateBps: taxBps, ...(o.delivery ? { delivery: true } : {}) });
    },
    ...(payments.taxRecords
      ? {
          recordTax(o: { amountMicros: number; currency: string; reference: string; paymentId: string | null }) {
            if (!payments.taxRecords?.has(o.reference)) payments.taxRecords?.set(o.reference, { amountMicros: o.amountMicros, currency: o.currency, paymentId: o.paymentId, reversals: [] });
            return Promise.resolve();
          },
          reverseTax(o: { paymentId: string; refundId: string; amountMicros: number }) {
            for (const record of payments.taxRecords?.values() ?? []) {
              if (record.paymentId === o.paymentId && !record.reversals.some((r) => r.refundId === o.refundId)) record.reversals.push({ refundId: o.refundId, amountMicros: o.amountMicros });
            }
            return Promise.resolve();
          },
        }
      : {}),
    async findCharge(o) {
      if (o.paymentId !== undefined) {
        const h = held.get(o.paymentId);
        if (h !== undefined && h.request.providerAccountId === o.providerAccountId && h.request.idempotencyKey === o.idempotencyKey) {
          if (h.state !== 'waiting' || h.shown) return pass(o.paymentId, h);
          h.shown = true;
          return { id: o.paymentId, status: 'action_required', check: fakeCheck() };
        }
        const byId = h === undefined ? payments.takenById?.(o.paymentId) : undefined;
        if (byId !== undefined) {
          if (byId.idempotencyKey !== `${id}:${o.idempotencyKey}`) return null;
          return byId.status === 'failed' ? { id: o.paymentId, status: 'failed', reason: byId.reason ?? 'The payment failed.' } : { id: o.paymentId, status: byId.status };
        }
      }
      const pid = heldId(`${o.providerAccountId}:${o.idempotencyKey}`);
      const h = held.get(pid);
      if (h !== undefined) return h.state === 'waiting' ? { id: pid, status: 'action_required', check: fakeCheck() } : h.state === 'cancelled' ? { id: pid, status: 'failed', reason: 'The payment was cancelled.' } : { id: pid, status: 'succeeded' };
      const taken = payments.taken?.(`${id}:${o.idempotencyKey}`);
      if (taken === undefined) return null;
      return taken.status === 'failed' ? { id: taken.id, status: 'failed', reason: taken.reason ?? 'The payment failed.' } : { id: taken.id, status: taken.status };
    },
    findRefund(o) {
      const made = payments.refundTaken?.(`${id}:${o.idempotencyKey}`);
      return Promise.resolve(made === undefined ? null : { id: made.id, status: 'succeeded' as const });
    },
    subscriptions: {
      pageExpired(o) {
        const held = payments.subscriptions?.get(`${id}:${o.providerAccountId}:${o.reference.kind}:${o.reference.id}`);
        return Promise.resolve(held?.page?.id === o.pageId && held.page.status === 'expired');
      },
      start(o) {
        if (o.quantity < 1 || !Number.isSafeInteger(o.quantity)) return Promise.reject(new ProviderRefusal('invalid_request', 'A subscription charges at least one of its price.'));
        const page = createHash('sha256').update(`${o.providerAccountId}:${o.idempotencyKey}`).digest('hex').slice(0, 24);
        const key = `${id}:${o.providerAccountId}:${o.reference.kind}:${o.reference.id}`;
        const pageId = `cs_${id.replace(/\W/g, '')}_${page}`;
        const running = payments.subscriptions?.get(key);
        if (payments.subscriptions && (running === undefined || running.ended !== null)) {
          payments.subscriptions.set(key, {
            provider: id,
            providerAccountId: o.providerAccountId,
            reference: o.reference,
            page: { id: pageId, status: 'open' },
            name: o.name,
            price: o.price,
            quantity: o.quantity,
            interval: o.interval,
            trialDays: o.trialDays,
            setupFee: o.setupFee,
            firstChargeAt: o.firstChargeAt,
            discount: o.discount,
            changed: null,
            ended: null,
          });
        }
        return Promise.resolve({ id: pageId, url: `https://pay.${id}.example/subscribe/${page}` });
      },
      end(o) {
        const running = payments.subscriptions?.get(`${id}:${o.providerAccountId}:${o.reference.kind}:${o.reference.id}`);
        if (running && running.ended !== 'now') running.ended = o.atPeriodEnd ? 'period-end' : 'now';
        return Promise.resolve(o.atPeriodEnd ? running?.paidUntil : undefined);
      },
      change(o) {
        if (o.quantity < 1 || !Number.isSafeInteger(o.quantity)) return Promise.reject(new ProviderRefusal('invalid_request', 'A subscription charges at least one of its price.'));
        const running = payments.subscriptions?.get(`${id}:${o.providerAccountId}:${o.reference.kind}:${o.reference.id}`);
        if (running === undefined || running.ended === 'now') return Promise.resolve({ changed: false });
        const { dueMicros, prorationMicros, periodEnd, applied } = prorated(running, o);
        if (applied) return Promise.resolve({ changed: true, periodEnd });
        const { idempotencyKey, ...terms } = o;
        const [asked, said] = [JSON.stringify(terms), answers.get(idempotencyKey)];
        if (said) return said.asked === asked ? said.answer : Promise.reject(new Error('idempotency_error'));
        const answer = (): Promise<{ changed: boolean; periodEnd?: string | null }> => {
          if (running.declines && dueMicros > 0) return Promise.reject(running.declines === 'bank-asks' ? new ProviderRefusal(PAYER_MUST_APPROVE, 'This payment needs the payer.') : new ProviderRefusal(CARD_DECLINED, 'Your card was declined.'));
          const waiting = (running.waiting ?? 0) + prorationMicros;
          running.waiting = o.from === 'now' ? Math.min(0, waiting) : waiting;
          if (o.from === 'now') (running.taken ??= []).push(dueMicros);
          if (o.from !== 'renewal' && running.billed) {
            const [from, until] = periodAt(running, o.interval, Date.parse(o.prorationDate ?? running.paidFrom ?? ''));
            Object.assign(running, { billed: { priceMicros: o.price.amountMicros, quantity: o.quantity }, paidFrom: new Date(from).toISOString(), paidUntil: new Date(until).toISOString() });
          }
          Object.assign(running, { name: o.name, price: o.price, quantity: o.quantity, interval: o.interval, changed: o.from });
          if (o.endsCoupon) running.discount = null;
          return Promise.resolve({ changed: true, periodEnd });
        };
        const answered = answer();
        answers.set(idempotencyKey, { asked, answer: answered });
        return answered;
      },
      preview(o) {
        const running = payments.subscriptions?.get(`${id}:${o.providerAccountId}:${o.reference.kind}:${o.reference.id}`);
        return Promise.resolve(running === undefined || running.ended === 'now' ? null : prorated(running, o));
      },
      resume(o) {
        const running = payments.subscriptions?.get(`${id}:${o.providerAccountId}:${o.reference.kind}:${o.reference.id}`);
        if (running === undefined || running.ended === 'now') return Promise.resolve({ resumed: false });
        if (!o.latePayment) running.ended = null;
        return Promise.resolve({ resumed: true, payUrl: running.owes ? `https://pay.${id}.example/invoice/${running.owes}` : null });
      },
    },
    listProducts(o) {
      const all = payments.catalogue ?? FAKE_CATALOGUE;
      const from = o.cursor === undefined ? 0 : all.findIndex((p) => p.id === o.cursor) + 1;
      if (o.cursor !== undefined && from === 0) return Promise.reject(new ProviderRefusal('invalid_request', 'The provider does not know this place in its products.'));
      const page = all.slice(from, from + Math.max(1, o.limit ?? 20));
      const last = page.at(-1);
      return Promise.resolve({ products: page.map((p) => ({ ...p, prices: p.prices.map((price) => ({ ...price })) })), cursor: last !== undefined && from + page.length < all.length ? last.id : null });
    },
    detachCard(o) {
      if (!fakeCard(o.card)) return Promise.reject(new ProviderRefusal('invalid_card', 'The card was not recognised.'));
      payments.detachedCards?.push({ provider: id, providerAccountId: o.providerAccountId, card: o.card });
      return Promise.resolve();
    },
    cancelCharge(o) {
      const h = held.get(o.paymentId);
      if (h === undefined || h.request.providerAccountId !== o.providerAccountId) return Promise.reject(new ProviderRefusal('invalid_request', 'The payment provider does not know this payment.'));
      if (h.state === 'waiting') h.state = 'cancelled';
      return Promise.resolve(typeof h.state === 'object' ? { id: o.paymentId, status: 'succeeded' } : { id: o.paymentId, status: 'failed', reason: 'The payment was cancelled before the bank check was passed.' });
    },
  };
}
