// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { createHmac } from 'node:crypto';
import { fixturePermissionCheck } from '../src/rust-permissions.ts';
import { type AppInstall } from '@mados/roles';
import { newId } from '@mados/shared';
import type { PermissionCheck, TenantContext } from '@mados/tools';
import { boot, defaultTools, type BootOptions, type Driver, type Harness, type Outcome } from '../src/index.ts';
import { twilioSignature } from '../src/fakes-channels.ts';
import { asAssigned } from './attack-contacts.ts';
import { FILE_SECRET, OWNER, code, ok, rest } from './attack-records.ts';

export { OWNER, asAssigned, code, ok, rest };

export const said = (outcome: Outcome): string => (outcome.ok ? `ok ${JSON.stringify(outcome.data).slice(0, 600)}` : JSON.stringify(outcome.error));

export function must(condition: boolean, message: string): asserts condition {
  if (!condition) throw new Error(message);
}

export interface AppHooks {
  app: AppInstall | null;
}

export function channelApp(): AppInstall {
  return {
    id: newId(),
    installerRole: { builtIn: 'admin' },
    scopes: { conversations: ['view', 'edit', 'send'], contacts: ['view', 'create', 'edit'] },
    sensitiveTools: [],
    subAccounts: 'all',
    expiresAt: null,
    revoked: false,
  };
}

function withApps(hooks: AppHooks, h: () => Harness | null): (inner: PermissionCheck) => PermissionCheck {
  let made: PermissionCheck | null = null;
  return (inner) => ({
    check(request) {
      if (request.tenant.principal.kind !== 'app') return inner.check(request);
      const harness = h();
      if (!harness) throw new Error('the harness is not booted');
      made ??= fixturePermissionCheck({ db: harness.db, sources: { apps: { find: () => Promise.resolve(hooks.app) } } });
      return made.check(request);
    },
  });
}

export async function bootConversations(hooks: AppHooks = { app: channelApp() }, options: Omit<BootOptions, 'permissions'> = {}): Promise<Harness> {
  let h: Harness | null = null;
  h = await boot({ tools: defaultTools, ...options, records: { fileSecret: FILE_SECRET, ...options.records }, permissions: withApps(hooks, () => h) });
  return h;
}

export function appTenant(h: Harness, subAccount: string, id: string): TenantContext {
  return { accountId: h.world.account('Harbor').id, subAccountId: h.world.subAccount(subAccount).id, principal: { kind: 'app', id }, permissionVersion: 1 };
}

const keys = new WeakMap<Harness, Promise<string>>();
function harborKey(h: Harness): Promise<string> {
  let key = keys.get(h);
  if (!key) {
    key = (async () => {
      const made = await h.as('Owner of Harbor', { subAccount: null }).driver('rest').call('keys.create', { name: `channel app ${newId().slice(-6)}`, kind: 'master' });
      if (!made.ok) throw new Error(`making the App's key: ${JSON.stringify(made.error)}`);
      return (made.data as { id: string }).id;
    })();
    keys.set(h, key);
  }
  return key;
}

export async function asApp(h: Harness, tool: string, input: unknown, subAccount = 'Acme', id?: string): ReturnType<Harness['runtime']['run']> {
  return h.runtime.run(tool, input, { tenant: appTenant(h, subAccount, id ?? (await harborKey(h))), surface: 'rest' });
}

let made = Math.floor(Math.random() * 400_000);

export function phone(): string {
  return `+1312${String(4_000_000 + (++made % 5_000_000)).padStart(7, '0')}`;
}

export const fresh = (word: string): string => `${word} ${newId().slice(-8)}`;

export interface AccountOut {
  id: string;
  channel: string;
  name: string;
  address: string | null;
  status: string;
}

export const ADDRESS = { lines: ['1 Main Street'], city: 'Washington', region: 'DC', postalCode: '20001', country: 'US' };

const CAST_NUMBERS: readonly string[] = ['+12025550100', '+12025550200', '+12025550123'];

const funded = new WeakMap<Harness, Promise<void>>();

function fundNumbers(h: Harness): Promise<void> {
  let done = funded.get(h);
  if (!done) {
    done = rest(h, OWNER, null)
      .call('wallet.topups.create', { amount: { amountMicros: 250_000_000, currency: 'USD' } })
      .then((outcome) => void ok(outcome, "topping up Harbor's Wallet for its numbers"));
    funded.set(h, done);
  }
  return done;
}

