// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { createHash } from 'node:crypto';
import { RelayRefusal, defineSeam, type RelayConnector } from '@mados/relay';
import type { Ability, NumberType } from './schemas.ts';

export interface OfferedNumber {
  number: string;
  country: string;
  type: NumberType;
  abilities: Ability[];
  region: string | null;
  locality?: string | null;
  monthlyPriceMicros: number;
}

export interface NumberQuery {
  country: string;
  areaCode?: string;
  locality?: string;
  contains?: string;
  type?: NumberType;
  abilities?: Ability[];
  limit: number;
}

export type ReviewKind = 'regulatory-bundle' | 'a2p-brand' | 'a2p-campaign' | 'toll-free' | 'port' | 'display-name' | 'emergency-address' | 'caller-id';

export interface ReviewAnswer {
  ref: string;
  status: 'pending' | 'approved' | 'rejected';
  reason: string | null;
  field: string | null;
  unknown?: true;
  mock?: true;
  inPlace?: true;
}

export interface CallLegRequest {
  to: string;
  kind: 'original' | 'transfer' | 'participant' | 'forward';
}

export type NotDone = {
  ok: false;
  reason: string;
  unknown?: true;
  retryable?: boolean;
  credentialsRefused?: true;
  moved?: true;
};

export type CarrierResult = { ok: true; ref: string } | NotDone;

export interface SoftphoneKey {
  id: string;
  secret?: string;
}

export type CallControl =
  | { kind: 'leg'; leg: CallLegRequest }
  | { kind: 'connect'; to: string }
  | { kind: 'leave'; to: string }
  | { kind: 'mute' | 'hold'; on: boolean }
  | { kind: 'digits'; digits: string }
  | { kind: 'stop-recording'; transcript?: boolean }
  | { kind: 'hangup' }
  | { kind: 'redirect'; instructions: string; eventId?: string }
  | { kind: 'tone'; tone: 'warning' }
  | { kind: 'bridge'; ref: string; notice: boolean };

export interface BundleField {
  key: string;
  label: string;
  description: string;
  required: boolean;
  choices?: string[];
  pattern?: string;
}

export interface BundleDocument {
  key: string;
  label: string;
  description: string;
  accepted: {
    type: string;
    label: string;
    file: boolean;
    fields: string[];
  }[];
}

export interface BundleRequirements {
  fields: BundleField[];
  documents: BundleDocument[];
  nameField: string | null;
  addressIn: string | null;
  answered?: Readonly<Record<string, string>>;
}

export type CarrierGroup = 'standard' | 'light';

export interface BrandFacts {
  status: 'pending' | 'in-review' | 'approved' | 'failed' | 'suspended' | 'deletion-pending' | 'deleted' | 'deletion-failed';
  identity?: 'self-declared' | 'unverified' | 'verified' | 'vetted-verified' | null | undefined;
  score?: number | null | undefined;
  registryId?: string | null | undefined;
  russell3000?: boolean | null | undefined;
  feedback?: string[] | undefined;
  reason?: string | null | undefined;
  errors?: { errorCode: string | null; description: string }[] | undefined;
  vetting?: 'pending' | 'vetted' | 'failed' | null | undefined;
  authentication?: 'pending' | 'verified' | 'expired' | 'failed' | null | undefined;
  confirmation?: 'sent' | 'confirmed' | null | undefined;
  at?: string | null | undefined;
}

export type BrandAsk =
  | { kind: 'resend-code' }
  | { kind: 'vet' }
  | { kind: 'retry-authentication'; email: string }
  | { kind: 'appeal'; category: string; explanation: string }
  | { kind: 'delete' };

export type BrandAnswer = { ok: true; facts: BrandFacts | null; byHand?: true } | NotDone;

