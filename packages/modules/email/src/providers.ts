// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { sendSeam } from '@mados/engine';
import { RelayRefusal, RelayUncertain, defineSeam, handleOf, refusalStands, spendCode, viaRelay, type RelayConnector } from '@mados/relay';
import type { SenderAuthentication } from '@mados/shared';

export type MailboxSignIn =
  | {
      ok: true;
      address: string;
      credentialRef: string;
      direction?: { version: number; givenAt: string };
    }
  | { ok: false; reason: string };

export interface SyncedMail {
  id: string;
  folder: 'inbox' | 'sent';
  from: string;
  to: string[];
  cc?: string[];
  bcc?: string[];
  authentication?: SenderAuthentication;
  bounce?: { messageId: string; failed: { recipient: string; status: string | null; reason: string | null }[] };
  automated?: boolean;
  subject: string;
  text: string;
  html?: string | null;
  at: string;
  threadId?: string;
  messageId?: string;
  inReplyTo?: string;
  references?: string[];
  ours?: string;
}

export type MailboxChanges =
  | { ok: true; mail: SyncedMail[]; cursor: string; more?: boolean; backlog?: number }
  | { ok: false; reason: 'rate-limited' | 'revoked'; detail?: string };

export interface MailboxService {
  signIn(
    provider: 'gmail' | 'outlook' | 'imap',
    credentials: { code: string; state?: string | undefined } | { host: string; port: number; username: string; password: string; smtpHost?: string | undefined; smtpPort?: number | undefined },
    place?: { accountId: string; subAccountId: string | null; userId?: string | undefined },
  ): Promise<MailboxSignIn>;
  signInLink?(provider: 'gmail' | 'outlook', place: { accountId: string; subAccountId: string | null; userId: string }, origin: string | null): Promise<{ url: string; sendOnly: boolean; clientId?: string | null; appName?: string | null } | null>;
  authorizeUrl?(provider: 'gmail' | 'outlook', input: { state: string; redirectUri: string }): string | null;
  oauthClientId?(provider: 'gmail' | 'outlook'): string | null;
  oauthAppName?(provider: 'gmail' | 'outlook'): string | null;
  release?(credentialRef: string): Promise<void>;
  sendOnly?(credentialRef: string): boolean;
  name?: string;
  signingSecret?(credentialRef: string): string;
  changes?(credentialRef: string, cursor: string | null): Promise<MailboxChanges>;
  reconcile?(): Promise<void>;
  backlog?(credentialRef: string): number;
}

export interface ValidationAnswer {
  address: string;
  result: 'valid' | 'invalid' | 'risky' | 'unknown';
  reason: string | null;
}

export interface EmailZones {
  zone: string;
  neutralDomain: string;
  neutralReplyDomain: string;
  spfInclude: string;
  linkOrigin: string;
  inboundHost?: string | undefined;
}

export type ProviderDomain = { ready: true } | { ready: false; reason: string; unreachable?: boolean };

export interface SendingProvider {
  name: string;
  signingSecret(ref: string): string;
  from?: string;
  domain?(domain: string, place: { accountId: string; subAccountId: string }): Promise<ProviderDomain>;
}

export const SENDING_SEAM = defineSeam<SendingProvider>('email.sending', ['domain']);

export interface RelaySendingOptions {
  name?: string;
  signingSecret: (ref: string) => string;
  domain?: boolean;
}

export function relaySending(connector: RelayConnector, options: RelaySendingOptions): SendingProvider {
  const relayed = connector.seam(SENDING_SEAM, { subAccount: (_method, args) => (args[1] as { subAccountId?: string } | undefined)?.subAccountId });
  const unreachable = (domain: string): ProviderDomain => ({ ready: false, reason: `Our sending provider could not be reached to set ${domain} up: run the check again shortly.`, unreachable: true });
  return {
    name: options.name ?? 'ses',
    signingSecret: options.signingSecret,
    ...(options.domain === false
      ? {}
      : {
          async domain(domain, place): Promise<ProviderDomain> {
            try {
              return (await relayed.domain?.(domain, place)) ?? unreachable(domain);
            } catch (error) {
              if (error instanceof RelayRefusal) return { ready: false, reason: error.message };
              if (error instanceof RelayUncertain) return unreachable(domain);
              throw error;
            }
          },
        }),
  };
}

export const GMAIL_SEND_NETWORK = 'mail.gmail-send';

export interface RelayMailboxOptions {
  own: MailboxService | null;
  through(): boolean;
  state(place: { accountId: string; subAccountId: string }, origin: string | null, userId: string, provider?: 'gmail' | 'outlook'): string;
  checkState(state: string, place: { accountId: string; subAccountId: string }, userId: string, provider?: 'gmail' | 'outlook'): boolean;
  redirectUri: string;
  redirectUriOf?(provider: 'gmail' | 'outlook'): string;
  start(input: { network: string; subAccountId: string; returnTo: string; state: string; user?: string }): Promise<{ url: string }>;
  finish(code: string, state: string): Promise<{ handle: string; accounts: { ref: string; name: string }[]; direction: { version: number; givenAt: string } }>;
  disconnect(handle: string): Promise<unknown>;
}