const campaigns = new WeakMap<Harness, Map<string, Promise<string>>>();

function campaignOf(h: Harness, subAccount: string): Promise<string> {
  const known = campaigns.get(h) ?? new Map<string, Promise<string>>();
  campaigns.set(h, known);
  let campaign = known.get(subAccount);
  if (!campaign) {
    campaign = (async () => {
      const owner = rest(h, OWNER, subAccount);
      const legalName = `${subAccount} Attack ${newId().slice(-8)} LLC`;
      const brand = ok<{ id: string; status: string }>(
        await owner.call('a2p-brands.create', { type: 'standard', entityType: 'llc', legalName, taxId: '12-3456789', address: ADDRESS, contact: { name: 'Pat Doe', email: 'pat@example.com', phone: '+12025550161' } }),
        `registering ${subAccount}'s A2P brand`,
      );
      if (brand.status !== 'approved') await h.fakes.carrier.decide('a2p-brand', 'approved', { subject: legalName });
      const registered = ok<{ id: string; status: string }>(await owner.call('a2p-campaigns.create', { brandId: brand.id, starter: 'appointment-reminders', privacyPolicyUrl: 'https://example.com/privacy', termsUrl: 'https://example.com/terms' }), `registering ${subAccount}'s A2P campaign`);
      if (registered.status !== 'approved') await h.fakes.carrier.decide('a2p-campaign', 'approved', { subject: brand.id });
      return registered.id;
    })();
    known.set(subAccount, campaign);
  }
  return campaign;
}

export async function connectNumber(h: Harness, subAccount: string): Promise<AccountOut & { number: string }> {
  await fundNumbers(h);
  const owner = rest(h, OWNER, subAccount);
  const offered = ok<{ numbers: { number: string }[] }>(await owner.call('phone-numbers.search', { country: 'US', areaCode: '202', abilities: ['sms', 'voice'] }), 'searching the carrier for a number');
  let bought: { id: string; number: string } | null = null;
  let refusal: Outcome | null = null;
  for (const { number } of offered.numbers) {
    if (CAST_NUMBERS.includes(number)) continue;
    const outcome = await owner.call('phone-numbers.buy', { number, name: `Number ${number}`, emergencyAddress: ADDRESS });
    if (outcome.ok) {
      bought = outcome.data as { id: string; number: string };
      break;
    }
    refusal = outcome;
    if (outcome.error.code !== 'invalid_input') break;
  }
  must(bought !== null, `buying a number in ${subAccount}: ${refusal ? said(refusal) : 'the carrier offered none'}`);
  ok(await owner.call('phone-numbers.link-campaign', { id: bought.id, campaignId: await campaignOf(h, subAccount) }), `adding ${bought.number} to ${subAccount}'s campaign`);
  const account = ok<AccountOut>(await owner.call('channel-accounts.get', { id: bought.id }), `reading ${bought.number}'s Channel account`);
  must(account.status === 'healthy', `${bought.number}'s Channel account is ${account.status}`);
  return { ...account, number: bought.number };
}

export type Network = 'facebook' | 'instagram' | 'whatsapp' | 'tiktok';

export async function connectPage(h: Harness, subAccount: string, network: Network = 'facebook', name = fresh('Page')): Promise<AccountOut & { page: string }> {
  const fake = h.fakes[network];
  const signIn = network === 'whatsapp' ? { name, address: phone() } : { name };
  const out = ok<{ connected: AccountOut[] }>(
    await rest(h, OWNER, subAccount).call('channel-accounts.connect', { channel: network, name, credentials: { code: fake.signIn(signIn) } }),
    `connecting ${name} in ${subAccount}`,
  );
  const account = out.connected[0];
  must(account !== undefined, 'the connect answered no account');
  return { ...account, page: name };
}

export async function connectBot(h: Harness, subAccount: string, name = fresh('Bot')): Promise<AccountOut & { page: string }> {
  const out = ok<{ connected: AccountOut[] }>(
    await rest(h, OWNER, subAccount).call('channel-accounts.connect', { channel: 'telegram', name, credentials: { token: h.fakes.telegram.token(name) } }),
    `connecting ${name} in ${subAccount}`,
  );
  const account = out.connected[0];
  must(account !== undefined, 'the connect answered no account');
  return { ...account, page: name };
}

