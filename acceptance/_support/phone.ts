// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { Harness } from '../../tests/src/boot.ts';
import type { Driver } from '../../tests/src/drivers.ts';
import type { Expect } from '../../tests/src/acceptance/types.ts';
import * as V from '../contracts/conversations.ts';
import * as P from '../contracts/phone.ts';
import * as PL from '../contracts/platform.ts';
import * as WA from '../contracts/wallet.ts';
import type { In, Out } from '../contracts/shared.ts';
import { fake } from './fakes.ts';
import type { ChannelAccount } from './messaging.ts';
import { OWNER, done, poll, rest } from './steps.ts';

export { P };

export type Num = Out<typeof P.NumberBuy>;
export type Call = Out<typeof P.CallStart>;

export const NUMBER_TOOLS: readonly string[] = [
  'channel-accounts.list',
  'wallet.topups.create',
  'phone-numbers.buy',
  'phone-numbers.emergency-address.set',
  'a2p-brands.create',
  'a2p-brands.get',
  'a2p-brands.update',
  'a2p-campaigns.create',
  'a2p-campaigns.get',
  'phone-numbers.link-campaign',
];

export const ADDRESS: In<typeof P.EmergencyAddressSet>['address'] = { lines: ['1 Main Street'], city: 'Washington', region: 'DC', postalCode: '20001', country: 'US' };

const CAST: Record<string, { subAccount: string; number: string }> = {
  'Acme main number': { subAccount: 'Acme', number: '+12025550100' },
  'Acme sales number': { subAccount: 'Acme', number: '+13125550100' },
  'Birch main number': { subAccount: 'Birch', number: '+12025550200' },
};

const funded = new WeakSet<Harness>();

export async function fund(h: Harness, expect: Expect): Promise<void> {
  if (funded.has(h)) return;
  await done(expect, rest(h, OWNER, null), WA.TopUpCreate, { amount: { amountMicros: 500_000_000, currency: 'USD' } }, 'topping up Harbor\'s Wallet');
  funded.add(h);
}

export async function buy(h: Harness, expect: Expect, number: string, name: string, subAccount = 'Acme'): Promise<Num> {
  await fund(h, expect);
  const d = rest(h, OWNER, subAccount);
  const bought = await done(expect, d, P.NumberBuy, { number, name, emergencyAddress: ADDRESS }, `buying ${name}`);
  if (bought.abilities.includes('voice') && bought.emergencyAddress?.status !== 'approved') {
    return done(expect, d, P.EmergencyAddressSet, { id: bought.id, address: ADDRESS }, `saving ${name}'s emergency address`);
  }
  return bought;
}

export async function number(h: Harness, expect: Expect, name: string): Promise<ChannelAccount> {
  const cast = CAST[name];
  if (!cast) throw new Error(`the seed's cast has no number "${name}"`);
  const d = rest(h, OWNER, cast.subAccount);
  const find = async () => (await done(expect, d, V.ChannelAccountList, {}, 'listing Channel accounts')).channelAccounts.find((a) => a.name === name);
  const found = await find();
  if (found) return found;
  const bought = await buy(h, expect, cast.number, name, cast.subAccount);
  if (bought.abilities.includes('sms')) {
    const registered = await campaign(h, expect, cast.subAccount);
    await done(expect, rest(h, `${cast.subAccount} Admin`, cast.subAccount), P.LinkCampaign, { id: bought.id, campaignId: registered.id }, `adding ${name} to the campaign`);
  }
  const made = await find();
  if (!made) throw new Error(`${name} was bought but is not a Channel account`);
  return made;
}

export const READ_MONEY = ['wallet.get'] as const;
export const ATTENTION = ['needs-attention.list'] as const;

export async function wallet(h: Harness, expect: Expect, subAccount: string | null = null): Promise<string> {
  const read = await done(expect, rest(h, OWNER, subAccount), WA.WalletGet, {}, 'reading the Wallet');
  const sub = read.subAccountWallet;
  return JSON.stringify({ account: read.account?.balance ?? null, subAccountWallet: sub ? { available: sub.available, reserved: sub.reserved } : null });
}

export async function charged(h: Harness, expect: Expect, before: string, what: string, subAccount: string | null = null): Promise<void> {
  await poll(async () => ((await wallet(h, expect, subAccount)) === before ? null : true), what);
}

export async function attention(h: Harness, expect: Expect, who: string, subAccount: string | null = 'Acme'): Promise<string> {
  return JSON.stringify(await done(expect, rest(h, who, subAccount), PL.NeedsAttentionList, {}, 'reading Needs attention')).toLowerCase();
}

export async function carrierCall(h: Harness, match: (c: { from: string; to: string; channel: string }) => boolean, what: string): Promise<{ id: string }> {
  return poll(async () => [...fake(h, 'voice').calls].reverse().find(match) ?? null, what);
}

export const CALL_TOOLS = ['conversations.list', 'conversations.messages.list'] as const;

