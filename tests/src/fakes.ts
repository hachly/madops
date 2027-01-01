// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { SendProvider } from '@mados/engine';
import { createMemoryLive, type MemoryLive } from '@mados/live';
import { nextPeriodEnd, type ProviderDispute } from '@mados/payment-providers';
import type { FakeSubscription } from '@mados/payments';
import type pg from 'pg';
import { fakeImportSources, type FakeImportSources } from '@mados/platform-module';
import { newId } from '@mados/shared';
import { FAKE_CALENDAR, FAKE_VIDEO, createFakeCalendar, createFakeVideo, type FakeCalendar, type FakeVideo, type OutsideProviderPort } from './fakes-calendars.ts';
import { createCalendarApis, type CalendarApis } from './fakes-calendar-apis.ts';
import { createFakeMetaConnect, type FakeMetaConnect } from './fakes-meta-connect.ts';
import { createFakeChannels, createFakeSmsInbound, type FakeChannels, type FakeConnector, type FakeSmsInbound, type WebhookRequest, type WebhookResult, type WebhookSender } from './fakes-channels.ts';
import { createFakeMcp, createFakeModel, createFakeSearch, type FakeMcp, type FakeModel, type FakeSearch } from './fakes-ai.ts';
import { createFakeRelay, type FakeRelay } from './fakes-relay.ts';
import { createFakeHooks, type FakeHooks } from './fakes-hooks.ts';
import { installMetaGraph, type FakeMetaGraph } from './fakes-meta-graph.ts';
import { createFakeHttp, type FakeHttp } from './fakes-http.ts';
import { createFakeSlack, type FakeSlack } from './fakes-slack.ts';
import { createFakeAsana, type FakeAsana } from './fakes-asana.ts';
import { createFakeBasecamp, type FakeBasecamp } from './fakes-basecamp.ts';
import { createFakeEmailProviders, type FakeDns, type FakeMailbox, type FakeOwnEmail, type FakeSes, type FakeValidation } from './fakes-email.ts';
import { createFakeAws, type FakeAws } from './fakes-aws.ts';
import { createFakeMailProviders, type FakeMailProviders, type GmailFake, type MailProviderFake } from './fakes-mailbox.ts';
import { createFakeImap, type FakeImap } from './fakes-imap.ts';
import { createFakeCarrier, type CarrierPort, type FakeCarrier, type FakeVoice } from './fakes-phone.ts';
import { createFakeRooms, type FakeRooms, type RoomsPort } from './fakes-rooms.ts';
import { createFakeEdge, type FakeEdge } from './fakes-edge.ts';
import { createFakeGit, type FakeGit } from './fakes-git.ts';
import { createFakeSites, type FakeSites } from './fakes-sites.ts';
import { createFakeProspects, type FakeProspects } from './fakes-prospects.ts';
import { createFakeWallets, type FakeWallets } from './fakes-wallets.ts';
import { createFakeMarketing, type FakeMarketing } from './fakes-marketing.ts';
import { installSocialApis, type FakeSocialApis } from './fakes-social-apis.ts';
import { createSendContract, type SendContract } from './fakes-send.ts';

export interface SmsMessage {
  from: string;
  to: string;
  body: string;
  media?: { fileName: string; contentType: string; contentBase64: string }[];
  subAccountId?: string;
  senderRef?: string;
}

export interface EmailMessage {
  from: string;
  to: readonly string[];
  subject: string;
  text?: string;
  html?: string;
  subAccountId?: string;
  fromName?: string;
  cc?: readonly string[];
  bcc?: readonly string[];
  replyTo?: string;
  headers?: Readonly<Record<string, string>>;
  attachments?: readonly { fileName: string; contentType: string; contentBase64: string }[];
  provider?: string;
}

export interface Charge {
  amountMicros: number;
  currency: string;
  customer: string;
  description: string;
  subAccountId?: string;
  idempotencyKey?: string;
}

export type Captured<T> = T & { id: string; at: string };

export interface ProviderFailure {
  code: string;
  message: string;
}

export class FakeProviderError extends Error {
  readonly code: string;
  constructor(failure: ProviderFailure) {
    super(failure.message);
    this.name = 'FakeProviderError';
    this.code = failure.code;
  }
}

interface Channel<T> {
  readonly sent: Captured<T>[];
  failNext(failure: ProviderFailure, times?: number): void;
  readonly refused: number;
}

