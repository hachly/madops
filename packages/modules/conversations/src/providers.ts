// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { sendHandles, sendThrough, type SendProvider } from '@mados/engine';
import { RelayUncertain, defineSeam, handleOf, refusalStands, spendCode, viaRelay, type RelayConnector, type Seam, type SeamHandles, type SignedIn } from '@mados/relay';
import type { ChannelKind, WhatsAppStanding } from './schemas.ts';
import type * as z from 'zod';

type WhatsAppNameStatus = NonNullable<z.infer<typeof WhatsAppStanding>['nameStatus']>;
type WhatsAppVerification = NonNullable<z.infer<typeof WhatsAppStanding>['businessVerification']>;

export interface ConnectedAccount {
  channel: ChannelKind;
  name: string;
  address: string | null;
  externalId: string;
  displayName: string | null;
  abilities: string[];
  webhookSecret?: string;
  key?: string;
  businessApp?: boolean;
  quality?: { rating: 'high' | 'medium' | 'low'; messagingLimit: number | null };
  standing?: { nameStatus: WhatsAppNameStatus | null; nameRejection: string | null; businessVerification: WhatsAppVerification | null };
  direction?: { version: number; givenAt: string };
}

export type ConnectResult =
  | { ok: true; accounts: ConnectedAccount[]; offered: { channel: ChannelKind; name: string; externalId: string }[] }
  | { ok: false; reason: string };

export interface ChannelProvider {
  connect?(credentials: Readonly<Record<string, string>>, options: { name: string | null; includeLinked: boolean; place?: { accountId: string; subAccountId: string } }): Promise<ConnectResult>;
  webhook?(key: string, channelAccountId: string, secret: string | null, newAccount?: boolean): Promise<void>;
  hideComment?(request: { account: string; commentId: string; hidden: boolean; key?: string }): Promise<unknown>;
  media?(request: { account: string; source: { id?: string; url?: string; fileName?: string; contentType?: string }; key?: string; maxBytes?: number }): Promise<{ fileName: string; contentType: string; contentBase64: string } | null>;
  profile?(request: { account: string; person: string; key?: string }): Promise<ChannelProfile | null>;
  post?(request: { account: string; postId: string; key?: string; commentId?: string }): Promise<ChannelPost | null>;
  submitTemplate?(request: { account: string; key?: string; template: TemplateForReview }): Promise<{ ok: true; status: 'pending' | 'approved' | 'rejected'; reason: string | null } | { ok: false; reason: string }>;
  signIn?: ChannelSignIn;
  release?(key: string): Promise<void>;
  spend?(code: string): Promise<void>;
  forSubAccount?(subAccountId: string): ChannelProvider;
}

export interface ChannelProfile {
  firstName: string | null;
  lastName: string | null;
  pictureUrl: string | null;
  username?: string;
  followerCount?: number;
  verified?: boolean;
  followsBusiness?: boolean;
  businessFollows?: boolean;
}

export interface ChannelPost {
  text: string | null;
  imageUrl: string | null;
  video: boolean;
  url: string | null;
  commentUrl?: string | null;
}

export interface ChannelSignIn {
  authorize(place: { accountId: string; subAccountId: string; userId?: string }, origin: string | null): string | null | Promise<string | null>;
  checkState(state: string, place: { accountId: string; subAccountId: string; userId?: string }): boolean;
  required: boolean;
}

function keptKey(kept: string, account: string | undefined): string {
  try {
    const keys = JSON.parse(kept) as unknown;
    const own = keys !== null && typeof keys === 'object' && account !== undefined ? (keys as Record<string, unknown>)[account] : undefined;
    return typeof own === 'string' ? own : kept;
  } catch {
    return kept;
  }
}

export const channelNetwork = (channel: string): string => `messaging.${channel}`;
const handleNetworks = (channel: string): readonly string[] => (channel === 'instagram' ? [channelNetwork(channel), channelNetwork('facebook')] : [channelNetwork(channel)]);

function channelHandles(channel: string): SeamHandles {
  const request = (args: readonly unknown[]) => (args[0] ?? {}) as { key?: string; account?: string };
  return {
    network: handleNetworks(channel),
    account: (_method, args) => request(args).account,
    of(_method, args) {
      const { key } = request(args);
      return key === undefined ? [] : [key];
    },
    put(_method, args, kept) {
      const asked = request(args);
      return asked.key === undefined ? [...args] : [{ ...asked, key: keptKey(kept(asked.key), asked.account) }, ...args.slice(1)];
    },
  };
}

export function channelSendHandles(channel: string): SeamHandles {
  return sendHandles(handleNetworks(channel), (kept, request) => keptKey(kept, request.account));
}

export function channelSeam(channel: string): Seam<ChannelProvider> {
  return defineSeam<ChannelProvider>(`conversations.channel.${channel}`, ['hideComment', 'media', 'profile', 'post', 'submitTemplate'], { handles: channelHandles(channel) });
}

export interface RelayChannelOptions {
  signIn: ChannelSignIn;
  finish(code: string, state: string): Promise<SignedIn>;
  disconnect(handle: string): Promise<unknown>;
}