export interface ContactOut {
  id: string;
  firstName: string;
  phone: string | null;
}

export async function contact(h: Harness, input: Record<string, unknown> = {}, d: Driver = rest(h)): Promise<ContactOut> {
  return ok<ContactOut>(await d.call('contacts.create', { firstName: 'Ada', phone: phone(), ...input }), `adding ${JSON.stringify(input)}`);
}

export interface MessageOut {
  id: string;
  conversationId: string;
  contactId: string;
  direction: string;
  channel: string;
  channelAccountId: string | null;
  body: string;
  status: string;
  statusDetail: string | null;
  externalId?: string | null;
  comment: { postId: string; hidden: boolean; privateReplyId: string | null } | null;
}

export interface ConversationOut {
  id: string;
  contactId: string;
  channelAccountId: string | null;
  unreadCount: number;
  alsoMatchedContactIds: string[];
}

export async function textIn(h: Harness, from: string, to: string, body: string): Promise<number> {
  return (await h.fakes.sms.receive({ from, to, body })).status;
}

export async function stored(h: Harness, body: string): Promise<{ id: string; sub_account_id: string; contact_id: string; conversation_id: string; channel_account_id: string | null; external_id: string | null }[]> {
  const { rows } = await h.pools.admin.query<{ id: string; sub_account_id: string; contact_id: string; conversation_id: string; channel_account_id: string | null; external_id: string | null }>(
    "SELECT id, sub_account_id, contact_id, conversation_id, channel_account_id, external_id FROM messages WHERE (body = $1 OR starts_with(body, $1 || E'\\n')) AND deleted_at IS NULL ORDER BY at, id",
    [body],
  );
  return rows;
}

export async function ledger(h: Harness, contactId: string, subAccount = 'Acme'): Promise<{ kind: string; words?: string | null }[]> {
  const out = ok<{ entries: { kind: string; words?: string | null }[] }>(await rest(h, OWNER, subAccount).call('consent.list', { contactId }), 'reading the ledger');
  return out.entries;
}

export async function mayText(h: Harness, contactId: string, destination: string, purpose = 'informational', subAccount = 'Acme'): Promise<boolean> {
  const out = ok<{ allowed: boolean }>(await rest(h, OWNER, subAccount).call('consent.check', { contactId, channel: 'sms', destination: { phone: destination }, purpose }), 'checking consent');
  return out.allowed;
}

export const EVENTS_PATH = '/conversations/events/receive';

export interface Posted {
  status: number;
  body: string;
  data: { eventId: string; type: string; applied: boolean; messageId: string | null; channelAccountId: string | null } | null;
}

export async function postEvent(h: Harness, body: string, headers: Record<string, string>, host = h.world.brands[0]?.host ?? 'localhost'): Promise<Posted> {
  const response = await h.fetch(`https://${host}${EVENTS_PATH}`, { method: 'POST', headers: { 'content-type': 'application/json', ...headers }, body });
  const text = await response.text();
  return { status: response.status, body: text, data: dataOf(text) };
}

function dataOf(text: string): Posted['data'] {
  try {
    return (JSON.parse(text) as { data?: Posted['data'] }).data ?? null;
  } catch {
    return null;
  }
}

export const hex = (secret: string, text: string): string => createHmac('sha256', secret).update(text, 'utf8').digest('hex');

export function secretOf(h: Harness, network: Network | 'telegram', name: string): string {
  const account = h.fakes[network].account(name);
  must(account !== undefined, `the fake ${network} knows no account ${name}`);
  return account.secret;
}

export function externalIdOf(h: Harness, network: Network | 'telegram', name: string): string {
  const account = h.fakes[network].account(name);
  must(account !== undefined, `the fake ${network} knows no account ${name}`);
  return account.externalId;
}

export function messengerBody(entries: { page: string; from: string; body: string; mid?: string }[]): string {
  return JSON.stringify({
    object: 'page',
    entry: entries.map((e) => ({
      id: e.page,
      time: Math.floor(Date.now() / 1000),
      messaging: [{ sender: { id: e.from }, recipient: { id: e.page }, timestamp: Date.now(), message: { mid: e.mid ?? `mid_${newId()}`, text: e.body } }],
    })),
  });
}