export async function callOut(h: Harness, expect: Expect, input: In<typeof P.CallStart>, what: string, d: Driver = rest(h, 'Sam')): Promise<{ call: Call; carrierId: string | null }> {
  const mark = fake(h, 'voice').calls.length;
  const placed = await done(expect, d, P.CallStart, input, what);
  if (placed.status === 'blocked') return { call: placed, carrierId: null };
  const carried = await poll(async () => fake(h, 'voice').calls.slice(mark).find((c) => c.direction === 'outbound') ?? null, `${what}: the carrier's call`);
  return { call: placed, carrierId: carried.id };
}

export async function talk(h: Harness, expect: Expect, input: In<typeof P.CallStart>, seconds: number, what: string, d?: Driver): Promise<{ call: Call; carrierId: string }> {
  const { call, carrierId } = await callOut(h, expect, input, what, d);
  if (!carrierId) throw new Error(`${what}: the call was blocked: ${call.statusDetail ?? call.blockedReason ?? ''}`);
  await fake(h, 'voice').answer(carrierId);
  await fake(h, 'voice').talk(carrierId, seconds);
  await fake(h, 'voice').hangup(carrierId);
  return { call, carrierId };
}

export async function callIds(h: Harness, expect: Expect, contactId: string, who: string): Promise<Set<string>> {
  const ids = new Set<string>();
  const list = await done(expect, rest(h, who), V.ConversationList, { filter: { contactId } }, "listing the Contact's conversations");
  for (const conversation of list.conversations) {
    const page = await done(expect, rest(h, who), V.MessageList, { conversationId: conversation.id, limit: 200 }, 'reading the conversation');
    for (const m of page.messages) if (m.call) ids.add(m.call.callId);
  }
  return ids;
}

export async function ringIn(
  h: Harness,
  expect: Expect,
  contact: { id: string; phone: string | null },
  to = 'Acme main number',
  options: { spam?: boolean; channel?: 'call' | 'whatsapp'; toNumber?: string } = {},
  who = 'Sam',
): Promise<{ carrierId: string; callId: string }> {
  const before = await callIds(h, expect, contact.id, who);
  const number = options.toNumber ?? CAST[to]?.number;
  if (!number || !contact.phone) throw new Error(`no number to ring for ${to}`);
  const rung = await fake(h, 'voice').ring({ from: contact.phone, to: number, ...(options.spam ? { spam: true } : {}), ...(options.channel ? { channel: options.channel } : {}) });
  expect.ok(rung.status >= 200 && rung.status < 300, `the API took the inbound call (status ${rung.status})`);
  const entry = await callEntry(h, expect, contact.id, (m) => m.call !== null && m.call.direction === 'inbound' && !before.has(m.call.callId), 'the inbound call in the conversation', who);
  if (!entry.call) throw new Error('the call entry has no call');
  return { carrierId: rung.externalId, callId: entry.call.callId };
}

export async function withNumber<T>(h: Harness, expect: Expect, id: string, change: Omit<In<typeof P.NumberUpdate>, 'id'>, fn: (updated: Num) => Promise<T>): Promise<T> {
  const updated = await done(expect, rest(h, 'Acme Admin'), P.NumberUpdate, { id, ...change }, 'changing the number');
  try {
    return await fn(updated);
  } finally {
    const { rows } = await h.pools.migrator.query<{ id: string }>(
      `SELECT e.id FROM activity_log e JOIN activity_log_lines l ON l.account_id = e.account_id AND l.entry_id = e.id
       WHERE l.record_id = $1 AND e.action = 'phone-numbers.update' AND e.undo_of IS NULL ORDER BY e.at DESC, e.id DESC LIMIT 1`,
      [id],
    );
    const entryId = rows[0]?.id;
    if (entryId) await rest(h, 'Acme Admin').call('activity-log.undo', { entryId });
  }
}

export const UNDO = ['activity-log.undo'] as const;

export function rang(h: Harness, carrierId: string): string[] {
  return carried(h, carrierId)
    .legs.filter((leg) => leg.to.startsWith('user:'))
    .map((leg) => leg.to.slice('user:'.length));
}

export async function notes(h: Harness, expect: Expect, who: string, ids: readonly string[]): Promise<number> {
  const list = expect.done<{ notifications: { recordId: string | null; count: number }[] }>(await rest(h, who).call('notifications.list', {}), `reading ${who}'s Notifications`);
  return list.notifications.filter((n) => n.recordId !== null && ids.includes(n.recordId)).reduce((sum, n) => sum + n.count, 0);
}

export function carried(h: Harness, carrierId: string) {
  const found = fake(h, 'voice').calls.find((c) => c.id === carrierId);
  if (!found) throw new Error(`the fake carrier holds no call ${carrierId}`);
  return found;
}

export async function callEntry(
  h: Harness,
  expect: Expect,
  contactId: string,
  until: (m: Out<typeof V.MessageGet>) => boolean,
  what: string,
  who = 'Sam',
): Promise<Out<typeof V.MessageGet>> {
  return poll(async () => {
    const list = await done(expect, rest(h, who), V.ConversationList, { filter: { contactId } }, 'listing the Contact\'s conversations');
    for (const conversation of list.conversations) {
      const page = await done(expect, rest(h, who), V.MessageList, { conversationId: conversation.id, limit: 200 }, 'reading the conversation');
      const found = page.messages.find((m) => (m.kind === 'call' || m.kind === 'voicemail') && until(m));
      if (found) return found;
    }
    return null;
  }, what);
}