export interface FakeSms extends Channel<SmsMessage>, FakeSmsInbound, Pick<SendContract, 'behaveNext' | 'lookup'> {
  send(message: SmsMessage): Promise<{ id: string }>;
  throttle(number: string, sends?: number): void;
  throttledCount(number: string): number;
}

export interface FakeEmail extends Channel<EmailMessage>, Pick<SendContract, 'behaveNext' | 'lookup'> {
  send(message: EmailMessage): Promise<{ id: string }>;
  report: (providerId: string, ...rest: Parameters<FakeSes['report']> extends [unknown, ...infer R] ? R : never) => Promise<WebhookResult>;
  receive: FakeSes['receive'];
  rawStore: FakeSes['rawStore'];
  failRawStoreNext(): void;
}

export interface FakePayments extends Channel<Charge> {
  charge(charge: Charge): Promise<{ id: string; status: 'succeeded' }>;
  refund(chargeId: string, amountMicros: number, idempotencyKey?: string): Promise<{ id: string }>;
  readonly refunds: Captured<{ chargeId: string; amountMicros: number }>[];
  failNextRefund(failure: ProviderFailure): void;
  behaveNextRefund(behaviour: 'timeout-after-accept'): void;
  unknownNext(): void;
  readonly unknown: ReadonlySet<string>;
  settleUnknown(as?: { outcome: 'succeeded' } | { outcome: 'failed'; code?: string; message?: string }): string[];
  readonly declined: ReadonlyMap<string, ProviderFailure>;
  taken(idempotencyKey: string): { id: string; status: 'succeeded' | 'processing' | 'failed'; reason?: string } | undefined;
  takenById(chargeId: string): { idempotencyKey: string; status: 'succeeded' | 'processing' | 'failed'; reason?: string } | undefined;
  refundTaken(idempotencyKey: string): { id: string } | undefined;
  behaveNext(behaviour: 'timeout-after-accept' | 'crash-after-accept' | 'timeout-until-settled'): void;
  payout(payout: { amountMicros: number; currency: string; destination: string; description: string; idempotencyKey?: string }): Promise<{ id: string; status: 'paid' | 'pending' }>;
  readonly payouts: Captured<{ amountMicros: number; currency: string; destination: string; idempotencyKey?: string }>[];
  failPayoutOf(amountMicros: number, failure: ProviderFailure): void;
  payoutBehaveNext(behaviour: 'timeout-after-accept'): void;
  readonly unknownPayouts: ReadonlySet<string>;
  settleUnknownPayouts(): string[];
  readonly subscriptions: Map<string, FakeSubscription>;
  readonly disputes: Map<string, ProviderDispute[]>;
  readonly taxRecords: Map<string, { amountMicros: number; currency: string; paymentId: string | null; reversals: { refundId: string; amountMicros: number }[] }>;
  readonly detachedCards: { provider: string; providerAccountId: string; card: string }[];
}

const periodsPaid = new WeakMap<FakeSubscription, Map<unknown, string>>();

export async function withPeriodEnd<E extends { type: string; data: Record<string, unknown> }>(migrator: pg.Pool, subscriptions: FakePayments['subscriptions'], now: number, event: E): Promise<E> {
  const { subscriptionId, checkoutId, paymentId } = event.data;
  const failed = event.type === 'payment.failed';
  if ((event.type !== 'payment.succeeded' && !failed) || !(subscriptionId ?? checkoutId)) return event;
  const { rows } = await migrator.query<{ id: string | null }>('SELECT signup_checkout_id AS id FROM plan_subscriptions WHERE id::text = $1 UNION SELECT checkout_id FROM resale_subscriptions WHERE id::text = $1', [subscriptionId ?? null]);
  const names = [subscriptionId, checkoutId, ...rows.map((r) => r.id)];
  const held = [...subscriptions.values()].filter((s) => names.includes(s.reference.id) && s.ended !== 'now').at(-1);
  if (held === undefined) return event;
  held.owes = failed ? String(paymentId) : null;
  if (failed) return event;
  const periods = periodsPaid.get(held) ?? new Map<unknown, string>();
  periodsPaid.set(held, periods);
  const said = event.data['periodEnd'] as string | undefined;
  let periodEnd = said ?? periods.get(paymentId);
  let trial = false;
  if (said === undefined ? periodEnd === undefined : said > (held.paidUntil ?? '')) {
    trial = held.paidUntil === undefined && held.trialDays > 0;
    const from = Math.max(now, Date.parse(held.paidUntil ?? held.firstChargeAt ?? '') || 0);
    periodEnd ??= trial ? new Date(now + held.trialDays * 86_400_000).toISOString() : nextPeriodEnd(from, held.interval);
    periods.set(paymentId, periodEnd);
    if (held.discount?.months && (held.paidMonths ?? 0) >= held.discount.months) held.discount = null;
    Object.assign(held, { paidFrom: new Date(trial ? now : from).toISOString(), paidUntil: periodEnd, waiting: 0 });
    if (!trial) Object.assign(held, { paidMonths: (held.paidMonths ?? 0) + (held.interval === 'year' ? 12 : 1), billed: { priceMicros: held.price.amountMicros, quantity: held.quantity } });
  }
  return { ...event, data: { ...event.data, periodEnd, ...(trial ? { trial } : {}) } };
}

