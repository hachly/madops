// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { AsyncLocalStorage } from 'node:async_hooks';
import { createHmac, randomBytes, randomInt } from 'node:crypto';
import { monthPrice, simulatedRequirements, type BundleRequirements } from '@mados/phone';
import type { WebhookRequest, WebhookResult, WebhookSender } from './fakes-channels.ts';

type Ability = 'sms' | 'mms' | 'voice';
type NumberType = 'local' | 'mobile' | 'toll-free';
type LineType = 'mobile' | 'landline' | 'voip' | 'unknown' | 'invalid';

type ModuleReview = 'regulatory-bundle' | 'a2p-brand' | 'a2p-campaign' | 'toll-free' | 'port' | 'display-name' | 'emergency-address' | 'caller-id';
export type Review = Exclude<ModuleReview, 'port' | 'caller-id'> | 'port-in';

export type BrandAsk = { kind: 'resend-code' } | { kind: 'vet' } | { kind: 'retry-authentication'; email: string } | { kind: 'appeal'; category: string; explanation: string } | { kind: 'delete' };

export interface BrandFacts {
  status: 'pending' | 'in-review' | 'approved' | 'failed' | 'suspended' | 'deletion-pending' | 'deleted' | 'deletion-failed';
  identity?: 'self-declared' | 'unverified' | 'verified' | 'vetted-verified' | null;
  score?: number | null;
  registryId?: string | null;
  russell3000?: boolean | null;
  at?: string | null;
  feedback?: string[];
  reason?: string | null;
  errors?: { errorCode: string | null; description: string }[];
  vetting?: 'pending' | 'vetted' | 'failed' | null;
  authentication?: 'pending' | 'verified' | 'expired' | 'failed' | null;
  confirmation?: 'sent' | 'confirmed' | null;
}

export const CARRIER_PROVIDER = 'carrier';

export interface OfferedNumber {
  number: string;
  country: string;
  type: NumberType;
  abilities: Ability[];
  region: string | null;
  locality?: string | null;
  monthlyPriceMicros: number;
}

export interface ReviewAnswer {
  ref: string;
  status: 'pending' | 'approved' | 'rejected';
  reason: string | null;
  field: string | null;
  unknown?: true;
  mock?: true;
  inPlace?: true;
}

export type CarrierResult = { ok: true; ref: string } | { ok: false; reason: string };

export type CallControl =
  | { kind: 'leg'; leg: { to: string; kind: 'original' | 'transfer' | 'participant' | 'forward' } }
  | { kind: 'connect'; to: string }
  | { kind: 'leave'; to: string }
  | { kind: 'mute' | 'hold'; on: boolean }
  | { kind: 'digits'; digits: string }
  | { kind: 'stop-recording'; transcript?: boolean }
  | { kind: 'hangup' }
  | { kind: 'redirect'; instructions: string }
  | { kind: 'tone'; tone: 'warning' }
  | { kind: 'bridge'; ref: string; notice: boolean };

export interface CarrierPort {
  readonly provider: string;
  openAccount(subAccountId: string): Promise<{ account: string; secret: string }>;
  search(query: { country: string; areaCode?: string; locality?: string; contains?: string; type?: NumberType; abilities?: Ability[]; limit: number }): Promise<OfferedNumber[] | { ok: false; reason: string }>;
  offered(number: string): Promise<OfferedNumber | null>;
  buy(number: string, options: { account: string; bundleRef: string | null }): Promise<CarrierResult>;
  release(ref: string): Promise<void>;
  restore(ref: string): Promise<boolean>;
  move(ref: string, account: string): Promise<CarrierResult>;
  emergencyAddress(ref: string, address: unknown): Promise<{ ok: true } | { ok: false; reason: string }>;
  submit(kind: ModuleReview, subject: string, details: Record<string, unknown>, options?: { account?: string }): Promise<ReviewAnswer>;
  joinCampaign(numberRef: string, campaignRef: string): Promise<{ ok: true; registered?: boolean } | { ok: false; reason: string }>;
  useCases(brandRef: string, options: { account: string }): Promise<{ useCase: string; postApproval: boolean }[] | null>;
  withdraw(kind: ModuleReview, ref: string, options: { account: string }): Promise<{ ok: true } | { ok: false; reason: string }>;
  requirements(query: { country: string; numberType: NumberType }): Promise<BundleRequirements | null>;
  confirm(kind: ModuleReview, ref: string, code: string): Promise<boolean>;
  readonly soleProprietorConfirms?: 'code' | 'reply';
  brand(ref: string, ask: BrandAsk, options: { account: string; ask?: string }): Promise<{ ok: true; facts: BrandFacts | null; byHand?: true } | { ok: false; reason: string }>;
  lookup(phone: string): Promise<{ lineType: LineType; carrier: string | null }>;
  call(call: { from: string; to: string; callerName: string | null; emergency: boolean; emergencyAddress: unknown; ringUser: string | null; record?: boolean; transcribe?: boolean; channel?: 'call' | 'whatsapp'; detectMachine?: boolean; callId?: string }): Promise<CarrierResult>;
  whatsAppNumber(number: string, account: string): Promise<CarrierResult>;
  whatsAppCallPermission(user: string, business: string): Promise<boolean>;
  requestWhatsAppCallPermission(user: string, business: string): Promise<{ ok: true } | { ok: false; reason: string }>;
  control(ref: string, change: CallControl): Promise<{ ok: true } | { ok: false; reason: string }>;
  drop(drop: { from: string; to: string; script: string }): Promise<CarrierResult>;
  verificationCall(phone: string, options?: { account?: string }): Promise<{ ref: string; code: string; flow?: 'spoken' | 'keypad' }>;
  portOutPin(ref: string): Promise<string>;
  senderName(account: string, name: string | null, options: { ref: string }): Promise<CarrierResult>;
}

export interface Leg {
  to: string;
  state: 'ringing' | 'connected' | 'ended' | 'cancelled' | 'no-answer';
  since?: number;
  endReported?: boolean;
}

export interface CarrierCall {
  id: string;
  at: string;
  direction: 'inbound' | 'outbound';
  channel: 'call' | 'whatsapp';
  from: string;
  to: string;
  callerName: string | null;
  emergency: boolean;
  emergencyAddress: unknown;
  drop: boolean;
  legs: Leg[];
  heard: string[];
  recording: boolean;
  recordFromAnswer: boolean;
  recordedSeconds: number;
  outcome: 'rejected' | 'ringing' | 'connected' | 'voicemail' | 'ended';
  voicemailGreeting: string | null;
  script: string | null;
  talkedSeconds: number;
  controls: CallControl[];
  room: string | null;
  named: string | null;
  endReported?: boolean;
  viaSoftphone?: boolean;
  detectMachine?: boolean;
  joined?: string;
  transcribing?: boolean;
  sipAnswered?: number;
}

interface Failure {
  code: string;
  message: string;
}

export interface FakeVoice {
  readonly calls: CarrierCall[];
  failNext(failure: Failure): void;
  ring(call: { from: string; to: string; channel?: 'call' | 'whatsapp'; spam?: boolean; signedBy?: string; signature?: 'valid' | 'wrong'; times?: number; room?: string }): Promise<WebhookResult>;
  answer(callId: string): Promise<WebhookResult>;
  talk(callId: string, seconds: number): Promise<WebhookResult>;
  noAnswer(callId: string): Promise<WebhookResult>;
  machineAnswers(callId: string): Promise<WebhookResult>;
  hangup(callId: string): Promise<WebhookResult>;
  press(callId: string, digits: string): Promise<WebhookResult>;
  leaveVoicemail(callId: string, seconds: number, words: string): Promise<WebhookResult>;
  say(callId: string, who: 'contact' | 'user' | 'business', words: string, options?: { at?: string }): Promise<WebhookResult>;
  dropFails(to: string, reason: string, seconds?: number): void;
  dropAnswered(to: string): void;
  dropOutcomeUnknown(to: string): void;
  whatsAppCallPermission(from: string, to: string, allowed: boolean): void;
  callPermission(from: string, to: string): boolean;
  endsReported(): Promise<void>;
}

export interface Submission {
  ref: string;
  kind: ModuleReview;
  subject: string;
  details: Record<string, unknown>;
  account: string | null;
  status: 'pending' | 'approved' | 'rejected' | 'suspended' | 'expired' | 'withdrawn' | 'corrected';
  at: string;
}

