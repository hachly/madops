// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { displayPhone } from '@mados/shared/phone';
import type { ToolOutput } from '../../api/tools.generated.ts';
import type { Translate } from '../../i18n/translator.ts';

export type CallStatus = 'blocked' | 'queued' | 'ringing' | 'in-progress' | 'completed' | 'missed' | 'voicemail' | 'forwarded' | 'rejected' | 'failed' | 'busy';

export type NoticeWords = NonNullable<ToolOutput<'phone-numbers.update'>['recording']['noticeWords']>;

export interface Call {
  id: string;
  conversationId: string | null;
  contactId: string | null;
  contactName?: string | null;
  channel: 'call' | 'whatsapp';
  channelAccountId: string | null;
  direction: 'inbound' | 'outbound';
  from: string;
  to: string;
  callerId: string;
  status: CallStatus;
  result: ToolOutput<'calls.list'>['calls'][number]['result'];
  statusDetail: string | null;
  blockedReason: string | null;
  userId: string | null;
  answeredBy: string | null;
  startedAt: string;
  answeredAt: string | null;
  endedAt: string | null;
  durationSeconds: number | null;
  muted: boolean;
  onHold: boolean;
  emergency: boolean;
  spam: boolean;
  logged: boolean;
  outcomeId: string | null;
  outcome: string | null;
  notes: string | null;
  legs: { to: string; userId: string | null; state: string; kind: string; muted?: boolean }[];
  recording: { state: 'off' | 'recording' | 'stopped' | 'expired' | 'not-consented' | 'failed'; noticePlayed: boolean; unavailable?: true };
  transcription: { state: 'off' | 'pending' | 'ready' | 'stopped' | 'skipped'; reason: string | null };
  byAiAgent: boolean;
  aiAgentName: string | null;
  noVoicemail?: true;
}

export interface Address {
  lines: string[];
  city: string;
  region: string | null;
  postalCode: string | null;
  country: string;
}

export type EmergencyAddressStatus = NonNullable<ToolOutput<'phone-numbers.list'>['numbers'][number]['emergencyAddress']>['status'];

export interface PhoneNumber {
  id: string;
  number: string;
  name: string;
  country: string;
  type: 'local' | 'mobile' | 'toll-free';
  abilities: ('sms' | 'mms' | 'voice')[];
  source: 'bought' | 'ported' | 'own-provider';
  voiceMode?: 'telnyx-call-control';
  status: 'active' | 'released' | 'gone' | 'closed';
  releasedAt: string | null;
  monthlyPrice: { amountMicros: number; currency: string } | null;
  emergencyAddress: { address: Address; status: EmergencyAddressStatus; rejectionReason: string | null } | null;
  canCall: boolean;
  routing: ToolOutput<'phone-numbers.list'>['numbers'][number]['routing'];
  channel: 'call' | 'whatsapp';
  cannotText: ToolOutput<'phone-numbers.list'>['numbers'][number]['cannotText'];
  recording: { record: boolean; transcribe: boolean; noticeWords: NoticeWords | null };
  campaignId: string | null;
  displayName: { name: string; status: 'draft' | 'pending' | 'approved' | 'rejected' } | null;
  userIds: string[];
  default: boolean;
  usedBy: { kind: string; id: string; name: string }[];
}

const digits = (text: string) => text.replace(/\D/g, '');

export function ownName(name: string, number: string | null | undefined): string | null {
  const named = name.trim();
  if (named === '') return null;
  if (number && /^[\d\s()+.-]+$/.test(named) && digits(named).length >= 7 && digits(number).endsWith(digits(named))) return null;
  return named;
}

export function numberLabel(name: string, number: string, named: (name: string) => string): string {
  const own = ownName(name, number);
  return own === null ? number : named(own);
}

export function accountLabel(account: { name: string; displayName?: string | null; address?: string | null }): string {
  const name = account.displayName ?? account.name;
  if (!account.address) return name;
  const address = displayPhone(account.address);
  return numberLabel(name, address, (own) => `${own} (${address})`);
}

export interface OfferedNumber {
  number: string;
  country: string;
  type: 'local' | 'mobile' | 'toll-free';
  abilities: string[];
  region: string | null;
  locality: string | null;
  monthlyPrice: { amountMicros: number; currency: string } | null;
}

const legOf = (call: Call, me: string | undefined) => call.legs.findLast((leg) => leg.userId !== null && leg.userId === me);

export function leftBy(call: Call, me: string | undefined): boolean {
  const own = call.legs.filter((leg) => leg.userId !== null && leg.userId === me).map((leg) => leg.state);
  return !own.includes('connected') && ['ended', 'cancelled', 'no-answer'].includes(own.at(-1) ?? '');
}

export function mutedFor(call: Call, me: string | undefined): boolean {
  const own = legOf(call, me);
  return own && call.legs.some((leg) => leg.muted !== undefined) ? own.muted === true : call.muted;
}

export function isLive(call: Call, me: string | undefined): boolean {
  return call.endedAt === null && !leftBy(call, me) && (call.status === 'queued' || call.status === 'ringing' || call.status === 'in-progress');
}

export function clock(seconds: number): string {
  const s = Math.max(0, Math.floor(seconds));
  const h = Math.floor(s / 3600);
  const m = Math.floor((s % 3600) / 60);
  const rest = String(s % 60).padStart(2, '0');
  return h > 0 ? `${h}:${String(m).padStart(2, '0')}:${rest}` : `${m}:${rest}`;
}

export const isMissed = (call: { direction: string; result: string }) => call.direction === 'inbound' && !['answered', 'completed', 'forwarded', 'ringing', 'queued'].includes(call.result);

export const resultOf = (call: { direction: string; result: string }) => (call.result === 'missed' && call.direction === 'outbound' ? 'no-answer' : call.result);

export const shownStatus = (call: Call) => (call.result === 'missed' ? resultOf(call) : call.status);

export const otherParty = (call: Call) => (call.direction === 'inbound' ? call.from : call.to);

export const isAnonymous = (call: Call) => otherParty(call) === 'anonymous';

export const shownParty = (call: Call, t: Translate) => (isAnonymous(call) ? t('phone.log.anonymous') : displayPhone(otherParty(call)));

export const CALL_READS = ['calls.list', 'conversations.messages.list', 'conversations.list'] as const;
