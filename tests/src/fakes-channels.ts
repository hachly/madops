// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { createHmac, randomBytes } from 'node:crypto';
import type { SendProvider } from '@mados/engine';
import { newId } from '@mados/shared';
import { createSendContract, type SendBehaviour } from './fakes-send.ts';

export interface WebhookRequest {
  body: string;
  headers: Record<string, string>;
}

export type WebhookSender = (provider: string, build: (url: string) => WebhookRequest) => Promise<{ status: number; body?: string; answeredAt?: number }>;

export interface WebhookOptions {
  signedBy?: string;
  signature?: 'valid' | 'wrong' | 'stale';
  times?: number;
}

export const STALE_SECONDS = 600;

export interface WebhookResult {
  status: number;
  externalId: string;
}

export interface FakeMedia {
  fileName: string;
  contentType: string;
  contentBase64: string;
  infected?: boolean;
}

export interface FakeSignIn {
  name: string;
  address?: string;
  kind?: 'business' | 'professional' | 'personal';
  country?: string;
  linked?: FakeSignIn[];
  businessApp?: boolean;
  newSecret?: boolean;
}

export interface FakeProviderAccount {
  channel: string;
  name: string;
  address: string | null;
  externalId: string;
  kind: 'business' | 'professional' | 'personal';
  country: string;
  secret: string;
  linked: FakeProviderAccount[];
  revoked: string | null;
  businessApp: boolean;
}

export interface FakeConnectedAccount {
  channel: string;
  name: string;
  address: string | null;
  externalId: string;
  displayName: string | null;
  abilities: string[];
  webhookSecret: string;
  businessApp?: boolean;
}

export type FakeConnectResult =
  | { ok: true; accounts: FakeConnectedAccount[]; offered: { channel: string; name: string; externalId: string }[] }
  | { ok: false; reason: string };

export interface FakeReaction {
  account: string;
  person: string;
  messageId: string;
  emoji: string | null;
  reference: string;
  key?: string;
}

export interface FakeConnector {
  connect(credentials: Readonly<Record<string, string>>, options: { name: string | null; includeLinked: boolean }): Promise<FakeConnectResult>;
  hideComment?(request: { account: string; commentId: string; hidden: boolean }): Promise<{ success: true }>;
  react?(request: FakeReaction): Promise<{ ok: true } | { ok: false; reason: string }>;
  profile?(request: { account: string; person: string; key?: string }): Promise<FakeProfile | null>;
  media?(request: { account: string; source: { id?: string; url?: string; fileName?: string; contentType?: string }; key?: string; maxBytes?: number }): Promise<{ fileName: string; contentType: string; contentBase64: string } | null>;
  post?(request: { account: string; postId: string; key?: string; commentId?: string }): Promise<FakePost | null>;
  signIn?: { authorize(place: { subAccountId: string }, origin: string | null): string | null; checkState(state: string, place: { subAccountId: string }): boolean; required: boolean };
}

export interface FakeChannelInbound extends WebhookOptions {
  account: string;
  from: string;
  name?: string;
  picture?: { contentType: string; contentBase64: string };
  body: string;
  media?: FakeMedia[];
  at?: string;
  kind?: 'message' | 'story-reply' | 'comment';
  postId?: string;
}

export interface FakeChannelSend {
  id: string;
  at: string;
  account: string;
  to: string;
  body: string;
  media?: FakeMedia[];
  template?: { name: string; variables: Record<string, string> };
  tag?: string;
  reply?: 'public' | 'private';
}

export interface FakeChannel {
  readonly sent: FakeChannelSend[];
  readonly refused: { to: string; at: string; reason: string }[];
  readonly reactions: FakeReaction[];
  reactWith(react: FakeConnector['react'] | null): void;
  failNext(failure: { code: string; message: string }): void;
  connectThrough(connect: FakeConnector['connect'] | null): void;
  raw(account: string, body: unknown): Promise<number>;
  signIn(account: FakeSignIn): string;
  receive(message: FakeChannelInbound): Promise<WebhookResult>;
  report(providerId: string, status: 'sent' | 'delivered' | 'read' | 'failed', options?: WebhookOptions & { reason?: string }): Promise<WebhookResult>;
  revoke(account: string, reason: string): Promise<WebhookResult>;
  readonly connector: FakeConnector;
  account(name: string): FakeProviderAccount | undefined;
  adopt(account: FakeProviderAccount): void;
  behaveNext: (behaviour: SendBehaviour) => void;
  lookup: (ref: string) => Promise<boolean | null>;
  readonly provider: SendProvider;
  throttle(account: string, sends?: number): void;
  replay(externalId: string): Promise<WebhookResult>;
}

export interface FakeProfile {
  firstName: string | null;
  lastName: string | null;
  pictureUrl: string | null;
  username?: string;
  followerCount?: number;
  verified?: boolean;
  followsBusiness?: boolean;
  businessFollows?: boolean;
}

export interface FakePost {
  text: string | null;
  imageUrl: string | null;
  video: boolean;
  url: string | null;
  commentUrl?: string | null;
}

export interface FakePostShown {
  text?: string | null;
  picture?: { contentType: string; contentBase64: string } | null;
  video?: boolean;
  url?: string | null;
}