export interface FakeProviders extends Omit<FakeChannels, 'connectors'> {
  sms: FakeSms;
  email: FakeEmail;
  payments: FakePayments;
  carrier: FakeCarrier;
  voice: FakeVoice;
  carrierProvider: CarrierPort;
  dns: FakeDns;
  mailbox: FakeMailbox;
  mailboxService: Pick<FakeMailbox, 'name' | 'signingSecret' | 'changes' | 'reconcile' | 'release'> & { signIn: FakeMailbox['signInWith'] };
  gmail: GmailFake;
  outlook: MailProviderFake;
  imap: FakeImap;
  mailProviders: Pick<FakeMailProviders, 'fetch' | 'google' | 'microsoft' | 'bindReceiver'>;
  validation: FakeValidation;
  ownEmail: FakeOwnEmail;
  ses: FakeSes;
  aws: FakeAws;
  calendar: FakeCalendar;
  video: FakeVideo;
  calendarProviders: () => Record<string, OutsideProviderPort>;
  calendarApis: CalendarApis;
  hooks: FakeHooks;
  http: FakeHttp;
  metaAds: { http: FakeHttp; graph: FakeMetaGraph };
  slack: FakeSlack;
  asana: FakeAsana;
  basecamp: FakeBasecamp;
  ai: FakeModel;
  relay: FakeRelay;
  search: FakeSearch;
  mcp: FakeMcp;
  rooms: FakeRooms;
  roomsProvider: RoomsPort;
  sites: FakeSites;
  wallets: FakeWallets;
  edge: FakeEdge;
  git: FakeGit;
  marketing: FakeMarketing;
  prospects: FakeProspects;
  socialApis: FakeSocialApis;
  live: MemoryLive;
  metaConnect: FakeMetaConnect;
  importSources: FakeImportSources;
  channelProviders: FakeChannels['connectors'];
  bindWebhooks(sender: WebhookSender): void;
  webhook(provider: string, build: (url: string) => WebhookRequest): Promise<{ status: number; body?: string; answeredAt?: number }>;
  bindClock(now: () => number): void;
  sendProviders(): Record<string, SendProvider>;
  captured(): { sms: Captured<SmsMessage>[]; email: Captured<EmailMessage>[]; charges: Captured<Charge>[]; refunds: Captured<{ chargeId: string; amountMicros: number }>[] };
  reset(): void;
  close(): Promise<void>;
}

function channel<T extends object>(prefix: string) {
  const sent: Captured<T>[] = [];
  let failure: ProviderFailure | null = null;
  let left = 0;
  let refused = 0;
  return {
    sent,
    failNext: (next: ProviderFailure, times = 1) => {
      failure = times > 0 ? next : null;
      left = Math.max(times, 0);
    },
    get refused() {
      return refused;
    },
    capture: (item: T): Promise<{ id: string }> => {
      if (failure && left > 0) {
        const error = new FakeProviderError(failure);
        left--;
        refused++;
        if (left === 0) failure = null;
        return Promise.reject(error);
      }
      const id = `${prefix}_${newId()}`;
      sent.push({ ...item, id, at: new Date().toISOString() });
      return Promise.resolve({ id });
    },
  };
}

