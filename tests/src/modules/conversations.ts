// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { channelNetwork, channelSeam, channelSendEither, channelSendHandles, relayChannelProvider, type ChannelProvider } from '@mados/conversations';
import { relaySendProvider, sendSeam, servedSendProvider, type SendProvider } from '@mados/engine';
import { FILES_SEAM, relaySignIn, stageReleasable } from '@mados/relay';
import type { FakeProviders } from '../fakes.ts';
import { TEXTS_PATH, TEXT_STATUS_PATH } from '@mados/twilio';
import type pg from 'pg';
import { seededSenders } from '../seed.ts';
import { textingNumber } from '../texting-number.ts';
import { defineHarnessModule, type ObjectMakerContext } from './define.ts';
import { moduleTools } from '../rust-tools.ts';
import { bridgeMethods, bridged } from '../rust-server.ts';
import { withEmptyWallet } from './wallet.ts';

let made = Math.floor(Math.random() * 5000);
const number = () => `+12025555${String(++made % 1000).padStart(3, '0')}`;

const idOf = (data: Record<string, unknown>, field = 'id'): string => {
  const value = data[field];
  if (typeof value !== 'string') throw new Error(`expected an id in ${field}, got ${JSON.stringify(data)}`);
  return value;
};

async function message(
  context: ObjectMakerContext,
  migrator: pg.Pool,
  options: {
    sender?: Promise<{ id: string }>;
    scheduled?: boolean;
    sending?: (send: () => Promise<Record<string, unknown>>) => Promise<Record<string, unknown>>;
  } = {},
): Promise<Record<string, unknown>> {
  const { call } = context;
  const from = await (options.sender ?? textingNumber(context, migrator));
  const n = ++made;
  const contact = await call('contacts.create', { firstName: `Pat ${n}`, phone: number() });
  const send = () =>
    call('conversations.send', {
      contactId: idOf(contact),
      channel: 'sms',
      channelAccountId: from.id,
      body: `Hello ${n}`,
      ...(options.scheduled ? { scheduledAt: new Date(Date.now() + 86_400_000).toISOString() } : {}),
    });
  return options.sending ? options.sending(send) : send();
}

const stopping = new Map<string, Promise<unknown>>();

function stoppedMessage(context: ObjectMakerContext, migrator: pg.Pool, accountId: string): Promise<Record<string, unknown>> {
  const run = (stopping.get(accountId) ?? Promise.resolve()).then(async () => {
    const sent = await message(context, migrator, { sending: (send) => withEmptyWallet(migrator, accountId, send) });
    if (sent['status'] !== 'blocked' || sent['statusReason'] !== 'wallet-empty') {
      throw new Error(`conversations.send with the Wallet empty answered ${JSON.stringify({ status: sent['status'], statusReason: sent['statusReason'], statusDetail: sent['statusDetail'] })}, not a text the Wallet stopped`);
    }
    return sent;
  });
  stopping.set(accountId, run.catch(() => undefined));
  return run;
}

async function comment({ call, fakes }: ObjectMakerContext): Promise<string> {
  const n = ++made;
  const name = `Page ${n}`;
  const code = fakes.facebook.signIn({ name });
  const out = await call('channel-accounts.connect', { channel: 'facebook', name, credentials: { code } });
  const account = idOf((out['connected'] as Record<string, unknown>[] | undefined)?.[0] ?? {});
  const body = `Nice post ${n}`;
  const sent = await fakes.facebook.receive({ account: name, from: `fan-${n}`, name: `Fan ${n}`, body, kind: 'comment', postId: `post-${n}` });
  if (sent.status < 200 || sent.status >= 300) throw new Error(`the comment's webhook was refused (status ${sent.status})`);
  const list = await call('conversations.list', { filter: { channelAccountId: account } });
  const seen: unknown[] = [];
  for (const conversation of (list['conversations'] as Record<string, unknown>[] | undefined) ?? []) {
    const page = await call('conversations.messages.list', { conversationId: idOf(conversation) });
    seen.push(page);
    const found = ((page['messages'] as Record<string, unknown>[] | undefined) ?? []).find((m) => m['body'] === body);
    if (found) return idOf(found);
  }
  throw new Error(`the comment did not reach the inbox: webhook ${sent.status}, list ${JSON.stringify(list).slice(0, 800)}, messages ${JSON.stringify(seen).slice(0, 800)}`);
}