export interface FakeCommentNetwork extends FakeChannel {
  showPost(postId: string, shown: FakePostShown | 'gone' | 'unreachable'): void;
  readonly postsRead: readonly { account: string; postId: string }[];
  showProfile(account: string, person: string, shown: Omit<FakeProfile, 'firstName' | 'lastName' | 'pictureUrl'> & { name?: string } | 'refused'): void;
  readonly profilesRead: readonly { account: string; person: string }[];
  directId(commenter: string): string;
  hidden(commentId: string): boolean;
  remove(commentId: string): Promise<WebhookResult | null>;
  picturesAt(address: string): void;
  picture(id: string): { contentType: string; bytes: Buffer } | undefined;
  file(bytes: Buffer, contentType: string): string;
  readThrough(reader: Pick<FakeConnector, 'media' | 'profile'> | null): void;
}

export interface FakeWhatsApp extends FakeChannel {
  noAccount(phone: string): void;
  echo(message: { account: string; to: string; body: string; at?: string } & WebhookOptions): Promise<WebhookResult>;
  quality(account: string, rating: 'high' | 'medium' | 'low', limit: number): Promise<WebhookResult>;
  review(template: string, outcome: { approve: true } | { reject: string } | { category: 'utility' | 'marketing' | 'authentication' }): Promise<WebhookResult>;
  change(account: string, field: string, value: Record<string, unknown>): Promise<WebhookResult>;
  file(bytes: Buffer, contentType: string): string;
  readThrough(reader: Pick<FakeConnector, 'media'> | null): void;
}

export interface FakeTelegram extends FakeChannel {
  token(bot: string, valid?: boolean): string;
  block(handle: string, bot?: string): void;
}

export interface FakeVisitor {
  id: string;
  device: string;
}

export interface FakeChat {
  open(widget: string, device?: string): Promise<FakeVisitor>;
}

export interface FakeChannels {
  whatsapp: FakeWhatsApp;
  facebook: FakeCommentNetwork;
  instagram: FakeCommentNetwork;
  telegram: FakeTelegram;
  tiktok: FakeChannel;
  chat: FakeChat;
  connectors(): Record<string, FakeConnector>;
}

const hmac = (algorithm: 'sha1' | 'sha256', secret: string, text: string, encoding: 'hex' | 'base64') =>
  createHmac(algorithm, secret).update(text, 'utf8').digest(encoding);

export function twilioSignature(authToken: string, url: string, params: Readonly<Record<string, string>>): string {
  return hmac('sha1', authToken, url + Object.keys(params).sort().map((key) => `${key}${params[key] ?? ''}`).join(''), 'base64');
}

const secret = () => randomBytes(24).toString('hex');

async function deliver(send: WebhookSender | null, provider: string, build: (url: string) => WebhookRequest, times = 1): Promise<number> {
  if (!send) throw new Error(`the harness delivers no ${provider} webhooks: boot binds the fakes to the API`);
  let status = 0;
  for (let i = 0; i < Math.max(times, 1); i++) status = (await send(provider, build)).status;
  return status;
}

interface NetworkSpec {
  channel: string;
  provider: string;
  prefix: string;
  abilities: string[];
  refuse?(account: FakeProviderAccount): string | null;
  inbound(account: FakeProviderAccount, message: FakeChannelInbound, externalId: string): unknown;
  status(account: FakeProviderAccount, providerId: string, status: string, reason: string | undefined): unknown;
  revoked(account: FakeProviderAccount, reason: string): unknown;
  sign(secret: string, body: string, ageSeconds: number): Record<string, string>;
  directId?(commenter: string): string;
}

export const directIdOf = (channel: 'facebook' | 'instagram', commenter: string): string => `${commenter}-${channel === 'facebook' ? 'messenger' : 'direct'}`;

const metaSign = (key: string, body: string) => ({ 'x-hub-signature-256': `sha256=${hmac('sha256', key, body, 'hex')}` });
type Seconds = (at?: string) => number;
const secondsBy = (now: () => number): Seconds => (at) => Math.floor((at ? new Date(at).getTime() : now()) / 1000);