export interface CampaignProblem {
  errorCode: string | null;
  description: string;
  fields: string[];
}

export interface CampaignLimit {
  carrier: string;
  perSecond: number | null;
  perMinute: number | null;
  perDay: number | null;
  tier: string | null;
  shared: boolean;
}

export type Outcome = 'approved' | 'rejected' | 'suspended' | 'expired';

const FIXED = ['useCase', 'optOutReply', 'helpReply', 'optInKeywords', 'optInMessage'] as const;

export interface FakeCarrier {
  offer(numbers: { number: string; country: string; type: NumberType; abilities: Ability[]; monthlyPriceMicros?: number; region?: string | null; locality?: string | null }[]): void;
  refuseNextSearch(reason: string): void;
  townSearch(mode: 'kept' | 'ignored' | 'unnamed'): void;
  withdrawOffers(numbers: readonly string[]): void;
  readonly searches: { country: string; areaCode?: string; locality?: string; contains?: string; type?: NumberType; limit: number }[];
  readonly lookups: { phone: string; at: string }[];
  lineType(phone: string, type: LineType, carrier?: string): void;
  decide(kind: Review, outcome: Outcome, options?: { reason?: string; field?: string; subject?: string; brand?: BrandFacts; problems?: CampaignProblem[]; limits?: CampaignLimit[]; notFiled?: true }): Promise<WebhookResult>;
  loseNextFiling(): void;
  refuseNextFiling(reason: string, field?: string): void;
  registersNumbersLater(on: boolean): void;
  registerNumber(number: string, status: 'pending' | 'registered' | 'failed', options?: string | { reason?: string; campaign?: string; at?: number }): Promise<WebhookResult>;
  numberPool(campaignRef: string, size: number): void;
  useCasesFor(subject: string, useCases: { useCase: string; postApproval: boolean }[] | null): void;
  correctsInPlace(on: boolean): void;
  refuseWithdrawNext(reason: string): void;
  readonly withdrawn: string[];
  readonly campaignNumbers: ReadonlyMap<string, readonly string[]>;
  rejectAddressNext(reason: string): void;
  regulation(country: string, type: NumberType, rules: BundleRequirements | null): void;
  code(phone: string): string;
  confirmsBy(how: 'code' | 'reply'): void;
  reply(phone: string, words: string): Promise<WebhookResult>;
  brandFacts(facts: BrandFacts, options?: { subject?: string; reason?: string; field?: string }): Promise<WebhookResult>;
  refuseNextBrandAsk(reason: string): void;
  loseNextBrandAnswer(): void;
  neverFiled(subject: string): Promise<WebhookResult>;
  refuseNextBrand(reason: string): void;
  meetBrandAsks(count: number): void;
  mockBrands(on: boolean): void;
  whileFilingBrand(look: (filing: { account: string | null }) => Promise<void>): void;
  readonly brandAsks: { ref: string; ask: BrandAsk; under: string | null }[];
  keypad(phone: string): void;
  type(phone: string, digits: string): Promise<WebhookResult>;
  portOut(phone: string): Promise<WebhookResult>;
  ownAccount(provider: 'twilio' | 'telnyx' | 'sip', numbers: string[]): Record<string, string>;
  suspend(provider: 'twilio' | 'telnyx'): void;
  readonly submissions: Submission[];
  readonly numbers: { ref: string; number: string; account: string; status: 'active' | 'released' | 'ported-out' }[];
  readonly ownAccounts: {
    provider: 'twilio' | 'telnyx' | 'sip';
    numbers: string[];
    here: string[];
    keys: Record<string, string>;
    suspended: boolean;
    events: { provider: string; account: string; secret: string };
  }[];
  readonly undelivered: { what: string; error: string }[];
  readonly senderNames: Map<string, { name: string; sid: string; ref: string }>;
  refuseSenderNameNext(reason: string): void;
  senderNameSignsIn(check: ((account: string) => Promise<boolean>) | null): void;
  readonly billing: FakeCarrierBilling;
}

export interface CarrierBillingRecord {
  ref: string;
  cost: bigint;
}

export interface FakeCarrierBilling {
  set(provider: string, day: string, records: readonly CarrierBillingRecord[]): void;
  records(provider: string, day: string): Promise<CarrierBillingRecord[]>;
  failFetch(): void;
  restore(): void;
  readonly fetches: readonly { provider: string; day: string; ok: boolean }[];
  setFees(provider: string, day: string, fees: readonly CarrierFee[]): void;
  fees(provider: string, day: string): Promise<CarrierFee[]>;
}

export interface CarrierFee {
  account: string;
  subAccountId: string;
  kind: 'number-month' | 'a2p' | 'failed-messages';
  day: string;
  cost: bigint;
  count: number;
}

function fakeCarrierBilling(): FakeCarrierBilling {
  const days = new Map<string, CarrierBillingRecord[]>();
  const feeDays = new Map<string, CarrierFee[]>();
  const fetches: { provider: string; day: string; ok: boolean }[] = [];
  let down = false;
  return {
    fetches,
    set(provider, day, records) {
      days.set(`${provider}\u0000${day}`, records.map((r) => ({ ...r })));
    },
    records(provider, day) {
      fetches.push({ provider, day, ok: !down });
      if (down) return Promise.reject(Object.assign(new Error('The usage export is unavailable; try again later.'), { code: 'temporarily_unavailable' }));
      return Promise.resolve((days.get(`${provider}\u0000${day}`) ?? []).map((r) => ({ ...r })));
    },
    setFees(provider, day, fees) {
      feeDays.set(`${provider}\u0000${day}`, fees.map((f) => ({ ...f })));
    },
    fees(provider, day) {
      if (down) return Promise.reject(Object.assign(new Error('The usage records are unavailable; try again later.'), { code: 'temporarily_unavailable' }));
      return Promise.resolve((feeDays.get(`${provider}\u0000${day}`) ?? []).map((f) => ({ ...f })));
    },
    failFetch() {
      down = true;
    },
    restore() {
      down = false;
    },
  };
}

const DEFAULT_OFFERS: readonly { number: string; country: string; type: NumberType; abilities: Ability[] }[] = [
  { number: '+12025550100', country: 'US', type: 'local', abilities: ['sms', 'mms', 'voice'] },
  { number: '+13125550100', country: 'US', type: 'local', abilities: ['sms', 'mms', 'voice'] },
  { number: '+12025550200', country: 'US', type: 'local', abilities: ['sms', 'mms', 'voice'] },
  { number: '+12025550123', country: 'US', type: 'local', abilities: ['sms', 'mms', 'voice'] },
];

const priceOf = (type: NumberType): number => monthPrice(type);
const TOLL_FREE = /^\+18(00|33|44|55|66|77|88)/;
const STOCK = /^\+1[2-9]\d{2}555\d{4}$/;

const ref = (prefix: string) => `${prefix}${randomBytes(16).toString('hex')}`;
const hex = (secret: string, text: string) => createHmac('sha256', secret).update(text, 'utf8').digest('hex');
const sleep = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms));

interface Instructions {
  notice: boolean;
  holdMusic: boolean;
  dial: string[];
  menu: boolean;
  retry: boolean;
  voicemail: boolean;
  reject: boolean;
  notInService: boolean;
  hangup: boolean;
  sip: string[];
  greeting: string | null;
  transcribe: boolean;
}

function readTwiml(twiml: string | null): Instructions | null {
  if (twiml === null || twiml === '') return null;
  const dial = [...twiml.matchAll(/<(Number|Client)>([^<]*)<\/\1>/g)].map((m) => (m[2] ?? '').replace(/&lt;/g, '<').replace(/&gt;/g, '>').replace(/&amp;/g, '&'));
  return {
    notice: /This call is recorded/.test(twiml),
    holdMusic: /<Play>hold-music<\/Play>/.test(twiml),
    dial,
    menu: /<Gather/.test(twiml) && !/not an option/.test(twiml),
    retry: /not an option/.test(twiml),
    voicemail: /<Record\/>/.test(twiml),
    reject: /<Reject\/>/.test(twiml),
    notInService: /not in service/.test(twiml),
    hangup: /<Hangup\/>/.test(twiml),
    sip: [...twiml.matchAll(/<Sip>([^<]*)<\/Sip>/g)].map((m) => (m[1] ?? '').replace(/&amp;/g, '&').trim()),
    greeting: /<Play>(?:[^<]*\/)?greetings\/((?:user|number):[^<]+)<\/Play>/.exec(twiml)?.[1] ?? null,
    transcribe: /<Start><Transcription\/><\/Start>/.test(twiml),
  };
}

