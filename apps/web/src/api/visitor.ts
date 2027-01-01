// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { LINK_GONE, SIGNED_OUT } from '@mados/shared';
import { hearPageLanguage } from '../i18n/page-language.ts';
import { tellOfCrash } from '../shell/stale-build.tsx';
import { devSignInAvailable } from './dev-sign-in.ts';
import { READ_TOOLS } from './reads.generated.ts';
import type { ToolInput, ToolName, ToolOutput } from './tools.generated.ts';
import { errorOf, mayHaveGone, newOperationId, readParts, readToolResponse, ToolCallError, transportError, underOneId } from './tools.ts';

const VISITOR_SESSION = 'visitor-session';
const AGAIN_MS = 1_000;
const QUIET_TRIES = 2;
const RUNNING_TRIES = 20;

export interface LostCall {
  write: boolean;
  again: (() => void) | null;
}

let lost: readonly LostCall[] = [];
const watching = new Set<() => void>();

function swapLost(from: LostCall | null, to: LostCall | null): void {
  lost = [...lost.filter((call) => call !== from), ...(to ? [to] : [])];
  for (const tell of watching) tell();
}

export const lostCalls = {
  now: () => lost,
  watch: (tell: () => void) => {
    watching.add(tell);
    return () => void watching.delete(tell);
  },
};

async function untilAnswered<T>(write: boolean, ask: () => Promise<T>): Promise<T> {
  let shown: LostCall | null = null;
  try {
    for (let tries = 1; ; tries += 1) {
      try {
        return await ask();
      } catch (error) {
        const code = error instanceof ToolCallError && mayHaveGone(error) ? error.code : null;
        const running = code === 'operation_in_progress' && tries <= RUNNING_TRIES;
        if (code !== 'network' && !running) throw error;
        if (running || tries <= QUIET_TRIES) {
          await new Promise((after) => window.setTimeout(after, AGAIN_MS));
          continue;
        }
      }
      const waiting: LostCall = { write, again: null };
      const pressed = new Promise<void>((resolve) => {
        waiting.again = resolve;
        window.addEventListener('online', () => resolve(), { once: true });
      });
      swapLost(shown, waiting);
      await pressed;
      shown = { write, again: null };
      swapLost(waiting, shown);
    }
  } finally {
    if (shown) swapLost(shown, null);
  }
}

export interface VisitorClient {
  call<N extends ToolName>(name: N, input: ToolInput<N>, operationId?: string, turnstileResponse?: string): Promise<ToolOutput<N>>;
  callNamed<T>(name: string, input: object, operationId?: string): Promise<T>;
  tell<N extends ToolName>(name: N, input: ToolInput<N>): void;
}

export function visitorClient(host: string | null, keptAs?: string, waits = false): VisitorClient {
  let session: string | null = keptAs === undefined ? null : readKept(keptAs);
  const asked = <T>(name: string, input: object, operationId?: string, turnstileResponse?: string): Promise<T> => {
    const ask = () => sent<T>(name, input, operationId, turnstileResponse);
    return waits ? untilAnswered(!READ_TOOLS.has(name), ask) : ask();
  };
  const named = <T>(name: string, input: object, operationId?: string, turnstileResponse?: string): Promise<T> =>
    READ_TOOLS.has(name) || operationId !== undefined ? asked<T>(name, input, operationId, turnstileResponse) : underOneId([host, keptAs], name, input, (id) => asked<T>(name, input, id, turnstileResponse));
  const sent = async <T>(name: string, input: object, operationId?: string, turnstileResponse?: string): Promise<T> => {
    const read = READ_TOOLS.has(name);
    const path = `/api/${name.split('.').join('/')}`;
    const headers: Record<string, string> = { accept: 'application/json' };
    if (host) headers['x-forwarded-host'] = host;
    if (session) headers[VISITOR_SESSION] = session;
    const { query, body: posted } = read ? readParts(input) : { query: '', body: JSON.stringify(input) };
    if (posted !== null) headers['content-type'] = 'application/json';
    if (!read) {
      if (turnstileResponse) headers['Turnstile-Response'] = turnstileResponse;
      if (operationId) headers['operation-id'] = operationId;
    }
    let response: Response;
    try {
      response = await fetch(query ? `${path}?${query}` : path, posted === null ? { headers } : { method: 'POST', headers, body: posted });
    } catch (error) {
      throw transportError(read, error);
    }
    if (session === null) {
      session = response.headers.get(VISITOR_SESSION);
      if (session !== null && keptAs !== undefined) keep(keptAs, session);
    }
    await hearPageLanguage(response);
    const body = await readToolResponse<T>(response, read);
    if (body.error) throw new ToolCallError(body.error.code === 'unauthenticated' && body.error.message === SIGNED_OUT ? { ...body.error, message: LINK_GONE } : body.error);
    return body.data as T;
  };
  return {
    call<N extends ToolName>(name: N, input: ToolInput<N>, operationId?: string, turnstileResponse?: string) {
      return named<ToolOutput<N>>(name, input, operationId, turnstileResponse);
    },
    callNamed: named,
    tell(name, input) {
      void sent(name, input, newOperationId()).catch(() => undefined);
    },
  };
}

export function cameFrom(): { page: string; referrer?: string } {
  const asked = new URLSearchParams(window.location.search);
  const referrer = asked.get('by') ?? document.referrer;
  return { page: (asked.get('from') ?? window.location.href).slice(0, 2000), ...(referrer ? { referrer: referrer.slice(0, 2000) } : {}) };
}

export async function creditReferral(client: VisitorClient, email: string | undefined): Promise<void> {
  const ref = new URLSearchParams(window.location.search).get('ref');
  if (!email) return;
  if (window.parent !== window && document.referrer) window.parent.postMessage({ type: 'ps-person', person: { email } }, new URL(document.referrer).origin);
  if (!ref) return;
  const credit = () => client.call('affiliates.referrals.record', { ref, email });
  await credit()
    .catch(credit)
    .catch((error: unknown) => {
      if (!['invalid_input', 'not_found', 'unauthenticated'].includes(errorOf(error).code)) tellOfCrash(error, false);
    });
}

function readKept(key: string): string | null {
  try {
    return window.sessionStorage.getItem(key);
  } catch {
    return null;
  }
}

function keep(key: string, session: string): void {
  try {
    window.sessionStorage.setItem(key, session);
  } catch {
  }
}

export type LinkLookup<T> = { client: VisitorClient; data: T; error: null } | { client: VisitorClient; data: null; error: ToolCallError };

export async function visitorForLink<T>(first: (client: VisitorClient) => Promise<T>): Promise<LinkLookup<T>> {
  const hosts = devSignInAvailable ? await seededBrandHosts() : [];
  let missing: LinkLookup<T> | null = null;
  for (const host of hosts.length ? hosts : [null]) {
    const client = visitorClient(host, undefined, true);
    try {
      return { client, data: await first(client), error: null };
    } catch (caught) {
      const error = errorOf(caught);
      if (error.code !== 'not_found') return { client, data: null, error };
      missing ??= { client, data: null, error };
    }
  }
  return missing ?? { client: visitorClient(null, undefined, true), data: null, error: new ToolCallError({ code: 'not_found', message: 'Not found.' }) };
}

async function seededBrandHosts(): Promise<string[]> {
  try {
    const world = (await (await fetch('/__dev/sign-in/world')).json()) as { brands?: { host: string }[] };
    return (world.brands ?? []).map((b) => b.host);
  } catch {
    return [];
  }
}