function metaSpec(channel: 'whatsapp' | 'facebook' | 'instagram', seconds: Seconds): NetworkSpec {
  const object = channel === 'whatsapp' ? 'whatsapp_business_account' : channel === 'facebook' ? 'page' : 'instagram';
  return {
    ...(channel === 'whatsapp' ? {} : { directId: (commenter: string) => directIdOf(channel, commenter) }),
    channel,
    provider: 'meta',
    prefix: channel === 'whatsapp' ? 'wamid' : 'mid',
    abilities: channel === 'whatsapp' ? ['messages', 'templates', 'calls'] : ['messages', 'comments'],
    refuse: (account) => (channel === 'instagram' && account.kind === 'personal' ? 'A personal Instagram account cannot connect: switch it to a professional account first.' : null),
    inbound: (account, message, externalId) =>
      channel === 'whatsapp'
        ? {
            object,
            entry: [
              {
                id: account.externalId,
                changes: [
                  {
                    field: 'messages',
                    value: {
                      metadata: { display_phone_number: account.address, phone_number_id: account.externalId },
                      contacts: [{ wa_id: message.from, profile: { name: message.name ?? message.from } }],
                      messages: [{ id: externalId, from: message.from, timestamp: String(seconds(message.at)), type: 'text', text: { body: message.body } }],
                    },
                  },
                ],
              },
            ],
          }
        : message.kind === 'comment'
          ? { object, entry: [{ id: account.externalId, time: seconds(message.at), changes: [{ field: 'feed', value: { item: 'comment', comment_id: externalId, post_id: message.postId ?? null, from: { id: message.from, name: message.name ?? message.from }, message: message.body } }] }] }
          : {
              object,
              entry: [
                {
                  id: account.externalId,
                  time: seconds(message.at),
                  messaging: [
                    {
                      sender: { id: message.from },
                      recipient: { id: account.externalId },
                      timestamp: seconds(message.at) * 1000,
                      message: { mid: externalId, text: message.body, ...(message.kind === 'story-reply' ? { reply_to: { story: { id: message.postId ?? null } } } : {}) },
                    },
                  ],
                },
              ],
            },
    status: (account, providerId, status, reason) =>
      channel === 'whatsapp'
        ? { object, entry: [{ id: account.externalId, changes: [{ field: 'messages', value: { statuses: [{ id: providerId, status, timestamp: String(seconds()), ...(reason ? { errors: [{ title: reason }] } : {}) }] } }] }] }
        : { object, entry: [{ id: account.externalId, messaging: [{ recipient: { id: account.externalId }, [status === 'read' ? 'read' : 'delivery']: { mids: [providerId] }, status, ...(reason ? { reason } : {}) }] }] },
    revoked: (account, reason) => ({ object, entry: [{ id: account.externalId, changes: [{ field: 'deauthorize', value: { reason } }] }] }),
    sign: metaSign,
  };
}

const telegramSpec = (seconds: Seconds): NetworkSpec => ({
  channel: 'telegram',
  provider: 'telegram',
  prefix: 'tg',
  abilities: ['messages'],
  inbound: (account, message, externalId) => ({
    update_id: Number.parseInt(externalId.replace(/\D/g, '').slice(0, 9) || '1', 10),
    bot: account.externalId,
    message: { message_id: externalId, date: seconds(message.at), chat: { id: message.from, type: 'private' }, from: { id: message.from, username: message.from, first_name: message.name ?? message.from }, text: message.body },
  }),
  status: (account, providerId, status, reason) => ({ bot: account.externalId, message_id: providerId, status, ...(reason ? { reason } : {}) }),
  revoked: (account, reason) => ({ bot: account.externalId, my_chat_member: { new_chat_member: { status: 'kicked' } }, reason }),
  sign: (key) => ({ 'x-telegram-bot-api-secret-token': key }),
});

const tiktokSpec = (seconds: Seconds): NetworkSpec => ({
  channel: 'tiktok',
  provider: 'tiktok',
  prefix: 'tt',
  abilities: ['messages', 'comments'],
  refuse: (account) =>
    account.kind === 'personal'
      ? 'Only a TikTok business account can connect.'
      : ['GB', 'EU', 'CH'].includes(account.country) || account.country.length !== 2
        ? `TikTok's messaging API is not open to accounts registered in ${account.country}.`
        : null,
  inbound: (account, message, externalId) => ({
    event: message.kind === 'comment' ? 'comment.create' : 'message.receive',
    user_openid: account.externalId,
    create_time: seconds(message.at),
    content: { message_id: externalId, from: message.from, text: message.body, ...(message.postId ? { video_id: message.postId } : {}) },
  }),
  status: (account, providerId, status, reason) => ({ event: 'message.status', user_openid: account.externalId, content: { message_id: providerId, status, ...(reason ? { reason } : {}) } }),
  revoked: (account, reason) => ({ event: 'authorization.removed', user_openid: account.externalId, content: { reason } }),
  sign: (key, body, ageSeconds) => {
    const t = seconds() - ageSeconds;
    return { 'tiktok-signature': `t=${t},s=${hmac('sha256', key, `${t}.${body}`, 'hex')}` };
  },
});

interface Network extends FakeChannel {
  all(): FakeProviderAccount[];
  codes: Map<string, FakeProviderAccount>;
  tokens: Map<string, FakeProviderAccount | null>;
  unreachable: Map<string, { code: string; message: string }>;
  post(owner: FakeProviderAccount, body: unknown, options: WebhookOptions, externalId?: string): Promise<number>;
  find(name: string): FakeProviderAccount;
}

