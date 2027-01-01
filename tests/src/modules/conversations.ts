// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { channelNetwork, channelSeam, channelSendHandles, type ChannelProvider } from '@mados/conversations';
import { sendSeam, servedSendProvider, type SendProvider } from '@mados/engine';
import type { FakeProviders } from '../fakes.ts';
import type pg from 'pg';
import { relays } from '../relay-link.ts';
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

async function received({ call, fakes }: ObjectMakerContext, kind: 'comment' | 'message'): Promise<string> {
  const n = ++made;
  const name = `Page ${n}`;
  const code = fakes.facebook.signIn({ name });
  const out = await call('channel-accounts.connect', { channel: 'facebook', name, credentials: { code } });
  const account = idOf((out['connected'] as Record<string, unknown>[] | undefined)?.[0] ?? {});
  const body = `Nice post ${n}`;
  const sent = await fakes.facebook.receive({ account: name, from: `fan-${n}`, name: `Fan ${n}`, body, ...(kind === 'comment' ? { kind, postId: `post-${n}` } : {}) });
  if (sent.status < 200 || sent.status >= 300) throw new Error(`the ${kind}'s webhook was refused (status ${sent.status})`);
  const list = await call('conversations.list', { filter: { channelAccountId: account } });
  const seen: unknown[] = [];
  for (const conversation of (list['conversations'] as Record<string, unknown>[] | undefined) ?? []) {
    const page = await call('conversations.messages.list', { conversationId: idOf(conversation) });
    seen.push(page);
    const found = ((page['messages'] as Record<string, unknown>[] | undefined) ?? []).find((m) => m['body'] === body);
    if (found) return idOf(found);
  }
  throw new Error(`the ${kind} did not reach the inbox: webhook ${sent.status}, list ${JSON.stringify(list).slice(0, 800)}, messages ${JSON.stringify(seen).slice(0, 800)}`);
}

async function receivedText(context: ObjectMakerContext, migrator: pg.Pool): Promise<string> {
  const { call, fakes } = context;
  const to = await textingNumber(context, migrator);
  const phone = number();
  const contact = await call('contacts.create', { firstName: `Pat ${++made}`, phone });
  const sent = await fakes.sms.receive({ from: phone, to: to.number, body: 'Meant for someone else' });
  const list = await call('conversations.list', { filter: { contactId: idOf(contact) } });
  const [conversation] = (list['conversations'] as Record<string, unknown>[] | undefined) ?? [];
  if (!conversation) throw new Error(`the text did not reach the inbox: webhook ${sent.status}`);
  const page = await call('conversations.messages.list', { conversationId: idOf(conversation) });
  return idOf((page['messages'] as Record<string, unknown>[] | undefined)?.[0] ?? {});
}

const RELAYED_CHANNELS = ['whatsapp', 'facebook', 'instagram'] as const;

function serveChannels(fakes: FakeProviders, own: Readonly<Partial<Record<string, ChannelProvider>>>): void {
  const fakeSends = fakes.sendProviders();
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
  }
  fakes.relay.events('meta');
}

export default defineHarnessModule({
  name: 'conversations',
  after: ['contacts'],
  compose({ pools, fakes, options, harness, rust }) {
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

    const texts = relays(options.relay, 'phone') ? fakes.sendProviders()['sms'] : undefined;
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
    if (options.relay?.channels) serveChannels(fakes, own);
    const numbers = {
      secret: (n: string) => fakes.sms.account(n).authToken,
      async urls(path: string) {
        const { rows } = await pools.migrator.query<{ host: string }>("SELECT host FROM identity.hosts WHERE kind = 'app' ORDER BY host");
        return rows.flatMap((row) => [path, '/twilio/messages', '/twilio/messages/status'].map((at) => `https://${row.host}${at}`));
      },
    };
    const shapes: Record<string, { methods: string[]; signInRequired: boolean | null }> = {};
    for (const [channel, provider] of Object.entries<ChannelProvider>(own)) {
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
    rust.bridge('conversations/harness', bridged(() => ({ channels: shapes })));
    rust.bridge('conversations/numberSecret', bridged((n) => numbers.secret(n as string)));
    rust.bridge('conversations/numberUrls', bridged((path) => numbers.urls(path as string)));
    return {
      tools: moduleTools('conversations'),
      webhooks: { twilio: 'conversations.events.receive', meta: 'conversations.events.receive', telegram: 'conversations.events.receive', tiktok: 'conversations.events.receive' },
      makers: {
        'conversations.dispatch:dispatch': async (context) => idOf(await message(context, pools.migrator)),
        '*:conversation': async (context) => idOf(await message(context, pools.migrator, { sender: inboxNumber(context) }), 'conversationId'),
        '*:message': async (context) => {
          if (context.tool.startsWith('social-comments.')) return received(context, 'comment');
          if (context.tool === 'conversations.messages.react') return received(context, 'message');
          if (context.tool === 'conversations.messages.move') return receivedText(context, pools.migrator);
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