export interface Carrier {
  readonly provider: string;
  readonly soleProprietorConfirms?: 'code' | 'reply';
  openAccount(subAccountId: string, options?: { group?: CarrierGroup; beside?: string }): Promise<{ account: string; secret: string; softphoneKey?: SoftphoneKey }>;
  search(query: NumberQuery): Promise<OfferedNumber[] | { ok: false; reason: string }>;
  offered(number: string): Promise<OfferedNumber | null>;
  buy(number: string, options: { account: string; bundleRef: string | null; ask?: string }): Promise<CarrierResult>;
  release(ref: string): Promise<void>;
  restore(ref: string, options?: { bundleRef: string | null }): Promise<boolean>;
  move(ref: string, account: string): Promise<CarrierResult>;
  emergencyAddress(ref: string, address: unknown): Promise<{ ok: true } | { ok: false; reason: string }>;
  submit(kind: ReviewKind, subject: string, details: Record<string, unknown>, options?: { account?: string; id?: string }): Promise<ReviewAnswer>;
  joinCampaign?(numberRef: string, campaignRef: string): Promise<{ ok: true; registered?: boolean } | { ok: false; reason: string }>;
  useCases?(brandRef: string, options: { account: string }): Promise<{ useCase: string; postApproval: boolean }[] | null>;
  withdraw?(kind: ReviewKind, ref: string, options: { account: string }): Promise<{ ok: true } | NotDone>;
  requirements(query: { country: string; numberType: NumberType }): Promise<BundleRequirements | null>;
  confirm(kind: ReviewKind, ref: string, code: string): Promise<boolean>;
  brand(ref: string, ask: BrandAsk, options: { account: string; ask?: string }): Promise<BrandAnswer>;
  lookup(phone: string): Promise<{ lineType: 'mobile' | 'landline' | 'voip' | 'unknown' | 'invalid'; carrier: string | null }>;
  call(call: {
    from: string;
    to: string;
    callerName: string | null;
    emergency: boolean;
    emergencyAddress: unknown;
    ringUser: string | null;
    record: boolean;
    notice: boolean;
    transcribe?: boolean;
    channel?: 'call' | 'whatsapp';
    detectMachine?: boolean;
    detectMachineLater?: boolean;
    account?: string;
    ownNumber?: { accountId: string; subAccountId: string; numberId: string };
    via?: string;
    ask?: string;
    callId?: string;
    room?: { address: string; ringSeconds: number };
  }): Promise<CarrierResult>;
  whatsAppNumber(number: string, account: string): Promise<CarrierResult>;
  whatsAppCallPermission(user: string, business: string): Promise<boolean>;
  requestWhatsAppCallPermission(user: string, business: string): Promise<{ ok: true } | { ok: false; reason: string }>;
  control(ref: string, change: CallControl): Promise<{ ok: true } | NotDone>;
  drop(drop: { from: string; to: string; script: string; ask?: string }): Promise<CarrierResult>;
  verificationCall(phone: string, options?: { account?: string; ask?: string }): Promise<{ ref: string; code: string; flow?: 'spoken' | 'keypad' }>;
  portOutPin(ref: string): Promise<string | { ok: false; reason: string }>;
  softphoneToken?(account: string, userId: string, key: SoftphoneKey): Promise<{ token: string; identity: string; expiresAt: string }>;
  callCountries?(account: string, countries: readonly string[]): Promise<{ ok: true } | { ok: false; reason: string }>;
  senderName?(account: string, name: string | null, options: { ref: string }): Promise<CarrierResult>;
}

export const CARRIER_SEAM = defineSeam<Carrier>(
  'phone.carrier',
  [
    'openAccount',
    'search',
    'offered',
    'buy',
    'release',
    'restore',
    'move',
    'emergencyAddress',
    'submit',
    'requirements',
    'joinCampaign',
    'useCases',
    'withdraw',
    'confirm',
    'brand',
    'lookup',
    'call',
    'whatsAppNumber',
    'whatsAppCallPermission',
    'requestWhatsAppCallPermission',
    'control',
    'drop',
    'verificationCall',
    'portOutPin',
    'softphoneToken',
    'callCountries',
    'senderName',
  ],
  {
    open(_method, answer) {
      if (!answer.ok) return true;
      const value = answer.value as { ok?: unknown; status?: unknown } | null;
      return value?.ok === false || value?.status === 'rejected';
    },
  },
);