function network(spec: NetworkSpec, sender: () => WebhookSender | null, others: () => FakeProviderAccount[]): Network {
  const accounts = new Map<string, FakeProviderAccount>();
  const codes = new Map<string, FakeProviderAccount>();
  const tokens = new Map<string, FakeProviderAccount | null>();
  const sent: FakeChannelSend[] = [];
  const refused: { to: string; at: string; reason: string }[] = [];
  const reactions: FakeReaction[] = [];
  let reactThrough: FakeConnector['react'] | null = null;
  let failure: { code: string; message: string } | null = null;
  let through: FakeConnector['connect'] | null = null;

  const make = (input: FakeSignIn, channel = spec.channel): FakeProviderAccount => {
    const known = accounts.get(input.name);
    if (known) {
      known.revoked = null;
      if (input.businessApp !== undefined) known.businessApp = input.businessApp;
      if (input.newSecret === true) known.secret = secret();
      return known;
    }
    const kind = input.kind ?? (channel === 'instagram' ? 'professional' : 'business');
    const account: FakeProviderAccount = {
      channel,
      name: input.name,
      address: input.address ?? (channel === 'whatsapp' ? null : `@${input.name.toLowerCase().replace(/[^a-z0-9]+/g, '_')}`),
      externalId: `${spec.prefix}_acct_${newId()}`,
      kind,
      country: input.country ?? 'US',
      secret: secret(),
      linked: [],
      revoked: null,
      businessApp: input.businessApp === true,
    };
    accounts.set(account.name, account);
    account.linked = (input.linked ?? []).map((linked) => make(linked, linked.kind === 'professional' || channel === 'facebook' ? 'instagram' : channel));
    return account;
  };

  const find = (name: string): FakeProviderAccount => {
    const account = accounts.get(name) ?? others().find((a) => a.name === name);
    if (!account) throw new Error(`the fake ${spec.channel} provider knows no account "${name}": sign it in first`);
    return account;
  };

  const signingKey = (owner: FakeProviderAccount, options: WebhookOptions): string => {
    if (options.signature === 'wrong') return secret();
    if (options.signedBy === undefined) return owner.secret;
    const all = [...accounts.values(), ...others()];
    const other = all.find((a) => a.name === options.signedBy) ?? all.find((a) => a.name.startsWith(`${options.signedBy} `) && a !== owner);
    return other?.secret ?? secret();
  };

  const delivered = new Map<string, WebhookRequest>();
  const post = async (owner: FakeProviderAccount, body: unknown, options: WebhookOptions, externalId?: string): Promise<number> => {
    const text = JSON.stringify(body);
    const key = signingKey(owner, options);
    const request: WebhookRequest = { body: text, headers: { 'content-type': 'application/json', ...spec.sign(key, text, options.signature === 'stale' ? STALE_SECONDS : 0) } };
    if (externalId !== undefined) delivered.set(externalId, request);
    return deliver(sender(), spec.provider, () => request, options.times);
  };
  const throttled = new Map<string, number>();
  const unreachable = new Map<string, { code: string; message: string }>();
  const barred = (from: FakeProviderAccount, to: string) => unreachable.get(`${from.name}\u0000${to}`) ?? unreachable.get(`*\u0000${to}`);

  const contract = createSendContract();
  const fake = {
    sent,
    refused,
    behaveNext: contract.behaveNext,
    lookup: contract.lookup,
    provider: contract.provider((request) => {
      const all = [...accounts.values(), ...others()];
      const from = all.find((a) => a.externalId === request.account) ?? all.find((a) => a.address !== null && a.address === request.from);
      const limited = from ? (throttled.get(from.name) ?? 0) : 0;
      if (from && limited > 0) {
        throttled.set(from.name, limited - 1);
        return Promise.reject(Object.assign(new Error(`The ${spec.channel} provider's rate limit for ${from.name} was hit.`), { code: 'rate_limited', retryAfterSeconds: 60 }));
      }
      const bar = from ? barred(from, request.to) : undefined;
      const refusalOf = failure ?? bar ?? null;
      if (refusalOf) {
        const refusal = Object.assign(new Error(refusalOf.message), { code: refusalOf.code });
        if (refusalOf === failure) failure = null;
        refused.push({ to: request.to, at: new Date().toISOString(), reason: refusal.message });
        return Promise.reject(refusal);
      }
      if (!from) return Promise.reject(Object.assign(new Error(`The ${spec.channel} provider knows no account ${request.account ?? request.from ?? ''}.`), { code: 'unknown_account' }));
      const item: FakeChannelSend = {
        id: `${spec.prefix}_${newId()}`,
        at: new Date().toISOString(),
        account: from.name,
        to: request.to,
        body: request.body,
        ...(request.media?.length ? { media: request.media.map((m) => ({ ...m })) } : {}),
        ...(request.template ? { template: { name: request.template.name, variables: { ...request.template.variables } } } : {}),
        ...(request.tag === undefined ? {} : { tag: request.tag }),
        ...(request.reply === undefined ? {} : { reply: request.reply }),
      };
      sent.push(item);
      return Promise.resolve({ id: item.id, ...(request.reply === 'private' && spec.directId ? { recipient: spec.directId(request.to) } : {}) });
    }),
    codes,
    tokens,
    unreachable,
    post,
    find,
    raw: (name: string, body: unknown) => post(find(name), body, {}),
    all: () => [...accounts.values()],
    throttle(name: string, sends = 1) {
      find(name);
      throttled.set(name, sends);
    },
    async replay(externalId: string): Promise<WebhookResult> {
      const request = delivered.get(externalId);
      if (!request) throw new Error(`the fake ${spec.channel} provider delivered no webhook for ${externalId}`);
      return { status: await deliver(sender(), spec.provider, () => request), externalId };
    },
    failNext(next: { code: string; message: string }) {
      failure = next;
    },
    connectThrough(connect: FakeConnector['connect'] | null) {
      through = connect;
    },
    signIn(input: FakeSignIn): string {
      const account = make(input);
      const code = `code_${randomBytes(12).toString('hex')}`;
      codes.set(code, account);
      return code;
    },
    account: (name: string) => accounts.get(name),
    adopt(account: FakeProviderAccount) {
      accounts.set(account.name, { ...account, linked: [] });
    },
    async receive(message: FakeChannelInbound): Promise<WebhookResult> {
      const owner = find(message.account);
      const externalId = `${spec.prefix}_${newId()}`;
      return { status: await post(owner, spec.inbound(owner, message, externalId), message, externalId), externalId };
    },
    async report(providerId: string, status: 'sent' | 'delivered' | 'read' | 'failed', options: WebhookOptions & { reason?: string } = {}): Promise<WebhookResult> {
      const send = sent.find((s) => s.id === providerId);
      if (!send) throw new Error(`the fake ${spec.channel} provider sent no message ${providerId}`);
      const owner = find(send.account);
      return { status: await post(owner, spec.status(owner, providerId, status, options.reason), options, `${providerId}:${status}`), externalId: providerId };
    },
    async revoke(name: string, reason: string): Promise<WebhookResult> {
      const owner = find(name);
      owner.revoked = reason;
      return { status: await post(owner, spec.revoked(owner, reason), {}), externalId: owner.externalId };
    },
    reactions,
    reactWith(react: FakeConnector['react'] | null) {
      reactThrough = react;
    },
    connector: {
      ...(spec.channel === 'tiktok'
        ? {}
        : {
            react(request: FakeReaction) {
              reactions.push(request);
              return reactThrough ? reactThrough(request) : Promise.resolve({ ok: true as const });
            },
          }),
      connect(credentials: Readonly<Record<string, string>>, options: { name: string | null; includeLinked: boolean }): Promise<FakeConnectResult> {
        if (through) return through(credentials, options);
        if (failure) {
          const reason = failure.message;
          failure = null;
          return Promise.resolve({ ok: false, reason });
        }
        let account: FakeProviderAccount | undefined;
        if (spec.channel === 'telegram') {
          const token = credentials['token'];
          const found = token === undefined ? undefined : tokens.get(token);
          if (!found) return Promise.resolve({ ok: false, reason: 'Telegram rejected the bot token: it is not a valid token for any bot.' });
          account = found;
        } else {
          const code = credentials['code'];
          account = code === undefined ? undefined : codes.get(code);
          if (!account) return Promise.resolve({ ok: false, reason: `The ${spec.channel} sign-in code is not valid or has expired; sign in again.` });
        }
        const problem = spec.refuse?.(account) ?? null;
        if (problem) return Promise.resolve({ ok: false, reason: problem });
        account.revoked = null;
        const out = (a: FakeProviderAccount): FakeConnectedAccount => ({
          channel: a.channel,
          name: a === account && options.name !== null ? options.name : a.name,
          address: a.address,
          externalId: a.externalId,
          displayName: a.name,
          abilities: a.channel === spec.channel ? spec.abilities : ['messages', 'comments'],
          webhookSecret: a.secret,
          ...(a.businessApp ? { businessApp: true } : {}),
        });
        return Promise.resolve({
          ok: true,
          accounts: [account, ...account.linked].map(out),
          offered: account.linked.map((a) => ({ channel: a.channel, name: a.name, externalId: a.externalId })),
        });
      },
    },
  };
  return fake;
}