const RELAYED_CHANNELS = ['whatsapp', 'facebook', 'instagram'] as const;

const playedCodes = new WeakMap<object, Set<string>>();

const channelReturn = (channel: string) => `https://hooks.harness.example/relay/sign-in/channel/${channel}`;

export async function relayChannelCode(fakes: FakeProviders, channel: string, ask: { code: string; subAccountId: string; state: string }): Promise<string> {
  const { url } = await relaySignIn(fakes.relay.connector).start({ network: channelNetwork(channel), subAccountId: ask.subAccountId, returnTo: channelReturn(channel), state: ask.state });
  const back = await fakes.relay.fetch(new Request(`${url}?code=${encodeURIComponent(ask.code)}`));
  const code = new URL(back.headers.get('location') ?? 'https://none.invalid/').searchParams.get('code');
  if (code === null) throw new Error('The sign-in was not finished at the relay.');
  const played = playedCodes.get(fakes.relay) ?? new Set<string>();
  playedCodes.set(fakes.relay, played.add(code));
  return code;
}

function relayedChannels(fakes: FakeProviders, own: Readonly<Partial<Record<string, ChannelProvider>>>): { providers: Record<string, ChannelProvider>; sends: Record<string, SendProvider> } {
  const signIn = relaySignIn(fakes.relay.connector);
  const fakeSends = fakes.sendProviders();
  const providers: Record<string, ChannelProvider> = {};
  const sends: Record<string, SendProvider> = {};
  for (const channel of RELAYED_CHANNELS) {
    const fake = own[channel];
    const connect = fake?.connect?.bind(fake);
    const send = fakeSends[channel];
    if (!fake || !connect || !send) continue;
    fakes.relay.serve(channelSeam(channel), fake);
    fakes.relay.serve(sendSeam(channel, channelSendHandles(channel)), servedSendProvider(send));
    fakes.relay.signsInTo(channelNetwork(channel), {
      label: channel,
      async exchange(code) {
        const got = await connect({ code }, { name: null, includeLinked: true });
        if (!got.ok) return { refused: got.reason };
        return {
          subject: { name: got.accounts[0]?.name ?? channel },
          accounts: got.accounts.map((account) => ({ ref: account.externalId, ...account })),
          rights: [],
          token: JSON.stringify(Object.fromEntries(got.accounts.map((account) => [account.externalId, account.key ?? `token-of-${account.externalId}`]))),
        };
      },
    });
    const through = relayChannelProvider(fakes.relay.connector, channel, {
      signIn: fake.signIn ?? { authorize: () => null, checkState: () => true, required: false },
      finish: (code, state) => signIn.finish({ code, state }),
      disconnect: (handle) => signIn.disconnect({ handle }),
    });
    providers[channel] = {
      ...through,
      async connect(credentials, given) {
        const code = credentials['code'];
        if (code === undefined || given.place === undefined || !through.connect) return (await through.connect?.(credentials, given)) ?? { ok: false, reason: 'No sign-in code.' };
        if (playedCodes.get(fakes.relay)?.has(code) === true) return through.connect(credentials, given);
        const state = credentials['state'] ?? 'harness-sign-in';
        const { url } = await signIn.start({ network: channelNetwork(channel), subAccountId: given.place.subAccountId, returnTo: channelReturn(channel), state });
        const back = await fakes.relay.fetch(new Request(`${url}?code=${encodeURIComponent(code)}`));
        const returned = new URL(back.headers.get('location') ?? 'https://none.invalid/');
        const relayCode = returned.searchParams.get('code');
        if (relayCode === null) return { ok: false, reason: returned.searchParams.get('error_description') ?? 'The sign-in was not finished at the relay.' };
        return through.connect({ ...credentials, code: relayCode, state }, given);
      },
    };
    sends[channel] = channelSendEither(undefined, relaySendProvider(fakes.relay.connector, channel, channelSendHandles(channel)), () => true);
  }
  fakes.relay.events('meta');
  return { providers, sends };
}