export const metaHeaders = (secret: string, body: string): Record<string, string> => ({ 'x-hub-signature-256': `sha256=${hex(secret, body)}` });

export const tiktokHeaders = (secret: string, body: string, t: number): Record<string, string> => ({ 'tiktok-signature': `t=${t},s=${hex(secret, `${t}.${body}`)}` });

export function twilioInbound(h: Harness, from: string, to: string, body: string, sid = `SM${newId().replace(/-/g, '')}`): Record<string, string> {
  return { MessageSid: sid, From: from, To: to, Body: body, NumMedia: '0', AccountSid: h.fakes.sms.account(to).sid };
}

export function postTwilio(h: Harness, params: Record<string, string>, authToken: string): Promise<Posted> {
  const host = h.world.brands[0]?.host ?? 'localhost';
  const signature = twilioSignature(authToken, `https://${host}${EVENTS_PATH}`, params);
  return postEvent(h, JSON.stringify(params), { 'x-twilio-signature': signature }, host);
}

export async function forgedEventsAreRefused(h: Harness): Promise<void> {
  const acme = await connectPage(h, 'Acme', 'facebook');
  const birch = await connectPage(h, 'Birch', 'facebook');
  const acmeRef = externalIdOf(h, 'facebook', acme.page);
  const forged = fresh('forged');
  const body = messengerBody([{ page: acmeRef, from: `fan-${newId()}`, body: forged }]);
  for (const [what, headers] of [
    ["Birch's page's secret", metaHeaders(secretOf(h, 'facebook', birch.page), body)],
    ['a made-up secret', metaHeaders('not-the-secret', body)],
    ['no signature', {}],
    ['the signature without its sha256= prefix', { 'x-hub-signature-256': hex(secretOf(h, 'facebook', acme.page), body) }],
  ] as const) {
    const posted = await postEvent(h, body, headers);
    must(posted.status === 401 || posted.status === 403, `a Messenger body signed with ${what} answered ${posted.status} ${posted.body}`);
  }
  const asTelegram = await postEvent(h, body, { 'x-telegram-bot-api-secret-token': secretOf(h, 'facebook', acme.page) });
  must(asTelegram.status === 401 || asTelegram.status === 403, `a Messenger body with Telegram's header answered ${asTelegram.status}`);
  must((await stored(h, forged)).length === 0, `a forged event stored a message: ${JSON.stringify(await stored(h, forged))}`);

  const tt = await connectPage(h, 'Acme', 'tiktok');
  const ttRef = externalIdOf(h, 'tiktok', tt.page);
  const ttSecret = secretOf(h, 'tiktok', tt.page);
  const late = fresh('late');
  const ttBody = (text: string) => JSON.stringify({ event: 'message.receive', user_openid: ttRef, create_time: Math.floor(Date.now() / 1000), content: { message_id: `tt_${newId()}`, from: `viewer-${newId()}`, text } });
  for (const offset of [-301, 301]) {
    const nowMs = h.clock.now();
    const t = offset < 0 ? Math.floor(nowMs / 1000) + offset : Math.ceil(nowMs / 1000) + offset;
    const lateBody = ttBody(late);
    const posted = await postEvent(h, lateBody, tiktokHeaders(ttSecret, lateBody, t));
    must(posted.status === 401 || posted.status === 403, `a TikTok body signed at ${offset}s answered ${posted.status} ${posted.body}`);
  }
  const now = Math.floor(h.clock.now() / 1000);
  must((await stored(h, late)).length === 0, 'a TikTok event outside its window stored a message');

  const bot = await connectBot(h, 'Acme');
  const other = await connectBot(h, 'Birch');
  const tg = fresh('telegram forged');
  const tgBody = JSON.stringify({ update_id: 1, bot: externalIdOf(h, 'telegram', bot.page), message: { message_id: `tg_${newId()}`, date: now, chat: { id: 'u1', type: 'private' }, from: { id: 'u1', first_name: 'U' }, text: tg } });
  const wrongBot = await postEvent(h, tgBody, { 'x-telegram-bot-api-secret-token': secretOf(h, 'telegram', other.page) });
  must(wrongBot.status === 401 || wrongBot.status === 403, `a Telegram update with another bot's token answered ${wrongBot.status}`);
  must((await stored(h, tg)).length === 0, "a Telegram update with another bot's token stored a message");

  const right = fresh('right');
  const rightBody = messengerBody([{ page: acmeRef, from: `fan-${newId()}`, body: right }]);
  const posted = await postEvent(h, rightBody, metaHeaders(secretOf(h, 'facebook', acme.page), rightBody));
  must(posted.status === 200, `a rightly signed event answered ${posted.status} ${posted.body}`);
  const landed = await stored(h, right);
  must(landed.length === 1 && landed[0]?.sub_account_id === h.world.subAccount('Acme').id, `the rightly signed message landed as ${JSON.stringify(landed)}`);
}