export const CALL_FALLBACK_ANSWER = { data: { instructions: '<Say>We cannot take your call right now. Please try again later.</Say><Hangup/>' } } as const;

const REFUSING = ['buy', 'move', 'emergencyAddress', 'joinCampaign', 'withdraw', 'brand', 'call', 'whatsAppNumber', 'requestWhatsAppCallPermission', 'control', 'drop', 'portOutPin', 'callCountries', 'senderName'] as const;

const OPTIONAL = ['joinCampaign', 'useCases', 'withdraw', 'softphoneToken', 'callCountries', 'senderName'] as const;

export interface RelayCarrierOptions {
  provider?: string;
  optional?: readonly (typeof OPTIONAL)[number][];
  soleProprietorConfirms?: 'code' | 'reply';
}

export function relayCarrier(connector: RelayConnector, options: RelayCarrierOptions = {}): Carrier {
  const asked = (value: unknown): string | undefined => {
    const ask = (value as { ask?: unknown } | undefined)?.ask;
    return typeof ask === 'string' ? ask : undefined;
  };
  const keyed = (method: string, ...parts: (string | undefined)[]): string | undefined => (parts.includes(undefined) ? undefined : `${CARRIER_SEAM.name}:${method}:${parts.join(':')}`);
  const relayed = connector.seam(CARRIER_SEAM, {
    fixed: { provider: options.provider ?? 'twilio', soleProprietorConfirms: options.soleProprietorConfirms ?? (options.provider === undefined ? 'reply' : 'code') },
    key(method, args) {
      switch (method) {
        case 'buy':
          return keyed(method, asked(args[1]), String(args[0]));
        case 'call':
        case 'drop': {
          const { from, to } = args[0] as { from: string; to: string };
          return keyed(method, asked(args[0]), from, to);
        }
        case 'verificationCall':
          return keyed(method, asked(args[1]), String(args[0]));
        case 'brand':
          return keyed(method, asked(args[2]), String(args[0]), (args[1] as BrandAsk | undefined)?.kind);
        case 'submit': {
          const id = (args[3] as { id?: string } | undefined)?.id;
          return keyed(method, String(args[0]), id, createHash('sha256').update(JSON.stringify([args[1], args[2]])).digest('hex').slice(0, 24));
        }
        default:
          return undefined;
      }
    },
    subAccount: (method, args) => (method === 'openAccount' ? String(args[0]) : undefined),
  });
  const carrier: Record<string, unknown> = { ...relayed };
  for (const method of REFUSING) {
    const ask = (...args: unknown[]) => (relayed[method] as (...given: unknown[]) => Promise<unknown>)(...args);
    carrier[method] = (...args: unknown[]) =>
      ask(...args).catch((error: unknown) => {
        if (error instanceof RelayRefusal) return { ok: false as const, reason: error.message };
        throw error;
      });
  }
  for (const method of OPTIONAL) if (options.optional && !options.optional.includes(method)) delete carrier[method];
  return carrier as unknown as Carrier;
}

const SIMULATED_DOCUMENTS: Readonly<Record<string, { label: string; description: string }>> = {
  'proof-of-address': { label: 'Proof of address', description: 'A utility bill or bank statement for the business address from the last 3 months.' },
  'business-registration': { label: 'Business registration', description: "The business's registration certificate or an extract from the business register." },
};
const SIMULATED_RULES: Readonly<Record<string, readonly string[]>> = { GB: ['proof-of-address'], DE: ['proof-of-address', 'business-registration'], FR: ['proof-of-address'], AU: ['proof-of-address'] };

export function simulatedRequirements(country: string): BundleRequirements | null {
  const kinds = SIMULATED_RULES[country];
  if (kinds === undefined) return null;
  return {
    fields: [],
    documents: kinds.map((kind) => {
      const doc = SIMULATED_DOCUMENTS[kind] ?? { label: kind, description: '' };
      return { key: kind, label: doc.label, description: doc.description, accepted: [{ type: kind, label: doc.label, file: true, fields: ['address_sids'] }] };
    }),
    nameField: null,
    addressIn: country,
  };
}