export function relayChannelProvider(connector: RelayConnector, channel: string, options: RelayChannelOptions): ChannelProvider {
  const text = (value: unknown): string | null => (typeof value === 'string' && value !== '' ? value : null);
  const webhookSecretOf = (secret: string | null) => (secret === null ? {} : { webhookSecret: secret });
  const bare = <R extends { key?: string }>(request: R): R => (request.key === undefined ? request : { ...request, key: handleOf(request.key) ?? request.key });
  const calls = (subAccountId: string | undefined): Pick<ChannelProvider, 'hideComment' | 'media' | 'profile' | 'post' | 'submitTemplate'> => {
    const asked = connector.seam(channelSeam(channel), { subAccount: () => subAccountId });
    return {
      hideComment: (request) => asked.hideComment?.(bare(request)) ?? Promise.reject(new Error('The relay does not hide comments for this Channel.')),
      media: (request) => asked.media?.(bare(request)) ?? Promise.resolve(null),
      profile: (request) => asked.profile?.(bare(request)) ?? Promise.resolve(null),
      post: (request) => asked.post?.(bare(request)) ?? Promise.resolve(null),
      submitTemplate: (request) => asked.submitTemplate?.(bare(request)) ?? Promise.resolve({ ok: false as const, reason: 'The relay takes no templates for this Channel.' }),
    };
  };
  const provider: ChannelProvider = {
    ...calls(undefined),
    forSubAccount(subAccountId) {
      return { ...this, ...calls(subAccountId) };
    },
    signIn: options.signIn,
    spend: (code) => spendCode((given, state) => options.finish(given, state), code),
    async release(key) {
      try {
        await options.disconnect(handleOf(key) ?? key);
      } catch (error) {
        if (!refusalStands(error)) throw error;
      }
    },
    async connect(credentials) {
      const code = credentials['code'];
      if (code === undefined || code === '') return { ok: false, reason: 'The sign-in handed back no code; start connecting again from its link.' };
      const state = credentials['state'];
      if (state === undefined || state === '') return { ok: false, reason: "The sign-in's state is missing; start connecting again from its link." };
      let signed: SignedIn;
      try {
        signed = await options.finish(code, state);
      } catch (error) {
        if (error instanceof RelayUncertain) return { ok: false, reason: 'The relay did not answer, so nothing was connected; try connecting again.' };
        return { ok: false, reason: error instanceof Error ? error.message : String(error) };
      }
      const accounts = signed.accounts.map((account): ConnectedAccount => ({
        channel: text(account['channel']) ?? channel,
        name: account.name,
        address: text(account['address']),
        externalId: text(account['externalId']) ?? account.ref,
        displayName: text(account['displayName']) ?? account.name,
        abilities: Array.isArray(account['abilities']) ? account['abilities'].filter((a): a is string => typeof a === 'string') : [],
        ...webhookSecretOf(text(account['webhookSecret'])),
        ...(account['businessApp'] === true ? { businessApp: true } : {}),
        key: viaRelay(signed.handle),
        direction: signed.direction,
      }));
      return { ok: true, accounts, offered: accounts.slice(1).map((a) => ({ channel: a.channel, name: a.name, externalId: a.externalId })) };
    },
  };
  return provider;
}

export function channelEither(own: ChannelProvider | undefined, relayed: ChannelProvider, through: () => boolean): ChannelProvider {
  const first = through() ? relayed : own;
  const of = (key: string | undefined) => (handleOf(key) !== null ? relayed : own);
  return {
    ...(first?.connect ? { connect: first.connect.bind(first) } : {}),
    ...(first?.signIn ? { signIn: first.signIn } : {}),
    hideComment: (request) => of(request.key)?.hideComment?.(request) ?? Promise.reject(new Error('No provider hides comments for this Channel here.')),
    media: (request) => of(request.key)?.media?.(request) ?? Promise.resolve(null),
    profile: (request) => of(request.key)?.profile?.(request) ?? Promise.resolve(null),
    post: (request) => of(request.key)?.post?.(request) ?? Promise.resolve(null),
    submitTemplate: (request) => of(request.key)?.submitTemplate?.(request) ?? Promise.resolve({ ok: false as const, reason: 'No provider takes templates for this Channel here.' }),
    release: (key) => of(key)?.release?.(key) ?? Promise.resolve(),
    spend: (code) => relayed.spend?.(code) ?? Promise.resolve(),
    forSubAccount: (subAccountId) => channelEither(own?.forSubAccount?.(subAccountId) ?? own, relayed.forSubAccount?.(subAccountId) ?? relayed, through),
  };
}

export function channelSendEither(own: SendProvider | undefined, relayed: SendProvider, asksRelay: () => boolean): SendProvider {
  return sendThrough([own, relayed], {
    send(request, options) {
      const handle = handleOf(/^Bearer (.+)$/.exec(request.headers?.['authorization'] ?? '')?.[1]);
      if (handle !== null) return relayed.send({ ...request, headers: { ...request.headers, authorization: `Bearer ${handle}` } }, options);
      return own ? own.send(request, options) : Promise.resolve({ status: 'refused', reason: 'No provider for this Channel is set up on this server.' });
    },
    async lookup(ref, options) {
      const found = own ? await own.lookup(ref, options) : false;
      return found === false && asksRelay() ? relayed.lookup(ref) : found;
    },
  });
}

export interface TemplateForReview {
  name: string;
  language: string;
  category: 'utility' | 'marketing' | 'authentication';
  header: { kind: 'text' | 'image' | 'video' | 'document'; text?: string | undefined } | null;
  body: string;
  variables: readonly { name: string; sample?: string | undefined }[];
  buttons: readonly { kind: 'reply' | 'url' | 'phone' | 'opt-out'; text: string; value?: string | undefined }[];
  cards: readonly unknown[];
}