function controlsOf(body: string | undefined): { ref: string; change: CallControl }[] {
  if (!body) return [];
  try {
    const parsed = JSON.parse(body) as { data?: { controls?: unknown } };
    return Array.isArray(parsed.data?.controls) ? (parsed.data.controls as { ref: string; change: CallControl }[]) : [];
  } catch {
    return [];
  }
}

function instructionsOf(body: string | undefined): string | null {
  if (body === undefined) return null;
  try {
    const parsed = JSON.parse(body) as { data?: { instructions?: unknown } };
    return typeof parsed.data?.instructions === 'string' ? parsed.data.instructions : null;
  } catch {
    return null;
  }
}

export interface CarrierRoomHooks {
  bridge(input: { carrierCallId: string; sip: string; from: string; to: string; channel: string; direction: 'inbound' | 'outbound' }): void;
  hungUp(carrierCallId: string): void;
}

export function createFakeCarrier(
  sender: () => WebhookSender | null,
  roomHooks: () => CarrierRoomHooks | null = () => null,
): { carrier: FakeCarrier; voice: FakeVoice; provider: CarrierPort; rooms: { dial(input: { from: string; to: string; room: string }): Promise<{ carrierCallId: string }>; end(carrierCallId: string): Promise<void> } } {
  const offers = new Map<string, OfferedNumber>();
  const searches: FakeCarrier['searches'] = [];
  let searchRefusal: string | null = null;
  let townMode: 'kept' | 'ignored' | 'unnamed' = 'kept';
  for (const offer of DEFAULT_OFFERS) offers.set(offer.number, { ...offer, region: null, monthlyPriceMicros: priceOf(offer.type) });
  const accounts = new Map<string, { secret: string; subAccountId: string | null; provider: string }>();
  const ownNumbers = new Map<string, string>();
  const accountOfSub = new Map<string, string>();
  const numbers: FakeCarrier['numbers'] = [];
  const submissions: Submission[] = [];
  const lookups: { phone: string; at: string }[] = [];
  const lineTypes = new Map<string, { lineType: LineType; carrier: string | null }>();
  const regulations = new Map<string, BundleRequirements | null>();
  const codes = new Map<string, string>();
  const brandAsks: FakeCarrier['brandAsks'] = [];
  let brandRefusal: string | null = null;
  let loseBrandAnswer = false;
  let mock = false;
  let meeting: { want: number; waiting: (() => void)[] } | null = null;
  let brandFilingRefusal: string | null = null;
  let whileFiling: ((filing: { account: string | null }) => Promise<void>) | null = null;
  let confirmation: 'code' | 'reply' = 'code';
  const brandSaid = new Map<string, BrandFacts>();
  const codesByPhone = new Map<string, string>();
  const keypadPhones = new Set<string>();
  const keypadCalls = new Map<string, { ref: string; code: string; account: string | null }>();
  const ownAccounts: FakeCarrier['ownAccounts'] = [];
  const undelivered: FakeCarrier['undelivered'] = [];
  const calls: CarrierCall[] = [];
  const dropFailures = new Map<string, { reason: string; seconds: number }>();
  const dropsUnknown = new Set<string>();
  const permissions = new Map<string, boolean>();
  const pins = new Map<string, string>();
  const senderNames = new Map<string, { name: string; sid: string; ref: string }>();
  let senderNameRefusal: string | null = null;
  let senderNameSignIn: ((account: string) => Promise<boolean>) | null = null;
  let failure: Failure | null = null;
  let addressRejection: string | null = null;
  const useCasesBySubject = new Map<string, { useCase: string; postApproval: boolean }[] | null>();
  let inPlace = false;
  let registersLater = false;
  let loseNext = false;
  let refuseNext: { reason: string; field: string | null } | null = null;
  let withdrawRefusal: string | null = null;
  const withdrawn: string[] = [];
  const campaignNumbers = new Map<string, string[]>();
  const pools = new Map<string, number>();
  const placedByRoom = new Set<string>();

  const fail = (): Failure | null => {
    const next = failure;
    failure = null;
    return next;
  };

  const stock = (number: string): OfferedNumber | null => {
    const explicit = offers.get(number);
    if (explicit) return explicit;
    if (!STOCK.test(number)) return null;
    const type: NumberType = TOLL_FREE.test(number) ? 'toll-free' : 'local';
    return { number, country: 'US', type, abilities: type === 'toll-free' ? ['sms', 'voice'] : ['sms', 'mms', 'voice'], region: null, monthlyPriceMicros: priceOf(type) };
  };
  const held = (number: string) => numbers.some((n) => n.number === number && n.status === 'active');
  const whatsApp = new Map<string, string>();
  const accountOf = (number: string): string | null =>
    [...numbers].reverse().find((n) => n.number === number && n.status !== 'ported-out')?.account ?? whatsApp.get(number) ?? ownNumbers.get(number) ?? null;

  async function post(account: string, type: 'call' | 'review' | 'registration', data: Record<string, unknown>, options: { signedBy?: string; signature?: 'valid' | 'wrong'; times?: number } = {}): Promise<{ status: number; body?: string }> {
    const send = sender();
    if (!send) throw new Error('the harness delivers no carrier events: boot binds the fakes to the API');
    const owner = accounts.get(account);
    if (!owner) throw new Error(`the fake carrier has no account ${account}`);
    const payload = JSON.stringify({ id: ref('EV'), type, data });
    const signer =
      options.signature === 'wrong' ? randomBytes(24).toString('hex')
      : options.signedBy !== undefined ? (accounts.get(options.signedBy)?.secret ?? accounts.get(accountOfSub.get(options.signedBy) ?? '')?.secret ?? randomBytes(24).toString('hex'))
      : owner.secret;
    const body = JSON.stringify({ provider: owner.provider, connection: account, payload, signature: hex(signer, payload) });
    let last: { status: number; body?: string } = { status: 0 };
    for (let i = 0; i < Math.max(options.times ?? 1, 1); i++) {
      last = await send(CARRIER_PROVIDER, (): WebhookRequest => ({ body, headers: { 'content-type': 'application/json' } }));
    }
    return last;
  }

  const findCall = (id: string): CarrierCall => {
    const call = calls.find((c) => c.id === id);
    if (!call) throw new Error(`the fake carrier has no call ${id}`);
    return call;
  };
  const accountForCall = (call: CarrierCall): string => {
    const account = accountOf(call.direction === 'inbound' ? call.to : call.from);
    if (account === null) throw new Error(`the fake carrier holds neither ${call.from} nor ${call.to} for any account`);
    return account;
  };

  function follow(call: CarrierCall, body: string | undefined): void {
    obey(call, instructionsOf(body));
  }

  function obey(call: CarrierCall, twiml: string | null): void {
    const next = readTwiml(twiml);
    if (!next) return;
    if (next.notice) call.heard.push('notice');
    if (next.transcribe) call.transcribing = true;
    if (next.reject) {
      call.outcome = 'rejected';
      call.legs = call.legs.map((l) => (l.state === 'ringing' ? { ...l, state: 'cancelled' } : l));
      return;
    }
    if (next.notInService) {
      call.heard.push('not-in-service');
      call.outcome = 'ended';
      return;
    }
    if (next.retry) call.heard.push('retry-prompt');
    else if (next.menu) call.heard.push('menu');
    if (next.holdMusic) call.heard.push('hold-music');
    for (const sip of next.sip) {
      const hooks = roomHooks();
      if (!hooks) {
        undelivered.push({ what: `the bridge of ${call.id} to ${sip}`, error: 'the harness has no voice rooms' });
        continue;
      }
      if (!call.legs.some((l) => l.to === sip)) call.legs.push({ to: sip, state: 'connected' });
      call.outcome = 'connected';
      call.room = /^sip:([^@]+)@/.exec(sip)?.[1] ?? sip;
      hooks.bridge({ carrierCallId: call.id, sip, from: call.from, to: call.to, channel: call.channel, direction: call.direction });
    }
    for (const to of next.dial) if (!call.legs.some((l) => l.to === to && l.state === 'ringing')) call.legs.push({ to, state: 'ringing' });
    if (next.dial.length > 0 && call.outcome !== 'connected') call.outcome = 'ringing';
    if (next.voicemail) {
      call.heard.push('voicemail-greeting');
      call.voicemailGreeting = next.greeting;
      call.outcome = 'voicemail';
      call.legs = call.legs.map((l) => (l.state === 'ringing' ? { ...l, state: 'no-answer' } : l));
    }
    if (next.hangup && call.outcome !== 'voicemail') {
      call.outcome = 'ended';
      call.legs = call.legs.map((l) => (l.state === 'ringing' || l.state === 'connected' ? { ...l, state: 'ended' } : l));
    }
    if (next.hangup) endLater(call);
  }

  const endsDue = new Map<CarrierCall, ReturnType<typeof setTimeout>>();
  const endsSending = new Set<Promise<void>>();
  const sendingEnd = new AsyncLocalStorage<true>();

  function sendEnd(call: CarrierCall): void {
    endsDue.delete(call);
    const sent: Promise<void> = sendingEnd
      .run(true, () => ended(call))
      .then(
        () => undefined,
        (error: unknown) => void undelivered.push({ what: `the end of ${call.id}`, error: String(error) }),
      )
      .finally(() => endsSending.delete(sent));
    endsSending.add(sent);
  }

  function endLater(call: CarrierCall): void {
    if (call.endReported === true || endsDue.has(call)) return;
    endsDue.set(call, setTimeout(() => sendEnd(call), 50));
  }

  async function report(call: CarrierCall, data: Record<string, unknown>, options: { signedBy?: string; signature?: 'valid' | 'wrong'; times?: number } = {}): Promise<WebhookResult> {
    const answer = await post(accountForCall(call), 'call', { carrierCallId: call.id, ...(call.named === null ? {} : { callId: call.named }), ...data }, options);
    if (answer.status >= 200 && answer.status < 300) {
      for (const ask of controlsOf(answer.body)) await provider.control(ask.ref, ask.change);
      follow(call, answer.body);
    }
    return { status: answer.status, externalId: call.id };
  }

  const outside = (call: CarrierCall, leg: Leg) => /^\+\d{6,15}$/.test(leg.to) && !(call.direction === 'outbound' && leg.to === call.to);

  async function legsEnded(call: CarrierCall, only?: (leg: Leg) => boolean): Promise<void> {
    for (const leg of call.legs) {
      if (leg.endReported === true || !outside(call, leg) || (only !== undefined && !only(leg))) continue;
      leg.endReported = true;
      const seconds = leg.since === undefined ? 0 : Math.max(0, call.talkedSeconds - leg.since);
      const answer = await post(accountForCall(call), 'call', { carrierCallId: call.id, ...(call.named === null ? {} : { callId: call.named }), event: 'leg-ended', leg: leg.to, legRef: ref('CA'), durationSeconds: seconds });
      if (answer.status >= 300) undelivered.push({ what: `the end of ${leg.to} on ${call.id}`, error: `HTTP ${answer.status}: ${answer.body ?? ''}` });
    }
  }

  const lengthOf = (call: CarrierCall): number => Math.max(call.talkedSeconds, calls.find((c) => c.id === call.joined)?.talkedSeconds ?? 0);

  async function ended(call: CarrierCall, seconds = lengthOf(call)): Promise<WebhookResult> {
    if (call.endReported === true) return { status: 200, externalId: call.id };
    call.endReported = true;
    const person = call.viaSoftphone === true ? call.legs.find((l) => l.to === call.to) : undefined;
    if (person !== undefined) {
      const answered = person.since !== undefined;
      const leg = await post(accountForCall(call), 'call', { carrierCallId: call.id, ...(call.named === null ? {} : { callId: call.named }), event: answered ? 'completed' : 'no-answer', leg: person.to, legRef: ref('CA'), ...(answered ? { durationSeconds: Math.max(0, call.talkedSeconds - (person.since ?? 0)) } : {}) });
      if (leg.status >= 300) undelivered.push({ what: `the end of ${person.to} on ${call.id}`, error: `HTTP ${leg.status}: ${leg.body ?? ''}` });
    }
    const answer = await report(call, call.sipAnswered === undefined ? { event: 'completed', durationSeconds: seconds } : { event: 'completed', at: new Date(call.sipAnswered + call.talkedSeconds * 1000).toISOString() });
    await legsEnded(call);
    return answer;
  }

  const newCall = (fields: Partial<CarrierCall> & Pick<CarrierCall, 'direction' | 'from' | 'to'>): CarrierCall => {
    const call: CarrierCall = {
      id: ref('CA'),
      at: new Date().toISOString(),
      channel: 'call',
      callerName: null,
      emergency: false,
      emergencyAddress: null,
      drop: false,
      legs: [],
      heard: [],
      recording: false,
      recordFromAnswer: false,
      recordedSeconds: 0,
      outcome: 'ringing',
      voicemailGreeting: null,
      script: null,
      talkedSeconds: 0,
      controls: [],
      room: null,
      named: null,
      ...fields,
    };
    calls.push(call);
    return call;
  };

  function reportDrop(call: CarrierCall, failed: { reason: string; seconds: number } | null): void {
    const picked = failed === null || failed.seconds > 0;
    call.legs = [{ to: call.to, state: picked ? 'ended' : 'no-answer' }];
    if (failed === null) call.heard.push('voicemail-greeting', call.script ?? '');
    call.outcome = failed === null ? 'voicemail' : 'ended';
    void (async () => {
      for (let attempt = 0; attempt < 50; attempt++) {
        await sleep(20 + attempt * 10);
        try {
          const answer = await post(accountForCall(call), 'call', { carrierCallId: call.id, event: failed === null ? 'drop-delivered' : 'drop-failed', durationSeconds: failed === null ? 25 : failed.seconds, ...(failed === null ? {} : { reason: failed.reason }) });
          if (answer.status !== 404) {
            if (answer.status >= 300) undelivered.push({ what: `the drop ${call.id}`, error: `HTTP ${answer.status}: ${answer.body ?? ''}` });
            return;
          }
        } catch (error) {
          undelivered.push({ what: `the drop ${call.id}`, error: String(error) });
          return;
        }
      }
      undelivered.push({ what: `the drop ${call.id}`, error: 'the API never knew the drop' });
    })();
  }

  const reviewKind = (kind: Review): ModuleReview => (kind === 'port-in' ? 'port' : kind);
  const matches = (s: Submission, subject: string) =>
    s.subject === subject || s.subject.split(',').includes(subject) || Object.values(s.details).some((v) => v === subject || (Array.isArray(v) && v.includes(subject)));

  async function deliverReview(s: Submission, data: Record<string, unknown>): Promise<WebhookResult> {
    const candidates = s.account !== null ? [s.account] : [...accounts.keys()].reverse();
    if (candidates.length === 0) throw new Error(`the fake carrier cannot report on ${s.kind} ${s.ref}: no carrier account is open, so nothing could verify its signature`);
    let status = 0;
    for (const account of candidates) {
      status = (await post(account, 'review', data)).status;
      if (status >= 200 && status < 300) {
        s.account = account;
        break;
      }
    }
    return { status, externalId: s.ref };
  }

  const outcomeOf = (facts: BrandFacts): 'approved' | 'rejected' | 'pending' =>
    facts.status === 'approved' || facts.status === 'deleted' || facts.status === 'deletion-failed' ? 'approved' : facts.status === 'failed' || facts.status === 'suspended' ? 'rejected' : 'pending';

  async function reportBrand(s: Submission, facts: BrandFacts, options: { reason?: string; field?: string } = {}): Promise<WebhookResult> {
    const outcome = outcomeOf(facts);
    s.status = outcome;
    brandSaid.set(s.ref, facts);
    return deliverReview(s, {
      kind: 'a2p-brand',
      carrierId: s.ref,
      outcome,
      brand: facts,
      ...(options.reason === undefined ? {} : { reason: options.reason }),
      ...(options.field === undefined ? {} : { field: options.field }),
    });
  }

  const carrier: FakeCarrier = {
    lookups,
    submissions,
    brandAsks,
    confirmsBy(how) {
      confirmation = how;
    },
    async reply(phone, words) {
      const s = [...submissions].reverse().find((x) => x.kind === 'a2p-brand' && (x.details['contact'] as { phone?: string } | undefined)?.phone === phone && x.details['type'] === 'sole-proprietor');
      if (!s) throw new Error(`the fake carrier texted no sole proprietor at ${phone}`);
      if (words.trim().toUpperCase() !== 'YES') return { status: 204, externalId: s.ref };
      return reportBrand(s, { ...(brandSaid.get(s.ref) ?? {}), status: 'approved', identity: 'verified', confirmation: 'confirmed' });
    },
    async brandFacts(facts, options = {}) {
      const brands = [...submissions].reverse().filter((x) => x.kind === 'a2p-brand' && x.details['confirmed'] !== true);
      const s = options.subject === undefined ? brands[0] : brands.find((x) => matches(x, options.subject ?? ''));
      if (!s) throw new Error(`the fake carrier has no brand${options.subject === undefined ? '' : ` for ${options.subject}`} to report on`);
      return reportBrand(s, facts, options);
    },
    refuseNextBrandAsk(reason) {
      brandRefusal = reason;
    },
    loseNextBrandAnswer() {
      loseBrandAnswer = true;
    },
    refuseNextBrand(reason) {
      brandFilingRefusal = reason;
    },
    meetBrandAsks(count) {
      meeting = { want: count, waiting: [] };
    },
    mockBrands(on) {
      mock = on;
    },
    whileFilingBrand(look) {
      whileFiling = look;
    },
    async neverFiled(subject) {
      const s = [...submissions].reverse().find((x) => x.kind === 'a2p-brand' && x.status === 'pending' && matches(x, subject));
      if (!s) throw new Error(`the fake carrier has no pending brand for ${subject}`);
      s.status = 'rejected';
      return deliverReview(s, { kind: 'a2p-brand', carrierId: s.ref, outcome: 'rejected', reason: 'The carrier has no record of this filing, so it was not filed; submit it again.', notFiled: true });
    },
    numbers,
    ownAccounts,
    undelivered,
    senderNames,
    refuseSenderNameNext(reason) {
      senderNameRefusal = reason;
    },
    senderNameSignsIn(check) {
      senderNameSignIn = check;
    },
    billing: fakeCarrierBilling(),
    offer(list) {
      for (const offer of list) offers.set(offer.number, { ...offer, region: offer.region ?? null, locality: offer.locality ?? null, monthlyPriceMicros: offer.monthlyPriceMicros ?? priceOf(offer.type) });
    },
    refuseNextSearch(reason) {
      searchRefusal = reason;
    },
    townSearch(mode) {
      townMode = mode;
    },
    withdrawOffers(list) {
      for (const number of list) offers.delete(number);
    },
    searches,
    lineType(phone, type, name) {
      lineTypes.set(phone, { lineType: type, carrier: name ?? (type === 'invalid' ? null : type === 'landline' ? 'Fake Landline' : 'Fake Mobile') });
    },
    async decide(kind, outcome, options = {}) {
      const wanted = reviewKind(kind);
      if (options.brand !== undefined) {
        const s = [...submissions].reverse().find((x) => x.kind === wanted && x.status === 'pending' && (options.subject === undefined || matches(x, options.subject)));
        if (!s) throw new Error(`the fake carrier has no pending ${kind}${options.subject === undefined ? '' : ` for ${options.subject}`} to decide`);
        return reportBrand(s, options.brand, options);
      }
      if ((outcome === 'suspended' || outcome === 'expired') && wanted !== 'a2p-campaign') throw new Error(`the fake carrier suspends or ends only campaigns, not ${kind}`);
      const awaiting: readonly Submission['status'][] = outcome === 'suspended' ? ['approved'] : outcome === 'expired' ? ['approved', 'suspended', 'rejected'] : outcome === 'approved' ? ['pending', 'suspended'] : ['pending'];
      const open = [...submissions].reverse().filter((s) => s.kind === wanted && awaiting.includes(s.status));
      const s = options.subject === undefined ? open[0] : open.find((p) => matches(p, options.subject ?? ''));
      if (!s) throw new Error(`the fake carrier has no ${awaiting.join(' or ')} ${kind}${options.subject === undefined ? '' : ` for ${options.subject}`} to decide`);
      s.status = outcome;
      if (outcome === 'expired') campaignNumbers.delete(s.ref);
      if (kind === 'port-in' && outcome === 'approved') {
        for (const number of s.subject.split(',')) if (!offers.has(number)) offers.set(number, { number, country: number.startsWith('+1') ? 'US' : 'GB', type: 'local', abilities: ['sms', 'mms', 'voice'], region: null, monthlyPriceMicros: priceOf('local') });
      }
      return deliverReview(s, {
        kind: wanted,
        carrierId: s.ref,
        outcome,
        ...(outcome === 'approved' ? {} : { reason: options.reason ?? (outcome === 'rejected' ? 'The carrier rejected it.' : outcome === 'suspended' ? 'The carriers suspended the campaign.' : 'The carriers ended the campaign.') }),
        ...(options.field === undefined ? {} : { field: options.field }),
        ...(options.notFiled === true ? { notFiled: true } : {}),
        ...(wanted === 'a2p-campaign' ? { problems: options.problems ?? [], limits: options.limits ?? [] } : {}),
      });
    },
    loseNextFiling() {
      loseNext = true;
    },
    refuseNextFiling(reason, field) {
      refuseNext = { reason, field: field ?? null };
    },
    registersNumbersLater(on) {
      registersLater = on;
    },
    async registerNumber(phone, status, options) {
      const o = typeof options === 'string' ? { reason: options } : (options ?? {});
      const number = [...numbers].reverse().find((n) => n.number === phone && n.status === 'active');
      if (!number) throw new Error(`the fake carrier holds no active ${phone} to register`);
      const campaign = o.campaign ?? [...campaignNumbers.entries()].find(([, refs]) => refs.includes(number.ref))?.[0];
      const answer = await post(number.account, 'registration', { numberRef: number.ref, status, at: o.at ?? Date.now(), ...(campaign === undefined ? {} : { campaignRef: campaign }), ...(o.reason === undefined ? {} : { reason: o.reason }) });
      return { status: answer.status, externalId: number.ref };
    },
    numberPool(campaignRef, size) {
      pools.set(campaignRef, size);
    },
    useCasesFor(subject, useCases) {
      useCasesBySubject.set(subject, useCases);
    },
    correctsInPlace(on) {
      inPlace = on;
    },
    refuseWithdrawNext(reason) {
      withdrawRefusal = reason;
    },
    withdrawn,
    campaignNumbers,
    regulation(country, type, rules) {
      regulations.set(`${country}:${type}`, rules);
    },
    rejectAddressNext(reason) {
      addressRejection = reason;
    },
    code(phone) {
      const known = codesByPhone.get(phone);
      if (known !== undefined) return known;
      const brand = [...submissions].reverse().find((s) => s.kind === 'a2p-brand' && codes.has(s.ref));
      const code = brand ? codes.get(brand.ref) : undefined;
      if (code === undefined) throw new Error(`the fake carrier gave no code to ${phone}`);
      return code;
    },
    keypad(phone) {
      keypadPhones.add(phone);
    },
    async type(phone, digits) {
      const waiting = keypadCalls.get(phone);
      if (!waiting) throw new Error(`the fake carrier has no keypad verification call to ${phone} waiting for a code`);
      keypadCalls.delete(phone);
      const call = calls.find((c) => c.id === waiting.ref);
      if (call) {
        call.heard.push(`typed:${digits}`);
        call.outcome = 'ended';
      }
      const typed = digits === waiting.code;
      const s: Submission = { ref: waiting.ref, kind: 'caller-id', subject: phone, details: {}, account: waiting.account, status: typed ? 'approved' : 'rejected', at: new Date().toISOString() };
      return deliverReview(s, { kind: 'caller-id', carrierId: waiting.ref, outcome: s.status, ...(typed ? {} : { reason: 'The code typed on the phone did not match.' }) });
    },
    async portOut(phone) {
      const number = [...numbers].reverse().find((n) => n.number === phone && n.status === 'active');
      if (!number) throw new Error(`the fake carrier holds no active ${phone} to port out`);
      number.status = 'ported-out';
      const s: Submission = { ref: ref('PO'), kind: 'port', subject: phone, details: { direction: 'out' }, account: number.account, status: 'approved', at: new Date().toISOString() };
      submissions.push(s);
      const answer = await post(number.account, 'review', { kind: 'port', carrierId: s.ref, outcome: 'approved', direction: 'out', number: phone, numberRef: number.ref });
      return { status: answer.status, externalId: s.ref };
    },
    ownAccount(provider, list) {
      const keys: Record<string, string> = provider === 'twilio' ? { accountSid: ref('AC'), authToken: randomBytes(16).toString('hex') } : provider === 'sip' ? { carrier: 'zadarma', numbers: list.join(',') } : { apiKey: `KEY${randomBytes(16).toString('hex')}` };
      const events = { provider, account: keys['accountSid'] ?? ref(provider === 'sip' ? 'SIP' : 'TX'), secret: randomBytes(24).toString('hex') };
      accounts.set(events.account, { secret: events.secret, subAccountId: null, provider });
      for (const number of list) ownNumbers.set(number, events.account);
      ownAccounts.push({ provider, numbers: [...list], here: [], keys, suspended: false, events });
      return keys;
    },
    suspend(provider) {
      for (const own of ownAccounts) if (own.provider === provider) own.suspended = true;
    },
  };

  const voice: FakeVoice = {
    calls,
    failNext(next) {
      failure = next;
    },
    async ring(input) {
      const call = newCall({ direction: 'inbound', from: input.from, to: input.to, channel: input.channel ?? 'call', ...(input.room === undefined ? {} : { id: `sip:${input.room}` }) });
      const options = { ...(input.signedBy === undefined ? {} : { signedBy: input.signedBy }), ...(input.signature === undefined ? {} : { signature: input.signature }), ...(input.times === undefined ? {} : { times: input.times }) };
      const rung = await report(call, { event: 'ringing', from: input.from, to: input.to, channel: call.channel, ...(input.spam === undefined ? {} : { spam: input.spam }), ...(input.room === undefined ? {} : { room: input.room }) }, options);
      if (input.room === undefined || !call.legs.some((l) => l.to.startsWith('sip:'))) return rung;
      call.sipAnswered = Date.now();
      await report(call, { event: 'answered', at: new Date(call.sipAnswered).toISOString() });
      return rung;
    },
    async answer(callId) {
      const call = findCall(callId);
      if (call.room !== null && !call.legs.some((l) => l.to.startsWith('sip:'))) {
        for (const leg of call.legs) if (leg.state === 'ringing') leg.state = 'connected';
        call.outcome = 'connected';
        const sip = `sip:${call.room}@sip.rooms.fake`;
        call.legs.push({ to: sip, state: 'connected' });
        roomHooks()?.bridge({ carrierCallId: call.id, sip, from: call.from, to: call.to, channel: call.channel, direction: 'outbound' });
        return { status: 200, externalId: call.id };
      }
      const leg = call.legs.find((l) => l.state === 'ringing' && !l.to.startsWith('user:')) ?? call.legs.find((l) => l.state === 'ringing');
      if (leg) {
        leg.state = 'connected';
        leg.since = call.talkedSeconds;
      }
      call.outcome = 'connected';
      if (call.recordFromAnswer) call.recording = true;
      return report(call, { event: 'answered', ...(leg ? { leg: leg.to } : {}), ...(call.detectMachine === true ? { answeredBy: 'human' } : {}) });
    },
    async talk(callId, seconds) {
      const call = findCall(callId);
      call.talkedSeconds += seconds;
      if (call.recording) call.recordedSeconds += seconds;
      if (!call.recording) return { status: 200, externalId: call.id };
      return report(call, { event: 'recording', durationSeconds: call.talkedSeconds, recording: { contentType: 'audio/wav', contentBase64: '', seconds: call.recordedSeconds } });
    },
    async noAnswer(callId) {
      const call = findCall(callId);
      const ringing = call.legs.filter((l) => l.state === 'ringing');
      for (const leg of ringing) leg.state = 'no-answer';
      if (call.direction === 'outbound' && !call.legs.some((l) => l.state === 'connected')) call.outcome = 'ended';
      const dialled = call.direction === 'inbound' || call.viaSoftphone === true;
      if (!dialled) {
        call.endReported = true;
        return report(call, { event: 'no-answer', durationSeconds: 0 });
      }
      await legsEnded(call, (leg) => ringing.includes(leg));
      const answer = await report(call, { event: 'no-answer', dial: true, legRef: ref('CA'), ...(ringing.length === 1 && ringing[0] ? { leg: ringing[0].to } : {}) });
      if (call.direction === 'outbound' && answer.status < 300) await ended(call);
      return answer;
    },
    async machineAnswers(callId) {
      const call = findCall(callId);
      const leg = call.legs.find((l) => l.state === 'ringing' && !l.to.startsWith('user:'));
      if (leg) leg.state = 'connected';
      call.outcome = 'voicemail';
      return report(call, { event: 'answered', answeredBy: 'machine', ...(leg ? { leg: leg.to } : {}) });
    },
    async hangup(callId) {
      const call = findCall(callId);
      call.legs = call.legs.map((l) => (l.state === 'ringing' ? { ...l, state: 'cancelled' } : l.state === 'connected' ? { ...l, state: 'ended' } : l));
      if (call.outcome !== 'voicemail' && call.outcome !== 'rejected') call.outcome = 'ended';
      call.recording = false;
      if (call.room !== null) roomHooks()?.hungUp(call.id);
      if (placedByRoom.has(call.id)) return { status: 200, externalId: call.id };
      return ended(call);
    },
    async press(callId, digits) {
      return report(findCall(callId), { event: 'digits', digits });
    },
    async leaveVoicemail(callId, seconds, words) {
      const call = findCall(callId);
      call.outcome = 'voicemail';
      call.recordedSeconds += seconds;
      const left = await report(call, { event: 'voicemail', words, durationSeconds: seconds, recording: { contentType: 'audio/wav', contentBase64: '', seconds } });
      if (left.status < 300) await ended(call, call.talkedSeconds + seconds);
      return left;
    },
    async say(callId, who, words, options) {
      const call = findCall(callId);
      const user = call.legs.find((l) => l.to.startsWith('user:') && l.state === 'connected');
      const leg = who === 'business' ? { leg: 'business' } : who === 'user' && user ? { leg: user.to } : {};
      const answer = await post(accountForCall(call), 'call', { carrierCallId: call.id, ...(call.named === null ? {} : { callId: call.named }), event: 'speech', words, durationSeconds: call.talkedSeconds, ...leg, ...(options?.at === undefined ? {} : { at: options.at }) });
      return { status: answer.status, externalId: call.id };
    },
    dropFails(to, reason, seconds = 0) {
      dropFailures.set(to, { reason, seconds });
    },
    dropAnswered(to) {
      dropFailures.set(to, { reason: 'A person answered, so no voicemail was left.', seconds: 4 });
    },
    dropOutcomeUnknown(to) {
      dropsUnknown.add(to);
    },
    whatsAppCallPermission(from, to, allowed) {
      permissions.set(`${from}\u0000${to}`, allowed);
    },
    callPermission: (from, to) => permissions.get(`${from}\u0000${to}`) ?? false,
    async endsReported() {
      if (sendingEnd.getStore() === true) return;
      while (endsDue.size > 0 || endsSending.size > 0) {
        for (const [call, timer] of endsDue) {
          clearTimeout(timer);
          sendEnd(call);
        }
        await Promise.all(endsSending);
      }
    },
  };

  const provider: CarrierPort = {
    provider: CARRIER_PROVIDER,
    openAccount(subAccountId) {
      const known = accountOfSub.get(subAccountId);
      if (known !== undefined) {
        const found = accounts.get(known);
        if (found) return Promise.resolve({ account: known, secret: found.secret });
      }
      const account = ref('AC');
      const secret = randomBytes(24).toString('hex');
      accounts.set(account, { secret, subAccountId, provider: CARRIER_PROVIDER });
      accountOfSub.set(subAccountId, account);
      return Promise.resolve({ account, secret });
    },
    search(query) {
      searches.push({ country: query.country, ...(query.areaCode === undefined ? {} : { areaCode: query.areaCode }), ...(query.locality === undefined ? {} : { locality: query.locality }), ...(query.contains === undefined ? {} : { contains: query.contains }), ...(query.type === undefined ? {} : { type: query.type }), limit: query.limit });
      const refusal = searchRefusal ?? (query.areaCode !== undefined && !/^\d+$/.test(query.areaCode) ? `${query.areaCode} is not a valid integer: 'AreaCode'` : null);
      searchRefusal = null;
      if (refusal !== null) return Promise.resolve({ ok: false as const, reason: refusal });
      const out: OfferedNumber[] = [];
      const fits = (o: OfferedNumber) =>
        o.country === query.country &&
        !held(o.number) &&
        (query.type === undefined || o.type === query.type) &&
        (query.abilities ?? []).every((a) => o.abilities.includes(a)) &&
        (query.areaCode === undefined || o.number.startsWith(`+1${query.areaCode}`)) &&
        (query.locality === undefined || townMode !== 'kept' || o.locality === query.locality) &&
        (query.contains === undefined || o.number.includes(query.contains.replace(/\D/g, '')));
      for (const o of offers.values()) if (out.length < query.limit && fits(o)) out.push(o);
      if (query.country === 'US') {
        const area = query.type === 'toll-free' ? '833' : (query.areaCode ?? '202');
        for (let n = 9500; out.length < query.limit && n < 10_000; n++) {
          const found = stock(`+1${area}555${n}`);
          if (found && fits(found) && !out.some((o) => o.number === found.number)) out.push(found);
        }
      }
      if (townMode === 'unnamed') return Promise.resolve(out.map((o) => ({ number: o.number, country: o.country, type: o.type, abilities: o.abilities, region: o.region, monthlyPriceMicros: o.monthlyPriceMicros })));
      return Promise.resolve(out);
    },
    offered: (number) => Promise.resolve(stock(number)),
    buy(number, options) {
      const problem = fail();
      if (problem) return Promise.resolve({ ok: false as const, reason: problem.message });
      if (!accounts.has(options.account)) return Promise.resolve({ ok: false as const, reason: `The carrier has no account ${options.account}.` });
      const holder = numbers.find((n) => n.number === number && n.status === 'active');
      if (holder?.account === options.account) return Promise.resolve({ ok: true as const, ref: holder.ref });
      if (holder) return Promise.resolve({ ok: false as const, reason: 'The carrier has already sold this number.' });
      if (!stock(number)) return Promise.resolve({ ok: false as const, reason: 'The carrier does not offer this number.' });
      const id = ref('PN');
      numbers.push({ ref: id, number, account: options.account, status: 'active' });
      return Promise.resolve({ ok: true as const, ref: id });
    },
    release(id) {
      const found = numbers.find((n) => n.ref === id);
      if (found && found.status === 'active') found.status = 'released';
      return Promise.resolve();
    },
    restore(id) {
      const found = numbers.find((n) => n.ref === id);
      if (!found || found.status === 'ported-out' || numbers.some((n) => n !== found && n.number === found.number && n.status === 'active')) return Promise.resolve(false);
      found.status = 'active';
      return Promise.resolve(true);
    },
    move(id, account) {
      const found = numbers.find((n) => n.ref === id);
      if (!found || !accounts.has(account)) return Promise.resolve({ ok: false as const, reason: 'The carrier cannot move this number.' });
      found.account = account;
      return Promise.resolve({ ok: true as const, ref: id });
    },
    emergencyAddress(id, address) {
      if (addressRejection !== null) {
        const reason = addressRejection;
        addressRejection = null;
        return Promise.resolve({ ok: false as const, reason });
      }
      const number = numbers.find((n) => n.ref === id);
      submissions.push({ ref: id, kind: 'emergency-address', subject: number?.number ?? id, details: { address }, account: number?.account ?? null, status: 'approved', at: new Date().toISOString() });
      return Promise.resolve({ ok: true as const });
    },
    async submit(kind, subject, details, options = {}) {
      const named = options.account ?? (typeof details['account'] === 'string' ? details['account'] : null);
      if (refuseNext !== null) {
        const { reason, field } = refuseNext;
        refuseNext = null;
        return { ref: `refused:${ref('NO')}`, status: 'rejected' as const, reason, field };
      }
      if (kind === 'a2p-brand' && whileFiling !== null) {
        const look = whileFiling;
        whileFiling = null;
        await look({ account: named });
      }
      if (kind === 'a2p-brand' && brandFilingRefusal !== null) {
        const reason = brandFilingRefusal;
        brandFilingRefusal = null;
        return { ref: `refused:${ref(kind.replace(/[^a-z]/g, '').slice(0, 2).toUpperCase())}`, status: 'rejected' as const, reason, field: null };
      }
      const replaced = kind === 'a2p-campaign' && typeof details['replaces'] === 'string' ? submissions.find((s) => s.ref === details['replaces'] && s.status === 'rejected') : undefined;
      const corrected = replaced !== undefined && inPlace && FIXED.every((k) => JSON.stringify(replaced.details[k] ?? null) === JSON.stringify(details[k] ?? null));
      if (kind === 'a2p-campaign' && details['inPlaceOnly'] === true && !corrected) {
        return { ref: `refused:${ref('NO')}`, status: 'rejected' as const, reason: 'The carrier registers this correction as a new campaign in place of the failed one.', field: null };
      }
      if (replaced !== undefined) {
        replaced.status = corrected ? 'corrected' : 'withdrawn';
        if (!corrected) withdrawn.push(replaced.ref);
      }
      const lost = loseNext;
      loseNext = false;
      const id = corrected && replaced !== undefined ? replaced.ref : lost ? `unknown:${ref('LOST')}` : ref(kind.replace(/[^a-z]/g, '').slice(0, 2).toUpperCase());
      submissions.push({ ref: id, kind, subject, details, account: named, status: 'pending', at: new Date().toISOString() });
      if (kind === 'a2p-brand') codes.set(id, String(randomInt(100_000, 1_000_000)));
      if (kind === 'a2p-brand' && loseBrandAnswer) {
        loseBrandAnswer = false;
        return { ref: id, status: 'pending' as const, reason: null, field: null, unknown: true as const };
      }
      return { ref: id, status: 'pending' as const, reason: null, field: null, ...(lost ? { unknown: true as const } : {}), ...(corrected ? { inPlace: true as const } : {}), ...(kind === 'a2p-brand' && mock ? { mock: true as const } : {}) };
    },
    joinCampaign(numberRef, campaignRef) {
      const campaign = [...submissions].reverse().find((s) => s.ref === campaignRef && s.kind === 'a2p-campaign');
      if (campaign?.status !== 'approved') return Promise.resolve({ ok: false as const, reason: 'The carrier has no approved campaign by that reference.' });
      const mine = campaignNumbers.get(campaignRef) ?? [];
      if (!mine.includes(numberRef) && mine.length >= (pools.get(campaignRef) ?? 400)) return Promise.resolve({ ok: false as const, reason: 'Messaging Service Number Pool size limit reached' });
      for (const [other, refs] of campaignNumbers) if (other !== campaignRef) campaignNumbers.set(other, refs.filter((r) => r !== numberRef));
      if (!mine.includes(numberRef)) campaignNumbers.set(campaignRef, [...mine, numberRef]);
      return Promise.resolve({ ok: true as const, ...(registersLater ? { registered: false } : {}) });
    },
    useCases(brandRef) {
      const brand = submissions.find((s) => s.ref === brandRef && s.kind === 'a2p-brand');
      return Promise.resolve(brand === undefined ? null : (useCasesBySubject.get(brand.subject) ?? null));
    },
    withdraw(_kind, id) {
      if (withdrawRefusal !== null) {
        const reason = withdrawRefusal;
        withdrawRefusal = null;
        return Promise.resolve({ ok: false as const, reason });
      }
      const campaign = [...submissions].reverse().find((s) => s.ref === id && s.kind === 'a2p-campaign');
      if (campaign !== undefined && campaign.status !== 'withdrawn') {
        campaign.status = 'withdrawn';
        withdrawn.push(id);
        campaignNumbers.delete(id);
      }
      return Promise.resolve({ ok: true as const });
    },
    requirements({ country, numberType }) {
      const key = `${country}:${numberType}`;
      return Promise.resolve(regulations.has(key) ? (regulations.get(key) ?? null) : simulatedRequirements(country));
    },
    confirm(_kind, id, code) {
      return Promise.resolve(codes.get(id) === code);
    },
    get soleProprietorConfirms() {
      return confirmation;
    },
    async brand(id, ask, options) {
      if (meeting !== null) {
        const met = meeting;
        await new Promise<void>((resolve) => {
          met.waiting.push(resolve);
          if (met.waiting.length >= met.want) {
            meeting = null;
            for (const go of met.waiting) go();
          } else {
            setTimeout(() => {
              if (meeting === met) meeting = null;
              resolve();
            }, 5_000);
          }
        });
      }
      const s = submissions.find((x) => x.ref === id && x.kind === 'a2p-brand');
      if (!s || (s.account !== null && s.account !== options.account)) return Promise.resolve({ ok: false as const, reason: 'The carrier does not know this brand in the Sub-account.' });
      if (brandRefusal !== null) {
        const reason = brandRefusal;
        brandRefusal = null;
        return Promise.resolve({ ok: false as const, reason });
      }
      const again = options.ask !== undefined && brandAsks.some((a) => a.ref === id && a.ask.kind === ask.kind && a.under === options.ask);
      if (!again) brandAsks.push({ ref: id, ask, under: options.ask ?? null });
      if (ask.kind === 'resend-code') {
        if (!again) codes.set(id, String(randomInt(100_000, 1_000_000)));
        return Promise.resolve({ ok: true as const, facts: null });
      }
      s.status = 'pending';
      return Promise.resolve(ask.kind === 'retry-authentication' ? { ok: true as const, facts: null } : { ok: true as const, facts: null, byHand: true as const });
    },
    lookup(phone) {
      lookups.push({ phone, at: new Date().toISOString() });
      const set = lineTypes.get(phone);
      if (set) return Promise.resolve(set);
      return Promise.resolve(/^\+[1-9]\d{6,14}$/.test(phone) ? { lineType: 'mobile' as const, carrier: 'Fake Mobile' } : { lineType: 'invalid' as const, carrier: null });
    },
    call(input) {
      const problem = fail();
      if (problem) return Promise.resolve({ ok: false as const, reason: problem.message });
      const legs: Leg[] = [];
      if (input.ringUser !== null) legs.push({ to: `user:${input.ringUser}`, state: 'connected' });
      legs.push({ to: input.to, state: 'ringing' });
      const call = newCall({ direction: 'outbound', channel: input.channel ?? 'call', from: input.from, to: input.to, callerName: input.callerName, emergency: input.emergency, emergencyAddress: input.emergencyAddress, legs, recordFromAnswer: input.record === true, named: input.callId ?? null, viaSoftphone: input.ringUser !== null, detectMachine: input.detectMachine === true, ...(input.transcribe === true ? { transcribing: true } : {}) });
      return Promise.resolve({ ok: true as const, ref: call.id });
    },
    whatsAppNumber(number, account) {
      if (!accounts.has(account)) return Promise.resolve({ ok: false as const, reason: `The carrier has no account ${account}.` });
      whatsApp.set(number, account);
      return Promise.resolve({ ok: true as const, ref: ref('WA') });
    },
    whatsAppCallPermission: (user, business) => Promise.resolve(permissions.get(`${user}\u0000${business}`) ?? false),
    requestWhatsAppCallPermission: () => Promise.resolve({ ok: true as const }),
    control(id, change) {
      const call = calls.find((c) => c.id === id);
      if (!call) return Promise.resolve({ ok: false as const, reason: 'The carrier has no such call.' });
      if (call.outcome === 'ended' || call.outcome === 'rejected') return Promise.resolve({ ok: false as const, reason: 'The call has ended.' });
      call.controls.push(change);
      switch (change.kind) {
        case 'leg':
          call.legs.push({ to: change.leg.to, state: 'ringing' });
          if (call.recording || call.heard.includes('notice')) call.heard.push('notice');
          break;
        case 'connect': {
          for (const leg of call.legs) {
            if (leg.to === change.to) leg.state = 'connected';
            else if (leg.state === 'ringing' && leg.to.startsWith('user:')) leg.state = 'cancelled';
          }
          if (!call.legs.some((l) => l.to === change.to)) call.legs.push({ to: change.to, state: 'connected' });
          call.outcome = 'connected';
          break;
        }
        case 'leave':
          for (const leg of call.legs) if (leg.to === change.to && leg.state === 'connected') leg.state = 'ended';
          break;
        case 'stop-recording':
          call.recording = false;
          break;
        case 'hangup': {
          call.legs = call.legs.map((l) => (l.state === 'ringing' ? { ...l, state: 'cancelled' } : l.state === 'connected' ? { ...l, state: 'ended' } : l));
          call.outcome = 'ended';
          call.recording = false;
          endLater(call);
          break;
        }
        case 'redirect':
          call.legs = call.legs.map((l) => (l.state === 'ringing' ? { ...l, state: 'cancelled' } : l));
          obey(call, change.instructions);
          break;
        case 'tone':
          call.heard.push(`${change.tone}-tone`);
          break;
        case 'bridge': {
          const other = calls.find((c) => c.id === change.ref);
          if (other && !call.legs.some((l) => l.to === other.to)) call.legs.push({ to: other.to, state: 'connected' });
          if (other) {
            call.joined = other.id;
            other.joined = call.id;
          }
          call.outcome = 'connected';
          if (change.notice) call.heard.push('notice');
          break;
        }
        default:
          break;
      }
      return Promise.resolve({ ok: true as const });
    },
    drop(input) {
      const problem = fail();
      if (problem) return Promise.resolve({ ok: false as const, reason: problem.message });
      const failed = dropFailures.get(input.to) ?? null;
      dropFailures.delete(input.to);
      const call = newCall({ direction: 'outbound', from: input.from, to: input.to, drop: true, script: input.script, legs: [{ to: input.to, state: 'ringing' }] });
      if (dropsUnknown.delete(input.to)) return Promise.reject(new Error('The carrier took the drop but did not answer in time.'));
      if (accountOf(input.from) !== null) reportDrop(call, failed);
      else undelivered.push({ what: `the drop ${call.id}`, error: `no carrier account holds ${input.from}` });
      return Promise.resolve({ ok: true as const, ref: call.id });
    },
    verificationCall(phone, options = {}) {
      const code = String(randomInt(100_000, 1_000_000));
      codesByPhone.set(phone, code);
      if (keypadPhones.has(phone)) {
        const call = newCall({ direction: 'outbound', from: 'carrier', to: phone, outcome: 'ringing' });
        keypadCalls.set(phone, { ref: call.id, code, account: options.account ?? null });
        return Promise.resolve({ ref: call.id, code, flow: 'keypad' as const });
      }
      const call = newCall({ direction: 'outbound', from: 'carrier', to: phone, outcome: 'ended' });
      call.heard.push(`code:${code}`);
      return Promise.resolve({ ref: call.id, code });
    },
    portOutPin(id) {
      let pin = pins.get(id);
      if (pin === undefined) {
        pin = String(randomInt(1000, 10_000));
        pins.set(id, pin);
      }
      return Promise.resolve(pin);
    },
    async senderName(account, name, options) {
      if (senderNameSignIn !== null && !(await senderNameSignIn(account))) return { ok: false as const, reason: 'The carrier account has no credentials to sign in with.' };
      if (name === null) {
        senderNames.delete(account);
        return { ok: true as const, ref: '' };
      }
      if (senderNameRefusal !== null) {
        const reason = senderNameRefusal;
        senderNameRefusal = null;
        return { ok: false as const, reason };
      }
      const held = senderNames.get(account);
      if (held?.name === name) return { ok: true as const, ref: held.sid };
      const sid = `AI${randomBytes(16).toString('hex')}`;
      senderNames.set(account, { name, sid, ref: options.ref });
      return { ok: true as const, ref: sid };
    },
  };

  const rooms = {
    dial(input: { from: string; to: string; room: string }) {
      const call = newCall({ direction: 'outbound', from: input.from, to: input.to, legs: [{ to: input.to, state: 'ringing' }], room: input.room });
      placedByRoom.add(call.id);
      return Promise.resolve({ carrierCallId: call.id });
    },
    async end(carrierCallId: string) {
      const call = calls.find((c) => c.id === carrierCallId);
      if (!call || call.outcome === 'ended') return;
      call.legs = call.legs.map((l) => (l.state === 'ringing' ? { ...l, state: 'cancelled' } : l.state === 'connected' ? { ...l, state: 'ended' } : l));
      call.outcome = 'ended';
      call.recording = false;
      if (placedByRoom.has(call.id)) return;
      try {
        await ended(call);
      } catch (error) {
        undelivered.push({ what: `the end of ${call.id}`, error: String(error) });
      }
    },
  };

  return { carrier, voice, provider, rooms };
}
