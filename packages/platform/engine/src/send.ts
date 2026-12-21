// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { FILES_SEAM, RelayRefusal, RelayUncertain, defineSeam, refusalPasses, relaySignIn, type RelayConnector, type Seam, type SeamHandles } from '@mados/relay';

export interface SendRequest {
  ref: string;
  channel: string;
  to: string;
  subject?: string;
  body: string;
  purpose: string;
  from?: string;
  account?: string;
  subAccountId?: string;
  html?: string;
  fromName?: string;
  cc?: readonly string[];
  bcc?: readonly string[];
  replyTo?: string;
  headers?: Readonly<Record<string, string>>;
  media?: readonly { fileName: string; contentType: string; contentBase64: string; url?: string }[];
  template?: { name: string; language?: string; variables: Readonly<Record<string, string>> };
  tag?: string;
  reply?: 'public' | 'private';
  answers?: { providerId: string; threadId?: string; messageId?: string; references?: readonly string[] };
  tracking?: { opens: boolean; clicks: boolean };
}

export type SendResult =
  | { status: 'sent'; providerId?: string; recipient?: string }
  | { status: 'refused'; reason: string; code?: string }
  | { status: 'uncertain' }
  | { status: 'not_written' }
  | { status: 'throttled'; retryAfterSeconds?: number }
  | { status: 'unavailable'; retryAfterSeconds?: number; reason?: string };

export interface SendOptions {
  timeoutMs: number;
  mayWrite: () => boolean;
}

export type LookupResult = { providerId: string } | { unknown: true } | boolean | null;

export interface LookupOptions {
  attemptAt: number;
}

export function failedAfterWrite(failure: { status?: number | undefined; graphCode?: number | undefined; cut?: boolean | undefined }): boolean {
  if (failure.cut === true) return true;
  if (failure.graphCode === 1 || failure.graphCode === 2) return true;
  return failure.status !== undefined && failure.status >= 500;
}

export interface SendProvider {
  retryWithoutReceipt?: boolean | undefined;
  send(request: SendRequest, options: SendOptions): Promise<SendResult>;
  lookup(ref: string, options?: LookupOptions): Promise<LookupResult>;
  readonly timeoutMs?: number | undefined;
}

type Declared = Pick<SendProvider, 'timeoutMs' | 'retryWithoutReceipt'>;

export interface ThroughOptions {
  send: SendProvider['send'];
  lookup: SendProvider['lookup'];
  timeoutMs?: number;
  retryWithoutReceipt?: boolean;
}

export function sendThrough(inner: readonly (Declared | undefined | (() => Declared | undefined))[], own: ThroughOptions): SendProvider {
  const parts = (): Declared[] => inner.map((p) => (typeof p === 'function' ? p() : p)).filter((p): p is Declared => p !== undefined);
  return {
    get timeoutMs(): number | undefined {
      let longest = own.timeoutMs ?? 0;
      for (const p of parts()) longest = Math.max(longest, p.timeoutMs ?? 0);
      return longest > 0 ? longest : undefined;
    },
    get retryWithoutReceipt(): boolean | undefined {
      const all = parts();
      if (own.retryWithoutReceipt === false || all.some((p) => p.retryWithoutReceipt === false)) return false;
      return all.length > 0 && all.every((p) => p.retryWithoutReceipt === true) ? true : undefined;
    },
    send: own.send,
    lookup: own.lookup,
  };
}

export function sendHandles(network: SeamHandles['network'], keyOf: (kept: string, request: SendRequest) => string = (kept) => kept): SeamHandles {
  const bearer = (args: readonly unknown[]): string | undefined => /^Bearer (.+)$/.exec(((args[0] ?? {}) as SendRequest).headers?.['authorization'] ?? '')?.[1];
  return {
    network,
    free: ['lookup'],
    account: (method, args) => (method === 'send' ? ((args[0] ?? {}) as SendRequest).account : undefined),
    of(method, args) {
      const key = method === 'send' ? bearer(args) : undefined;
      return key === undefined ? [] : [key];
    },
    put(method, args, kept) {
      const key = method === 'send' ? bearer(args) : undefined;
      if (key === undefined) return [...args];
      const sent = args[0] as SendRequest;
      return [{ ...sent, headers: { ...sent.headers, authorization: `Bearer ${keyOf(kept(key), sent)}` } }, ...args.slice(1)];
    },
  };
}

export function sendSeam(channel: string, handles?: SeamHandles): Seam<SendProvider> {
  return defineSeam<SendProvider>(`send.${channel}`, ['send', 'lookup'], {
    ...(handles ? { handles } : {}),
    open: (method, answer) => method === 'send' && !(answer.ok && (answer.value as SendResult | null)?.status === 'sent'),
    identity(method, args) {
      if (method !== 'send') return args;
      const { ref, channel, to, from } = args[0] as SendRequest;
      return [ref, channel, to, from ?? null];
    },
  });
}