export function createFakeProviders(): FakeProviders {
  const sms = channel<SmsMessage>('sms');
  const email = channel<EmailMessage>('email');
  const charges = channel<Charge>('ch');
  const refunds: Captured<{ chargeId: string; amountMicros: number }>[] = [];
  let refundFailure: ProviderFailure | null = null;
  const refundedByKey = new Map<string, { id: string }>();
  const payouts: Captured<{ amountMicros: number; currency: string; destination: string; idempotencyKey?: string }>[] = [];
  const payoutByKey = new Map<string, { id: string }>();
  const unknownPayouts = new Set<string>();
  const payoutFailures = new Map<number, ProviderFailure>();
  let payoutTimeoutNext = false;
  let refundTimeoutNext = false;
  const charged = new Map<string, { id: string; status: 'succeeded' }>();
  const unknown = new Set<string>();
  const declined = new Map<string, ProviderFailure>();
  let unknownNext = false;
  let timeoutNext = false;
  let crashNext = false;
  let silentNext = false;
  const silent = new Set<string>();
  let sender: WebhookSender | null = null;
  let clock: () => number = Date.now;
  const channels = createFakeChannels(() => sender, () => clock());
  const metaConnect = createFakeMetaConnect({ now: () => clock(), channels: { whatsapp: channels.whatsapp, facebook: channels.facebook, instagram: channels.instagram } });
  const inbound = createFakeSmsInbound(() => sender, (id) => {
    const sent = sms.sent.find((message) => message.id === id);
    return sent === undefined ? null : (sent.senderRef ?? sent.from);
  });
  const smsConnector: FakeConnector = {
    connect(credentials, options) {
      const number = credentials['number'];
      if (number === undefined || !/^\+[1-9]\d{6,14}$/.test(number)) return Promise.resolve({ ok: false, reason: 'A number connects with { number }, in E.164.' });
      const owner = inbound.account(number);
      return Promise.resolve({
        ok: true,
        accounts: [{ channel: 'sms', name: options.name ?? number, address: number, externalId: owner.sid, displayName: null, abilities: ['sms', 'mms'], webhookSecret: owner.authToken }],
        offered: [],
      });
    },
  };
  let roomHooks: ReturnType<typeof createFakeRooms> | null = null;
  const phone = createFakeCarrier(() => sender, () => roomHooks);
  roomHooks = createFakeRooms(() => sender, () => phone.rooms, () => ai.provider, () => clock());
  const voiceRooms = roomHooks;
  const mail = createFakeEmailProviders(() => sender, () => clock());
  const aws = createFakeAws(() => clock());
  const mailboxes = createFakeMailProviders();
  mailboxes.bindClock(() => clock());
  const imap = createFakeImap();
  imap.bindClock(() => clock());
  mail.mailbox.signIn = (provider, address) => mailboxes[provider].consent(address);
  const calendar = createFakeCalendar();
  const video = createFakeVideo();
  const calendarApis = createCalendarApis();
  calendarApis.bindClock(() => clock());
  const hooks = createFakeHooks();
  const http = createFakeHttp();
  const metaHttp = createFakeHttp();
  const metaAds = { http: metaHttp, graph: installMetaGraph(metaHttp) };
  const sites = createFakeSites(http);
  const wallets = createFakeWallets();
  const edge = createFakeEdge();
  const git = createFakeGit(() => sender);
  const marketing = createFakeMarketing(() => clock());
  const prospects = createFakeProspects();
  const socialApis = installSocialApis(http, () => clock());
  const slack = createFakeSlack(() => sender, () => clock());
  const asana = createFakeAsana(http, () => clock());
  const basecamp = createFakeBasecamp(http, () => clock());
  const ai = createFakeModel(() => clock());
  const relay = createFakeRelay();
  relay.bindClock(() => clock());
  const search = createFakeSearch(() => clock());
  const mcp = createFakeMcp(http, () => clock());
  const importSources = fakeImportSources();
  const live = createMemoryLive(`live-token-secret-${newId()}`);
  live.bindClock(() => clock());
  const smsContract = createSendContract();
  const throttled = new Map<string, number>();
  const throttleResponses = new Map<string, number>();
  const emailContract = createSendContract();
  const chatContract = createSendContract();
  const optional = (value: unknown, key: string) => (value === undefined || value === null ? {} : { [key]: value });
  return {
    importSources,
    hooks,
    http,
    metaAds,
    slack,
    asana,
    basecamp,
    ai,
    relay,
    search,
    mcp,
    rooms: voiceRooms.rooms,
    roomsProvider: voiceRooms.provider,
    sites,
    wallets,
    edge,
    git,
    marketing,
    prospects,
    socialApis,
    live,
    carrier: phone.carrier,
    voice: phone.voice,
    carrierProvider: phone.provider,
    dns: mail.dns,
    mailbox: mail.mailbox,
    mailboxService: {
      name: mail.mailbox.name,
      signIn: (provider, credentials) => mail.mailbox.signInWith(provider, credentials),
      release: (ref) => mail.mailbox.release(ref),
      signingSecret: (ref) => mail.mailbox.signingSecret(ref),
      changes: (ref, cursor) => mail.mailbox.changes(ref, cursor),
      reconcile: () => mail.mailbox.reconcile(),
    },
    gmail: mailboxes.gmail,
    outlook: mailboxes.outlook,
    imap,
    close: () => imap.close(),
    mailProviders: { fetch: (request) => mailboxes.fetch(request), google: mailboxes.google, microsoft: mailboxes.microsoft, bindReceiver: (receive) => mailboxes.bindReceiver(receive) },
    validation: mail.validation,
    ownEmail: mail.ownEmail,
    ses: mail.ses,
    aws,
    calendar,
    video,
    calendarProviders: () => ({ [FAKE_CALENDAR]: calendar.provider, [FAKE_VIDEO]: video.provider }),
    calendarApis,
    whatsapp: channels.whatsapp,
    facebook: channels.facebook,
    instagram: channels.instagram,
    telegram: channels.telegram,
    tiktok: channels.tiktok,
    chat: channels.chat,
    metaConnect,
    channelProviders: () => {
      const connectors = channels.connectors();
      for (const channel of ['whatsapp', 'facebook', 'instagram'] as const) {
        const connector = connectors[channel];
        if (connector) connectors[channel] = { ...connector, signIn: metaConnect.signInFor(channel) };
      }
      return { ...connectors, sms: smsConnector };
    },
    bindWebhooks(next) {
      sender = next;
    },
    webhook(provider, build) {
      if (!sender) return Promise.reject(new Error(`the harness delivers no ${provider} requests: boot binds the fakes to the API`));
      return sender(provider, build);
    },
    bindClock(now) {
      clock = now;
    },
    sms: {
      sent: sms.sent,
      failNext: sms.failNext,
      get refused() {
        return sms.refused;
      },
      send: (message) => sms.capture(message),
      receive: inbound.receive,
      report: inbound.report,
      account: inbound.account,
      adopt: inbound.adopt,
      duplicateWebhooks: inbound.duplicateWebhooks,
      behaveNext: smsContract.behaveNext,
      lookup: smsContract.lookup,
      throttledCount: (number) => throttleResponses.get(number) ?? 0,
      throttle(number, sends = 1) {
        if (sends > 0) throttled.set(number, sends);
        else throttled.delete(number);
      },
    },
    email: {
      sent: email.sent,
      failNext: email.failNext,
      get refused() {
        return email.refused;
      },
      behaveNext: emailContract.behaveNext,
      lookup: emailContract.lookup,
      send: (message) => email.capture(message),
      report: (providerId, event, options) => {
        const taken = email.sent.find((message) => message.id === providerId);
        return mail.ses.report({ id: providerId, ...(taken?.subAccountId === undefined ? {} : { subAccountId: taken.subAccountId }) }, event, options);
      },
      receive: (message) => mail.ses.receive(message),
      rawStore: mail.ses.rawStore,
      failRawStoreNext: () => mail.ses.failRawStoreNext(),
    },
    payments: {
      sent: charges.sent,
      refunds,
      subscriptions: new Map<string, FakeSubscription>(),
      disputes: new Map(),
      taxRecords: new Map(),
      detachedCards: [],
      failNext: charges.failNext,
      get refused() {
        return charges.refused;
      },
      async charge(charge) {
        if (!Number.isSafeInteger(charge.amountMicros) || charge.amountMicros <= 0) {
          throw new FakeProviderError({ code: 'invalid_amount', message: 'A charge must be a positive whole number of millionths.' });
        }
        const key = charge.idempotencyKey;
        const earlier = key === undefined ? undefined : charged.get(key);
        const failed = earlier === undefined ? undefined : declined.get(earlier.id);
        if (failed !== undefined) throw new FakeProviderError(failed);
        if (earlier && silent.has(earlier.id)) throw new Error('The payment provider gave no answer in time.');
        if (earlier) return earlier;
        const { id } = await charges.capture(charge);
        const answer = { id, status: 'succeeded' as const };
        if (key !== undefined) charged.set(key, answer);
        if (unknownNext || timeoutNext || silentNext) {
          unknownNext = false;
          unknown.add(id);
        }
        if (silentNext) {
          silentNext = false;
          silent.add(id);
          throw new Error('The payment provider took the charge but did not answer in time.');
        }
        if (timeoutNext) {
          timeoutNext = false;
          throw new Error('The payment provider took the charge but did not answer in time.');
        }
        if (crashNext) {
          crashNext = false;
          throw new Error('The worker died right after the payment provider took the charge.');
        }
        return answer;
      },
      behaveNext(behaviour) {
        if (behaviour === 'timeout-after-accept') timeoutNext = true;
        if (behaviour === 'crash-after-accept') crashNext = true;
        if (behaviour === 'timeout-until-settled') silentNext = true;
      },
      unknown,
      unknownNext() {
        unknownNext = true;
      },
      declined,
      taken(idempotencyKey) {
        const earlier = charged.get(idempotencyKey);
        if (earlier === undefined) return undefined;
        const failed = declined.get(earlier.id);
        if (failed !== undefined) return { id: earlier.id, status: 'failed' as const, reason: failed.message };
        return { id: earlier.id, status: unknown.has(earlier.id) ? ('processing' as const) : ('succeeded' as const) };
      },
      takenById(chargeId) {
        for (const [idempotencyKey, earlier] of charged) {
          if (earlier.id !== chargeId) continue;
          const failed = declined.get(earlier.id);
          if (failed !== undefined) return { idempotencyKey, status: 'failed' as const, reason: failed.message };
          return { idempotencyKey, status: unknown.has(earlier.id) ? ('processing' as const) : ('succeeded' as const) };
        }
        return undefined;
      },
      refundTaken(idempotencyKey) {
        return refundedByKey.get(idempotencyKey);
      },
      settleUnknown(as) {
        const ids = [...unknown];
        unknown.clear();
        silent.clear();
        if (as?.outcome === 'failed') for (const id of ids) declined.set(id, { code: as.code ?? 'card_declined', message: as.message ?? 'The card was declined.' });
        return ids;
      },
      payouts,
      unknownPayouts,
      payout(o) {
        const earlier = o.idempotencyKey === undefined ? undefined : payoutByKey.get(o.idempotencyKey);
        if (earlier) return Promise.resolve({ id: earlier.id, status: unknownPayouts.has(earlier.id) ? 'pending' : 'paid' });
        const failure = payoutFailures.get(o.amountMicros);
        if (failure) {
          payoutFailures.delete(o.amountMicros);
          return Promise.reject(new FakeProviderError(failure));
        }
        if (!Number.isSafeInteger(o.amountMicros) || o.amountMicros <= 0) return Promise.reject(new FakeProviderError({ code: 'invalid_amount', message: 'A payout is an amount more than zero.' }));
        const id = `po_${newId()}`;
        payouts.push({ amountMicros: o.amountMicros, currency: o.currency, destination: o.destination, ...(o.idempotencyKey === undefined ? {} : { idempotencyKey: o.idempotencyKey }), id, at: new Date().toISOString() });
        if (o.idempotencyKey !== undefined) payoutByKey.set(o.idempotencyKey, { id });
        if (payoutTimeoutNext) {
          payoutTimeoutNext = false;
          unknownPayouts.add(id);
          return Promise.reject(new Error('The payment provider took the payout but did not answer in time.'));
        }
        return Promise.resolve({ id, status: 'paid' });
      },
      failPayoutOf(amountMicros, failure) {
        payoutFailures.set(amountMicros, failure);
      },
      payoutBehaveNext(behaviour) {
        if (behaviour === 'timeout-after-accept') payoutTimeoutNext = true;
      },
      settleUnknownPayouts() {
        const ids = [...unknownPayouts];
        unknownPayouts.clear();
        return ids;
      },
      failNextRefund: (failure: ProviderFailure) => {
        refundFailure = failure;
      },
      behaveNextRefund(behaviour) {
        if (behaviour === 'timeout-after-accept') refundTimeoutNext = true;
      },
      refund(chargeId, amountMicros, idempotencyKey) {
        const earlier = idempotencyKey === undefined ? undefined : refundedByKey.get(idempotencyKey);
        if (earlier) return Promise.resolve(earlier);
        if (refundFailure) {
          const error = new FakeProviderError(refundFailure);
          refundFailure = null;
          return Promise.reject(error);
        }
        const original = charges.sent.find((c) => c.id === chargeId);
        if (!original) return Promise.reject(new FakeProviderError({ code: 'no_such_charge', message: `No charge ${chargeId}.` }));
        const refunded = refunds.filter((r) => r.chargeId === chargeId).reduce((sum, r) => sum + r.amountMicros, 0);
        if (amountMicros <= 0 || refunded + amountMicros > original.amountMicros) {
          return Promise.reject(new FakeProviderError({ code: 'refund_too_large', message: 'The refund is more than what is left of the charge.' }));
        }
        const id = `re_${newId()}`;
        refunds.push({ chargeId, amountMicros, id, at: new Date().toISOString() });
        if (idempotencyKey !== undefined) refundedByKey.set(idempotencyKey, { id });
        if (refundTimeoutNext) {
          refundTimeoutNext = false;
          return Promise.reject(new Error('The payment provider made the refund but did not answer in time.'));
        }
        return Promise.resolve({ id });
      },
    },
    sendProviders() {
      const text = smsContract.provider((r) => {
        const number = r.from ?? '';
        const limited = throttled.get(number) ?? 0;
        if (limited > 0) {
          if (limited === 1) throttled.delete(number);
          else throttled.set(number, limited - 1);
          throttleResponses.set(number, (throttleResponses.get(number) ?? 0) + 1);
          return Promise.reject(Object.assign(new Error(`The carrier's rate limit for ${r.from ?? 'this number'} was hit; try again in 60 seconds.`), { code: '20429', retryAfterSeconds: 60 }));
        }
        return sms.capture({ from: r.from ?? '', to: r.to, body: r.body, ...optional(r.subAccountId, 'subAccountId'), ...(r.media?.length ? { media: [...r.media] } : {}), ...(r.account?.startsWith('sender-name:') === true ? { senderRef: r.account } : {}) });
      });
      const emailVia = (provider: string) => (r: Parameters<Parameters<SendContract['provider']>[0]>[0]) =>
          email.capture({
            from: r.from ?? '',
            to: [r.to],
            subject: r.subject ?? '',
            text: r.body,
            provider,
            ...optional(r.html, 'html'),
            ...optional(r.subAccountId, 'subAccountId'),
            ...optional(r.fromName, 'fromName'),
            ...optional(r.cc, 'cc'),
            ...optional(r.bcc, 'bcc'),
            ...optional(r.replyTo, 'replyTo'),
            ...optional(r.headers, 'headers'),
            ...optional(r.media, 'attachments'),
          });
      return {
        sms: text,
        mms: text,
        email: emailContract.provider(emailVia('ses')),
        'email:mailgun': emailContract.provider(emailVia('mailgun')),
        'email:sendgrid': emailContract.provider(emailVia('sendgrid')),
        'email:amazon-ses': emailContract.provider(emailVia('ses')),
        mailbox: createSendContract().provider((r) => mail.mailbox.send(r.from ?? '', { to: r.to, subject: r.subject ?? '', text: r.body })),
        whatsapp: channels.whatsapp.provider,
        facebook: channels.facebook.provider,
        instagram: channels.instagram.provider,
        telegram: channels.telegram.provider,
        tiktok: channels.tiktok.provider,
        'live-chat': chatContract.provider(() => Promise.resolve({ id: `chat_${newId()}` })),
      };
    },
    captured: () => ({ sms: [...sms.sent], email: [...email.sent], charges: [...charges.sent], refunds: [...refunds] }),
    reset() {
      sms.sent.length = 0;
      throttled.clear();
      email.sent.length = 0;
      charges.sent.length = 0;
      refunds.length = 0;
      refundFailure = null;
      payouts.length = 0;
      payoutByKey.clear();
      unknownPayouts.clear();
      payoutFailures.clear();
      payoutTimeoutNext = false;
      hooks.reset();
      http.reset();
      sites.reset();
      wallets.reset();
      edge.reset();
      git.reset();
      voiceRooms.rooms.reset();
      slack.reset();
      asana.reset();
      basecamp.reset();
      marketing.reset();
      prospects.reset();
      socialApis.reset();
      ai.reset();
      relay.reset();
      search.reset();
      mcp.reset();
      live.reset();
      charged.clear();
      unknown.clear();
      unknownNext = false;
      timeoutNext = false;
    },
  };
}