export default defineHarnessModule({
  name: 'conversations',
  after: ['contacts'],
  compose({ pools, fakes, options, harness, rust }) {
    const senders = seededSenders();
    const inboxNumbers = new Map<string, ReturnType<typeof textingNumber>>();
    function inboxNumber(context: ObjectMakerContext): ReturnType<typeof textingNumber> {
      const place = context.subAccountId;
      if (place === null || (context.tool !== 'conversations.update' && context.tool !== 'conversations.assign')) {
        return textingNumber(context, pools.migrator);
      }
      const existing = inboxNumbers.get(place);
      if (existing) return existing;
      const number = textingNumber(context, pools.migrator).catch((error: unknown) => {
        inboxNumbers.delete(place);
        throw error;
      });
      inboxNumbers.set(place, number);
      return number;
    }

    const texts = options.relay?.texts ? fakes.sendProviders()['sms'] : undefined;
    if (texts) {
      const fetching: SendProvider = {
        lookup: (ref) => texts.lookup(ref),
        async send(request, sendOptions) {
          const media = [];
          for (const file of request.media ?? []) {
            if (file.url === undefined) media.push(file);
            else media.push({ fileName: file.fileName, contentType: file.contentType, contentBase64: Buffer.from(await (await fakes.relay.fetch(new Request(file.url))).arrayBuffer()).toString('base64') });
          }
          return texts.send(request.media === undefined ? request : { ...request, media }, sendOptions);
        },
      };
      for (const channel of ['sms', 'mms']) fakes.relay.serve(sendSeam(channel), servedSendProvider(fetching));
      fakes.relay.events('twilio');
    }
    const own = fakes.channelProviders();
    const relayed = options.relay?.channels ? relayedChannels(fakes, own) : null;
    const providers = relayed ? { ...own, ...relayed.providers } : own;
    const textRamp = { newForDays: 30, perDay: [100_000] };
    async function defaultSender(place: { subAccountId: string; accountId: string }): Promise<string | null> {
      const { rows } = await pools.migrator.query<{ name: string }>('SELECT name FROM sub_accounts WHERE id = $1 AND account_id = $2', [place.subAccountId, place.accountId]);
      const name = rows[0]?.name;
      return name === undefined ? null : (senders.get(name) ?? null);
    }
    const numbers = {
      secret: (n: string) => fakes.sms.account(n).authToken,
      async urls(path: string) {
        const { rows } = await pools.migrator.query<{ host: string }>("SELECT host FROM identity.hosts WHERE kind = 'app' ORDER BY host");
        return rows.flatMap((row) => [`https://${row.host}${path}`, `https://${row.host}${TEXTS_PATH}`, `https://${row.host}${TEXT_STATUS_PATH}`]);
      },
    };
    const shapes: Record<string, { methods: string[]; signInRequired: boolean | null }> = {};
    for (const [channel, provider] of Object.entries<ChannelProvider>(providers)) {
      if (!provider) continue;
      const methods = Object.entries(provider).filter(([, value]) => typeof value === 'function').map(([key]) => key);
      const prefix = `fakes/channels/${channel}`;
      const calls = methods.filter((method) => method !== 'forSubAccount');
      bridgeMethods((route, handler) => rust.bridge(route, handler), prefix, provider, calls);
      const scope = provider.forSubAccount?.bind(provider);
      if (scope) {
        for (const method of calls) {
          rust.bridge(`${prefix}/forSubAccount/${method}`, bridged((id, ...args) => {
            const scoped = scope(String(id));
            const run: unknown = Reflect.get(scoped, method);
            if (typeof run !== 'function') throw new Error(`${prefix} has no method ${method}`);
            return Reflect.apply(run, scoped, args) as unknown;
          }));
        }
      }
      const signIn: ChannelProvider['signIn'] = provider.signIn;
      if (signIn) {
        rust.bridge(`${prefix}/signIn.authorize`, bridged((...args) => signIn.authorize(...(args as Parameters<typeof signIn.authorize>))));
        rust.bridge(`${prefix}/signIn.checkState`, bridged((...args) => signIn.checkState(...(args as Parameters<typeof signIn.checkState>))));
      }
      shapes[channel] = { methods, signInRequired: signIn ? signIn.required : null };
    }
    rust.bridge('conversations/harness', bridged(() => ({ channels: shapes, textRamp })));
    rust.bridge('conversations/defaultSender', bridged((place) => defaultSender(place as { subAccountId: string; accountId: string })));
    rust.bridge('conversations/numberSecret', bridged((n) => numbers.secret(n as string)));
    rust.bridge('conversations/numberUrls', bridged((path) => numbers.urls(path as string)));
    return {
      tools: moduleTools('conversations'),
      sendProviders: { ...(texts ? { sms: relaySendProvider(fakes.relay.connector, 'sms'), mms: relaySendProvider(fakes.relay.connector, 'mms', undefined, { stage: (file, request) => stageReleasable(fakes.relay.connector.seam(FILES_SEAM), (asked) => fakes.relay.fetch(asked), { name: file.fileName, contentType: file.contentType, content: Buffer.from(file.contentBase64, 'base64'), ...(request.subAccountId === undefined ? {} : { subAccountId: request.subAccountId }) }) }) } : {}), ...relayed?.sends },
      webhooks: { twilio: 'conversations.events.receive', meta: 'conversations.events.receive', telegram: 'conversations.events.receive', tiktok: 'conversations.events.receive' },
      makers: {
        'conversations.dispatch:dispatch': async (context) => idOf(await message(context, pools.migrator)),
        '*:conversation': async (context) => idOf(await message(context, pools.migrator, { sender: inboxNumber(context) }), 'conversationId'),
        '*:message': async (context) => {
          if (context.tool.startsWith('social-comments.')) return comment(context);
          if (context.tool === 'conversations.messages.retry') {
            const { rows } = await pools.migrator.query<{ account_id: string }>('SELECT account_id FROM sub_accounts WHERE id = $1', [context.subAccountId]);
            const accountId = rows[0]?.account_id ?? harness().world.account('Harbor').id;
            return idOf(await stoppedMessage(context, pools.migrator, accountId));
          }
          return idOf(await message(context, pools.migrator, { scheduled: context.tool === 'conversations.scheduled.cancel' }));
        },
        'portal-tickets:portalTicket': async (context) => idOf(await context.call('tickets.create', { conversationId: idOf(await message(context, pools.migrator), 'conversationId') })),
        channelAccount: async ({ call, fakes: providers, tool }) => {
          if (tool.startsWith('whatsapp-templates.')) {
            const name = `WhatsApp ${++made}`;
            const code = providers.whatsapp.signIn({ name, address: number() });
            const out = await call('channel-accounts.connect', { channel: 'whatsapp', name, credentials: { code } });
            return idOf((out['connected'] as Record<string, unknown>[] | undefined)?.[0] ?? {});
          }
          const out = await call('channel-accounts.connect', { channel: 'live-chat', name: `Chat ${++made}`, credentials: {} });
          return idOf((out['connected'] as Record<string, unknown>[] | undefined)?.[0] ?? {});
        },
      },
    };
  },
});