export interface RelaySendOptions {
  stage?: (file: { fileName: string; contentType: string; contentBase64: string }, request: SendRequest) => Promise<{ id: string; url: string } | string | null>;
  timeoutMs?: number;
  retryWithoutReceipt?: boolean;
}

const RELEASE_WAIT_MS = 5_000;

export function relaySendProvider(connector: RelayConnector, channel: string, handles?: SeamHandles, options: RelaySendOptions = {}): SendProvider {
  const seam = sendSeam(channel, handles);
  const signIn = relaySignIn(connector);
  const ended = async (request: SendRequest): Promise<boolean> => {
    for (const handle of handles?.of('send', [request]) ?? []) {
      if ((await signIn.status({ handle }).then((s) => s.state, () => null)) === 'ended') return true;
    }
    return false;
  };
  const staged = async (request: SendRequest, ids: string[]): Promise<SendRequest> => {
    const { stage } = options;
    if (!stage || !request.media?.some((file) => file.contentBase64 !== '')) return request;
    const media = [];
    for (const file of request.media) {
      const at = file.contentBase64 === '' ? null : await stage(file, request);
      if (at !== null && typeof at !== 'string') ids.push(at.id);
      const url = at === null || typeof at === 'string' ? at : at.url;
      media.push(url === null ? file : { fileName: file.fileName, contentType: file.contentType, contentBase64: '', url });
    }
    return { ...request, media };
  };
  const files = connector.seam(FILES_SEAM);
  const release = async (ids: readonly string[], sent: boolean): Promise<void> => {
    if (ids.length === 0) return;
    let waitedOut = (): void => undefined;
    const waited = new Promise<void>((resolve) => {
      waitedOut = resolve;
    });
    const timer = setTimeout(() => waitedOut(), RELEASE_WAIT_MS);
    timer.unref();
    await Promise.race([Promise.allSettled(ids.map((id) => files.unstage(sent ? { id, sent } : { id }))), waited]);
    clearTimeout(timer);
  };
  const relayed = connector.seam(seam, {
    key: (method, args) => (method === 'send' ? `${seam.name}:${(args[0] as SendRequest).ref}` : undefined),
    subAccount: (method, args) => (method === 'send' ? (args[0] as SendRequest).subAccountId : undefined),
  });
  return {
    ...(options.timeoutMs === undefined ? {} : { timeoutMs: options.timeoutMs }),
    retryWithoutReceipt: options.retryWithoutReceipt ?? true,
    async send(request, sendOptions) {
      if (!sendOptions.mayWrite()) return { status: 'not_written' };
      const ids: string[] = [];
      let prepared: SendRequest;
      try {
        prepared = await staged(request, ids);
      } catch (error) {
        await release(ids, false);
        if (error instanceof RelayRefusal && !refusalPasses(error)) return { status: 'refused', reason: error.message, code: `relay_${error.status}` };
        return { status: 'unavailable', reason: error instanceof Error ? error.message : String(error) };
      }
      let result: SendResult;
      try {
        result = await relayed.send(prepared, { timeoutMs: sendOptions.timeoutMs } as SendOptions);
      } catch (error) {
        if (error instanceof RelayRefusal) {
          await release(ids, false);
          if (refusalPasses(error)) return { status: 'unavailable', reason: error.message };
          return { status: 'refused', reason: error.message, code: error.status === 403 && (await ended(prepared)) ? 'revoked' : `relay_${error.status}` };
        }
        if (error instanceof RelayUncertain) return { status: 'uncertain' };
        throw error;
      }
      if (result.status !== 'uncertain') await release(ids, result.status === 'sent');
      return result;
    },
    async lookup(ref) {
      try {
        return await relayed.lookup(ref);
      } catch (error) {
        if (error instanceof RelayRefusal || error instanceof RelayUncertain) return null;
        throw error;
      }
    },
  };
}

export function servedSendProvider(provider: SendProvider, now: () => number = Date.now): SendProvider {
  return {
    ...(provider.timeoutMs === undefined ? {} : { timeoutMs: provider.timeoutMs }),
    ...(provider.retryWithoutReceipt === undefined ? {} : { retryWithoutReceipt: provider.retryWithoutReceipt }),
    send(request, options) {
      const until = now() + options.timeoutMs;
      return provider.send(request, { timeoutMs: options.timeoutMs, mayWrite: () => now() < until });
    },
    lookup: (ref) => provider.lookup(ref),
  };
}

export const WEBHOOK_CHANNEL = 'webhook';