export function closedNow(): NonNullable<In<typeof P.NumberUpdate>['routing']>['hours'] {
  const hour = (new Date().getUTCHours() + 3) % 24;
  const pad = (n: number) => String(n).padStart(2, '0');
  const days = ['mon', 'tue', 'wed', 'thu', 'fri', 'sat', 'sun'] as const;
  return { timeZone: 'UTC', weekly: days.map((day) => ({ day, windows: [{ opens: `${pad(hour)}:00`, closes: `${pad(hour)}:30` }] })), exceptions: [] };
}

export async function logCount(h: Harness, id: string): Promise<number> {
  const { rows } = await h.pools.migrator.query<{ n: string }>('SELECT count(*) AS n FROM activity_log_lines WHERE record_id = $1', [id]);
  return Number(rows[0]?.n ?? 0);
}

export async function lastBy(h: Harness, action: string): Promise<{ kind: string; id: string } | null> {
  const { rows } = await h.pools.migrator.query<{ kind: string; id: string }>(
    'SELECT principal_kind AS kind, principal_id AS id FROM activity_log WHERE action = $1 ORDER BY at DESC, id DESC LIMIT 1',
    [action],
  );
  return rows[0] ?? null;
}

let spare = 0;

export function spareNumber(h: Harness, abilities: ('sms' | 'mms' | 'voice')[] = ['sms', 'mms', 'voice'], type: 'local' | 'toll-free' = 'local'): string {
  const n = type === 'toll-free' ? `+1833555${String(9000 + ++spare).slice(-4)}` : `+1202555${String(9000 + ++spare).slice(-4)}`;
  fake(h, 'carrier').offer([{ number: n, country: 'US', type, abilities }]);
  return n;
}

export async function bareNumber(h: Harness, expect: Expect, abilities: ('sms' | 'mms' | 'voice')[] = ['sms', 'mms', 'voice'], number?: string): Promise<Num> {
  await fund(h, expect);
  const n = number ?? spareNumber(h, abilities);
  return done(expect, rest(h, OWNER, 'Acme'), P.NumberBuy, { number: n, name: `Spare ${n}` }, `buying ${n}`);
}

export const NO_EMPTY_WALLET =
  "needs Acme's Wallet unable to cover a cost, and the harness cannot drain a funded Wallet; bind once the wallet list's contracts say how a step empties one";

const brands = new WeakMap<Harness, Map<string, string>>();

export async function brand(h: Harness, expect: Expect, subAccount: string, type: 'standard' | 'sole-proprietor', approved = false): Promise<Out<typeof P.BrandGet>> {
  const known = brands.get(h) ?? new Map<string, string>();
  brands.set(h, known);
  const d = rest(h, `${subAccount} Admin`, subAccount);
  let id = known.get(subAccount);
  if (!id) {
    await fund(h, expect);
    const made = await done(
      expect,
      d,
      P.BrandCreate,
      { type, legalName: `${subAccount} LLC`, ...(type === 'standard' ? { taxId: '12-3456789', entityType: 'llc' as const } : {}), address: ADDRESS, contact: { name: 'Pat', email: 'pat@example.com', phone: '+12025550161' } },
      `registering ${subAccount}'s brand`,
    );
    id = made.id;
    known.set(subAccount, id);
  }
  if (approved && (await done(expect, d, P.BrandGet, { id }, 'reading the brand')).status !== 'approved') {
    if (type === 'sole-proprietor') await done(expect, d, P.BrandUpdate, { id, code: fake(h, 'carrier').code('+12025550161') }, 'confirming the one-time code');
    await fake(h, 'carrier').decide('a2p-brand', 'approved', { subject: `${subAccount} LLC` });
  }
  return done(expect, d, P.BrandGet, { id }, 'reading the brand');
}

const campaigns = new WeakMap<Harness, Map<string, string>>();

export async function campaign(h: Harness, expect: Expect, subAccount = 'Acme'): Promise<Out<typeof P.CampaignGet>> {
  const known = campaigns.get(h) ?? new Map<string, string>();
  campaigns.set(h, known);
  const d = rest(h, `${subAccount} Admin`, subAccount);
  const id = known.get(subAccount);
  if (id) return done(expect, d, P.CampaignGet, { id }, 'reading the campaign');
  const b = await brand(h, expect, subAccount, 'standard', true);
  const made = await done(expect, d, P.CampaignCreate, { brandId: b.id, starter: 'appointment-reminders', privacyPolicyUrl: 'https://example.com/privacy', termsUrl: 'https://example.com/terms' }, `submitting ${subAccount}'s campaign`);
  if (made.status !== 'approved') await fake(h, 'carrier').decide('a2p-campaign', 'approved');
  known.set(subAccount, made.id);
  return done(expect, d, P.CampaignGet, { id: made.id }, 'reading the campaign');
}