function withComments(net: Network, channel: 'facebook' | 'instagram', seconds: Seconds): Network & FakeCommentNetwork {
  const comments = new Map<string, { account: FakeProviderAccount; hidden: boolean; removed: boolean; from: string; name: string | null; postId: string | null }>();
  const people = new Map<string, string>();
  const wroteTo = new Map<string, FakeProviderAccount>();
  const pictures = new Map<string, { contentType: string; bytes: Buffer }>();
  const pictureOf = new Map<string, string>();
  let picturesBase = `https://${channel}-pictures.fakes.test`;
  const picturePath = () => `${picturesBase}/channels/${channel}/pictures/`;
  const receive = net.receive.bind(net);
  net.receive = async (message: FakeChannelInbound): Promise<WebhookResult> => {
    const account = net.find(message.account);
    wroteTo.set(account.externalId, account).set(account.name, account);
    const person = `${account.externalId}\u0000${message.from}`;
    if (message.name !== undefined && message.name.trim() !== '') people.set(person, message.name.trim());
    if (message.picture !== undefined) {
      const id = randomBytes(8).toString('hex');
      pictures.set(id, { contentType: message.picture.contentType, bytes: Buffer.from(message.picture.contentBase64, 'base64') });
      pictureOf.set(person, id);
    }
    const result = await receive(message);
    if (message.kind === 'comment') {
      comments.set(result.externalId, { account, hidden: false, removed: false, from: message.from, name: message.name ?? null, postId: message.postId ?? null });
    }
    return result;
  };
  const shownProfiles = new Map<string, (Omit<FakeProfile, 'firstName' | 'lastName' | 'pictureUrl'> & { name?: string }) | 'refused'>();
  const profilesRead: { account: string; person: string }[] = [];
  let reader: Pick<FakeConnector, 'media' | 'profile'> | null = null;
  const files = new Map<string, { contentType: string; bytes: Buffer }>();
  const filePath = `https://${channel}-cdn.fakes.test/files/`;
  net.connector.profile = (request) => {
    if (reader?.profile) return reader.profile(request);
    profilesRead.push({ account: request.account, person: request.person });
    const account = wroteTo.get(request.account);
    if (account?.revoked) return Promise.reject(Object.assign(new Error(`Error validating access token: ${account.revoked}`), { code: '190' }));
    const person = account === undefined ? undefined : `${account.externalId}\u0000${request.person}`;
    const shown = person === undefined ? undefined : shownProfiles.get(person);
    if (shown === 'refused') return Promise.resolve(null);
    const { name: shownName, ...more } = shown ?? {};
    const name = shownName ?? (person === undefined ? undefined : people.get(person));
    const picture = person === undefined ? undefined : pictureOf.get(person);
    if (name === undefined && picture === undefined && shown === undefined) return Promise.resolve(null);
    const pictureUrl = picture === undefined ? null : `${picturePath()}${picture}`;
    if (name === undefined) return Promise.resolve({ firstName: null, lastName: null, pictureUrl, ...more });
    const space = name.indexOf(' ');
    if (channel === 'instagram' || space < 0) return Promise.resolve({ firstName: name, lastName: null, pictureUrl, ...more });
    return Promise.resolve({ firstName: name.slice(0, space), lastName: name.slice(space + 1), pictureUrl, ...more });
  };
  const showProfile: FakeCommentNetwork['showProfile'] = (accountName, person, shown) => {
    const account = net.find(accountName);
    wroteTo.set(account.externalId, account).set(account.name, account);
    shownProfiles.set(`${account.externalId}\u0000${person}`, shown);
  };
  net.connector.media = (request) => {
    if (reader?.media) return reader.media(request);
    const url = request.source.url ?? '';
    if (url.startsWith(filePath)) {
      const file = files.get(url.slice(filePath.length));
      if (file === undefined || (request.maxBytes !== undefined && file.bytes.length > request.maxBytes)) return Promise.resolve(null);
      return Promise.resolve({ fileName: request.source.fileName ?? 'file', contentType: file.contentType, contentBase64: file.bytes.toString('base64') });
    }
    const id = url.startsWith(picturePath()) ? url.slice(picturePath().length) : undefined;
    const picture = id === undefined ? undefined : pictures.get(id);
    if (id === undefined || picture === undefined || (request.maxBytes !== undefined && picture.bytes.length > request.maxBytes)) return Promise.resolve(null);
    return Promise.resolve({ fileName: request.source.fileName ?? id, contentType: picture.contentType, contentBase64: picture.bytes.toString('base64') });
  };
  const posts = new Map<string, (Omit<FakePost, 'imageUrl'> & { picture: string | null }) | 'unreachable'>();
  const postsRead: { account: string; postId: string }[] = [];
  net.connector.post = (request) => {
    postsRead.push({ account: request.account, postId: request.postId });
    if (wroteTo.get(request.account)?.revoked) return Promise.resolve(null);
    const shown = posts.get(request.postId);
    if (shown === 'unreachable') return Promise.reject(new Error(`${channel} could not be reached.`));
    if (shown === undefined) return Promise.resolve(null);
    const commentUrl = channel === 'facebook' && request.commentId !== undefined ? { commentUrl: shown.url === null ? null : `${shown.url}?comment_id=${request.commentId}` } : {};
    return Promise.resolve({ text: shown.text, imageUrl: shown.picture === null ? null : `${picturePath()}${shown.picture}`, video: shown.video, url: shown.url, ...commentUrl });
  };
  const showPost = (postId: string, shown: FakePostShown | 'gone' | 'unreachable'): void => {
    if (shown === 'gone') {
      posts.delete(postId);
      return;
    }
    if (shown === 'unreachable') {
      posts.set(postId, shown);
      return;
    }
    let picture: string | null = null;
    if (shown.picture) {
      picture = `post-${randomBytes(8).toString('hex')}`;
      pictures.set(picture, { contentType: shown.picture.contentType, bytes: Buffer.from(shown.picture.contentBase64, 'base64') });
    }
    const own = channel === 'facebook' ? `https://www.facebook.com/${postId}` : `https://www.instagram.com/p/${createHmac('sha256', 'shortcode').update(postId).digest('base64url').slice(0, 11)}/`;
    posts.set(postId, { text: shown.text ?? null, picture, video: shown.video ?? false, url: shown.url === undefined ? own : shown.url });
  };
  const gone = (commentId: string) =>
    Object.assign(new Error(`Unsupported post request. Object with ID '${commentId}' does not exist, cannot be loaded due to missing permissions, or does not support this operation.`), { code: '100' });
  net.connector.hideComment = (request) => {
    const comment = comments.get(request.commentId);
    if (comment?.account.revoked) {
      return Promise.reject(Object.assign(new Error(`Error validating access token: ${comment.account.revoked}`), { code: '190' }));
    }
    if (comment?.removed) return Promise.reject(gone(request.commentId));
    if (!comment || (comment.account.externalId !== request.account && comment.account.name !== request.account)) {
      return Promise.reject(
        Object.assign(new Error(`Unsupported post request. Object with ID '${request.commentId}' does not exist, cannot be loaded due to missing permissions, or does not support this operation.`), { code: '100' }),
      );
    }
    comment.hidden = request.hidden;
    return Promise.resolve({ success: true as const });
  };
  const remove = async (commentId: string): Promise<WebhookResult | null> => {
    const comment = comments.get(commentId);
    if (!comment) throw new Error(`the fake ${channel} provider delivered no comment ${commentId}`);
    comment.removed = true;
    net.unreachable.set(`*\u0000${commentId}`, { code: '100', message: gone(commentId).message });
    if (channel === 'instagram') return null;
    const owner = comment.account;
    const value = { item: 'comment', verb: 'remove', comment_id: commentId, post_id: comment.postId, from: { id: comment.from, name: comment.name ?? comment.from }, created_time: seconds() };
    const body = { object: 'page', entry: [{ id: owner.externalId, time: seconds(), changes: [{ field: 'feed', value }] }] };
    return { status: await net.post(owner, body, {}), externalId: commentId };
  };
  return Object.assign(net, {
    hidden: (commentId: string) => comments.get(commentId)?.hidden ?? false,
    remove,
    showPost,
    postsRead,
    showProfile,
    profilesRead,
    directId: (commenter: string) => directIdOf(channel, commenter),
    picturesAt: (address: string) => {
      picturesBase = address.replace(/\/+$/, '');
    },
    picture: (id: string) => pictures.get(id),
    file: (bytes: Buffer, contentType: string) => {
      const id = randomBytes(8).toString('hex');
      files.set(id, { contentType, bytes });
      return `${filePath}${id}`;
    },
    readThrough: (next: Pick<FakeConnector, 'media' | 'profile'> | null) => {
      reader = next;
    },
  });
}