export function relayMailboxes(options: RelayMailboxOptions): MailboxService {
  const { own } = options;
  return {
    ...(own?.name === undefined ? {} : { name: own.name }),
    ...(own?.signingSecret ? { signingSecret: own.signingSecret.bind(own) } : {}),
    ...(own?.changes ? { changes: own.changes.bind(own) } : {}),
    ...(own?.reconcile ? { reconcile: own.reconcile.bind(own) } : {}),
    ...(own?.backlog ? { backlog: own.backlog.bind(own) } : {}),
    async signInLink(provider, place, origin) {
      if (provider !== 'gmail' || !options.through()) {
        if (place.subAccountId === null || !own?.authorizeUrl) return (await own?.signInLink?.(provider, place, origin)) ?? null;
        const state = options.state({ accountId: place.accountId, subAccountId: place.subAccountId }, origin, place.userId, provider);
        const url = own.authorizeUrl(provider, { state, redirectUri: options.redirectUriOf?.(provider) ?? options.redirectUri });
        return url === null ? null : { url, sendOnly: false, clientId: own.oauthClientId?.(provider) ?? null, appName: own.oauthAppName?.(provider) ?? null };
      }
      if (place.subAccountId === null) return null;
      const at = { accountId: place.accountId, subAccountId: place.subAccountId };
      const state = options.state(at, origin, place.userId);
      const { url } = await options.start({ network: GMAIL_SEND_NETWORK, subAccountId: at.subAccountId, returnTo: options.redirectUri, state, user: place.userId });
      const link = new URL(url);
      link.searchParams.set('state', state);
      link.searchParams.set('redirect_uri', options.redirectUri);
      return { url: link.toString(), sendOnly: true };
    },
    async signIn(provider, credentials, place) {
      if (provider !== 'gmail' || !('code' in credentials) || !options.through()) {
        if (!own) return { ok: false, reason: 'mailbox sign-in is not set up on this server.' };
        if (provider !== 'imap' && 'code' in credentials && own.authorizeUrl) {
          const at = place?.subAccountId === null || place?.subAccountId === undefined || place.userId === undefined ? null : { accountId: place.accountId, subAccountId: place.subAccountId, userId: place.userId };
          if (at === null) return { ok: false, reason: 'a mailbox is connected by a User in a Sub-account.' };
          if (credentials.state === undefined || !options.checkState(credentials.state, { accountId: at.accountId, subAccountId: at.subAccountId }, at.userId, provider)) return { ok: false, reason: "the sign-in's state is missing, expired or not from this sign-in; start connecting again from its link." };
        }
        return own.signIn(provider, credentials, place);
      }
      const { subAccountId, userId } = place ?? { subAccountId: null, userId: undefined };
      if (place === undefined || subAccountId === null || userId === undefined) return { ok: false, reason: 'a mailbox is connected by a User in a Sub-account.' };
      if (credentials.state === undefined || !options.checkState(credentials.state, { accountId: place.accountId, subAccountId }, userId)) {
        await spendCode((code, state) => options.finish(code, state), credentials.code);
        return { ok: false, reason: "the sign-in's state is missing, expired or not from this sign-in; start connecting again from its link." };
      }
      try {
        const signed = await options.finish(credentials.code, credentials.state);
        const address = signed.accounts[0]?.ref;
        if (address === undefined) return { ok: false, reason: 'the sign-in gave no mailbox.' };
        return { ok: true, address, credentialRef: viaRelay(signed.handle), direction: signed.direction };
      } catch (error) {
        return { ok: false, reason: error instanceof RelayUncertain ? 'the relay did not answer, so nothing was connected; try again.' : error instanceof Error ? error.message : String(error) };
      }
    },
    sendOnly: (ref) => handleOf(ref) !== null || (own?.sendOnly?.(ref) ?? false),
    async release(ref) {
      const handle = handleOf(ref);
      if (handle === null) return own?.release?.(ref);
      try {
        await options.disconnect(handle);
      } catch (error) {
        if (!refusalStands(error)) throw error;
      }
    },
  };
}

export const MAILBOX_SEND_SEAM = sendSeam('mailbox', {
  network: GMAIL_SEND_NETWORK,
  free: ['lookup'],
  of: (method, args) => {
    const account = method === 'send' ? (args[0] as { account?: unknown } | undefined)?.account : undefined;
    return typeof account === 'string' ? [account] : [];
  },
  put: (method, args, kept) => {
    const sent = args[0] as { account?: unknown } | undefined;
    return method === 'send' && typeof sent?.account === 'string' ? [{ ...sent, account: kept(sent.account) }, ...args.slice(1)] : [...args];
  },
});