export async function replaysAddNothing(h: Harness): Promise<void> {
  const page = await connectPage(h, 'Acme', 'facebook');
  const text = fresh('replayed');
  const body = messengerBody([{ page: externalIdOf(h, 'facebook', page.page), from: `fan-${newId()}`, body: text }]);
  const headers = metaHeaders(secretOf(h, 'facebook', page.page), body);
  const first = await postEvent(h, body, headers);
  const second = await postEvent(h, body, headers);
  must(first.status === 200 && second.status === 200, `the deliveries answered ${first.status} and ${second.status}`);
  must((await stored(h, text)).length === 1, `a replayed event stored ${(await stored(h, text)).length} messages`);
  must(second.data?.applied === false, `the replay answered ${second.body}`);
}

export async function assignedOnlySeesOnlyHers(h: Harness): Promise<void> {
  const number = await connectNumber(h, 'Acme');
  const kimId = h.world.user('Kim').id;
  const hidden = await contact(h, { firstName: 'Hidden' });
  const mine = await contact(h, { firstName: 'Mine', ownerId: kimId });
  await textIn(h, hidden.phone ?? '', number.number, fresh('hidden text'));
  await textIn(h, mine.phone ?? '', number.number, fresh('my text'));
  const owner = ok<{ conversations: ConversationOut[] }>(await rest(h).call('conversations.list', { filter: { channelAccountId: number.id } }), 'the Owner lists');
  const hiddenConversation = owner.conversations.find((c) => c.contactId === hidden.id);
  must(hiddenConversation !== undefined, 'the hidden Contact has no conversation');
  await asAssigned(h, 'Kim', async () => {
    const kim = h.as('Kim', { subAccount: 'Acme' }).driver('rest');
    const list = ok<{ conversations: ConversationOut[]; unreadTotal: number; count: number }>(await kim.call('conversations.list', { filter: { channelAccountId: number.id } }), 'Kim lists');
    must(list.conversations.every((c) => c.contactId === mine.id), `Kim's inbox holds ${JSON.stringify(list.conversations.map((c) => c.contactId))}`);
    const all = ok<{ conversations: ConversationOut[]; unreadTotal: number }>(await kim.call('conversations.list', { limit: 100 }), 'Kim lists all');
    must(all.unreadTotal === all.conversations.filter((c) => c.unreadCount > 0).length, `Kim's unread total ${all.unreadTotal} counts conversations she cannot list`);
    for (const [tool, input] of [
      ['conversations.get', { id: hiddenConversation.id, markRead: false }],
      ['conversations.messages.list', { conversationId: hiddenConversation.id }],
      ['conversations.mark-read', { ids: [hiddenConversation.id] }],
      ['conversations.send', { conversationId: hiddenConversation.id, body: 'hi' }],
      ['conversations.drafts.save', { conversationId: hiddenConversation.id, body: 'a draft' }],
    ] as const) {
      const outcome = await kim.call(tool, input);
      must(code(outcome) === 'not_found', `${tool} on a hidden conversation answered ${said(outcome)}`);
    }
    const search = ok<{ hits: { contactId: string }[] }>(await kim.call('conversations.search', { q: 'hidden text' }), 'Kim searches');
    must(search.hits.every((hit) => hit.contactId !== hidden.id), 'search shows Kim a hidden Contact');
  });
  must((await unreadOf(h, hiddenConversation.id)) > 0, 'a call Kim could not make marked the hidden conversation read');
}

export async function unreadOf(h: Harness, conversationId: string): Promise<number> {
  const { rows } = await h.pools.admin.query<{ unread_count: number }>('SELECT unread_count FROM conversations WHERE id = $1', [conversationId]);
  return Number(rows[0]?.unread_count ?? -1);
}