export function createFakeChannels(sender: () => WebhookSender | null, now: () => number = Date.now): FakeChannels {
  const seconds = secondsBy(now);
  const networks: Network[] = [];
  const everyone = () => networks.flatMap((n) => n.all());
  const whatsappBase = network(metaSpec('whatsapp', seconds), sender, everyone);
  const facebook = withComments(network(metaSpec('facebook', seconds), sender, everyone), 'facebook', seconds);
  const instagram = withComments(network(metaSpec('instagram', seconds), sender, everyone), 'instagram', seconds);
  const telegramBase = network(telegramSpec(seconds), sender, everyone);
  const tiktok = network(tiktokSpec(seconds), sender, everyone);
  networks.push(whatsappBase, facebook, instagram, telegramBase, tiktok);
  const whatsappFiles = new Map<string, { contentType: string; bytes: Buffer }>();
  let whatsappReader: Pick<FakeConnector, 'media'> | null = null;
  whatsappBase.connector.media = (request) => {
    if (whatsappReader?.media) return whatsappReader.media(request);
    const file = request.source.id === undefined ? undefined : whatsappFiles.get(request.source.id);
    if (file === undefined || (request.maxBytes !== undefined && file.bytes.length > request.maxBytes)) return Promise.resolve(null);
    return Promise.resolve({ fileName: request.source.fileName ?? 'file', contentType: request.source.contentType ?? file.contentType, contentBase64: file.bytes.toString('base64') });
  };
  const whatsapp: FakeWhatsApp = Object.assign(whatsappBase, {
    file(bytes: Buffer, contentType: string) {
      const id = String(10 ** 14 + Math.floor(Math.random() * 9 * 10 ** 14));
      whatsappFiles.set(id, { contentType, bytes });
      return id;
    },
    readThrough(next: Pick<FakeConnector, 'media'> | null) {
      whatsappReader = next;
    },
    noAccount(phone: string) {
      whatsappBase.unreachable.set(`*\u0000${phone}`, { code: '131026', message: 'Message undeliverable: the number has no WhatsApp account.' });
    },
    async echo(message: { account: string; to: string; body: string; at?: string } & WebhookOptions): Promise<WebhookResult> {
      const owner = whatsappBase.find(message.account);
      const externalId = `wamid_${newId()}`;
      const body = {
        object: 'whatsapp_business_account',
        entry: [
          {
            id: owner.externalId,
            changes: [
              {
                field: 'smb_message_echoes',
                value: {
                  messaging_product: 'whatsapp',
                  metadata: { display_phone_number: owner.address, phone_number_id: owner.externalId },
                  message_echoes: [{ from: owner.address, to: message.to, id: externalId, timestamp: String(seconds(message.at)), type: 'text', text: { body: message.body } }],
                },
              },
            ],
          },
        ],
      };
      return { status: await whatsappBase.post(owner, body, message, externalId), externalId };
    },
    async quality(account: string, rating: 'high' | 'medium' | 'low', limit: number): Promise<WebhookResult> {
      const owner = whatsappBase.find(account);
      const value = { display_phone_number: owner.address, event: rating === 'high' ? 'UPGRADE' : 'DOWNGRADE', quality_rating: rating, current_limit: limit };
      const body = { object: 'whatsapp_business_account', entry: [{ id: owner.externalId, changes: [{ field: 'phone_number_quality_update', value }] }] };
      return { status: await whatsappBase.post(owner, body, {}), externalId: owner.externalId };
    },
    async review(template: string, outcome: { approve: true } | { reject: string } | { category: 'utility' | 'marketing' | 'authentication' }): Promise<WebhookResult> {
      const change =
        'category' in outcome
          ? { field: 'template_category_update', value: { message_template_name: template, message_template_language: 'en', new_category: outcome.category.toUpperCase() } }
          : {
              field: 'message_template_status_update',
              value: { event: 'approve' in outcome ? 'APPROVED' : 'REJECTED', message_template_name: template, message_template_language: 'en', ...('reject' in outcome ? { reason: outcome.reject } : {}) },
            };
      const owners = whatsappBase.all().filter((a) => a.revoked === null);
      if (owners.length === 0) throw new Error(`the fake WhatsApp provider cannot review ${template}: no WhatsApp account is connected`);
      let status = 0;
      for (const owner of owners) status = Math.max(status, await whatsappBase.post(owner, { object: 'whatsapp_business_account', entry: [{ id: owner.externalId, changes: [change] }] }, {}));
      return { status, externalId: template };
    },
    async change(account: string, field: string, value: Record<string, unknown>): Promise<WebhookResult> {
      const owner = whatsappBase.find(account);
      const body = { object: 'whatsapp_business_account', entry: [{ id: owner.externalId, changes: [{ field, value: { display_phone_number: owner.address, ...value } }] }] };
      return { status: await whatsappBase.post(owner, body, {}), externalId: owner.externalId };
    },
  });
  const instagramConnect = instagram.connector.connect.bind(instagram.connector);
  instagram.connector.connect = async (credentials, options) => {
    const code = credentials['code'];
    const linked = code === undefined ? undefined : facebook.codes.get(code)?.linked.find((a) => a.channel === 'instagram');
    if (linked && !instagram.codes.has(code ?? '')) instagram.codes.set(code ?? '', linked);
    return instagramConnect(credentials, options);
  };
  const telegram: FakeTelegram = Object.assign(telegramBase, {
    token(bot: string, valid = true): string {
      const token = `${Math.floor(100_000_000 + Math.random() * 899_999_999)}:${randomBytes(18).toString('base64url')}`;
      if (valid) {
        const code = telegramBase.signIn({ name: bot });
        const account = telegramBase.codes.get(code);
        if (account) telegramBase.tokens.set(token, account);
      } else {
        telegramBase.tokens.set(token, null);
      }
      return token;
    },
    block(handle: string, bot?: string) {
      telegramBase.unreachable.set(`${bot ?? '*'}\u0000${handle}`, { code: '403', message: 'Forbidden: bot was blocked by the user' });
    },
  });
  const visitors = new Map<string, FakeVisitor>();
  const chat: FakeChat = {
    open(widget: string, device?: string): Promise<FakeVisitor> {
      const key = `${widget}\u0000${device ?? newId()}`;
      let visitor = visitors.get(key);
      if (!visitor) {
        visitor = { id: `visitor_${newId()}`, device: key.split('\u0000')[1] ?? '' };
        visitors.set(key, visitor);
      }
      return Promise.resolve(visitor);
    },
  };
  return {
    whatsapp,
    facebook,
    instagram,
    telegram,
    tiktok,
    chat,
    connectors: () => ({ whatsapp: whatsapp.connector, facebook: facebook.connector, instagram: instagram.connector, telegram: telegram.connector, tiktok: tiktok.connector }),
  };
}

export interface FakeSmsInbound {
  receive: (message: { from: string; to: string; body: string; media?: FakeMedia[] } & WebhookOptions) => Promise<WebhookResult>;
  report: (providerId: string, status: 'sent' | 'delivered' | 'undelivered' | 'failed', options?: WebhookOptions & { errorCode?: string; billedSegments?: number }) => Promise<WebhookResult>;
  account: (number: string) => { sid: string; authToken: string };
  adopt: (number: string, account: { sid: string; authToken: string }) => void;
  duplicateWebhooks: (on: boolean) => void;
}

export function createFakeSmsInbound(sender: () => WebhookSender | null, sentFrom: (providerId: string) => string | null): FakeSmsInbound {
  const accounts = new Map<string, { sid: string; authToken: string }>();
  const account = (owner: string) => {
    let found = accounts.get(owner);
    if (!found) {
      found = { sid: `AC${randomBytes(16).toString('hex')}`, authToken: secret() };
      accounts.set(owner, found);
    }
    return found;
  };
  let duplicates = false;
  const post = async (owner: string, params: Record<string, string>, options: WebhookOptions) => {
    const signer = options.signature === 'wrong' ? { sid: 'AC0', authToken: secret() } : account(options.signedBy ?? owner);
    const signed = { ...params, AccountSid: account(owner).sid };
    const once = () =>
      deliver(
        sender(),
        'twilio',
        (url) => ({ body: JSON.stringify(signed), headers: { 'content-type': 'application/json', 'x-twilio-signature': twilioSignature(signer.authToken, url, signed) } }),
        options.times,
      );
    if (!duplicates) return once();
    const [first] = await Promise.all([once(), once()]);
    return first;
  };
  return {
    account,
    adopt(number, given) {
      accounts.set(number, { ...given });
    },
    duplicateWebhooks(on) {
      duplicates = on;
    },
    async receive(message) {
      const externalId = `SM${randomBytes(16).toString('hex')}`;
      const media = message.media ?? [];
      const params: Record<string, string> = { MessageSid: externalId, From: message.from, To: message.to, Body: message.body, NumMedia: String(media.length) };
      media.forEach((file, i) => {
        params[`MediaContentType${i}`] = file.contentType;
        params[`MediaUrl${i}`] = `data:${file.contentType};name=${encodeURIComponent(file.fileName)};base64,${file.contentBase64}`;
        if (file.infected) params[`MediaFlagged${i}`] = 'true';
      });
      return { status: await post(message.to, params, message), externalId };
    },
    async report(providerId, status, options = {}) {
      const from = sentFrom(providerId);
      if (from === null) throw new Error(`the fake SMS provider sent no message ${providerId}`);
      const params: Record<string, string> = { MessageSid: providerId, MessageStatus: status, From: from };
      if (options.errorCode !== undefined) params['ErrorCode'] = options.errorCode;
      if (options.billedSegments !== undefined) params['NumSegments'] = String(options.billedSegments);
      return { status: await post(from, params, options), externalId: providerId };
    },
  };
}
