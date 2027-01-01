// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { localDemo, renewDevSession } from './dev-sign-in.ts';
import { readSession, sameSessionUser, subAccountRef, writeSession, type Refresh, type Session, type SubAccountRef } from './session.ts';
import { ToolCallError, transportError, type ErrorBody } from './tools.ts';
import { visitorClient } from './visitor.ts';

export const CALLBACK_PATH = '/sign-in/callback';

const PENDING_KEY = 'madops.sign-in.pending';
const SCOPE = 'openid offline_access';

export interface SignInInfo {
  issuer: string;
  outside?: { social: ('google' | 'microsoft' | 'apple')[]; companies: { id: string; issuerHost: string }[] };
  passkeyOnly?: boolean;
  publicSignup?: boolean;
  signBack?: { host: string; providers: ('google' | 'apple')[] } | null;
  connectHost?: string | null;
  authorizationEndpoint: string;
  tokenEndpoint: string;
  clients: { web: string | null; cli: string | null; portal: string | null };
}

export interface PortalReturn {
  slug: string;
  page: string;
}

interface Pending {
  verifier: string;
  state: string;
  next: string | null;
  tokenEndpoint: string;
  clientId: string;
  redirectUri: string;
  portal: PortalReturn | null;
}

function base64url(bytes: Uint8Array): string {
  let text = '';
  for (const byte of bytes) text += String.fromCharCode(byte);
  return btoa(text).replaceAll('+', '-').replaceAll('/', '_').replace(/=+$/, '');
}

function randomText(bytes: number): string {
  const buffer = new Uint8Array(bytes);
  crypto.getRandomValues(buffer);
  return base64url(buffer);
}

async function challengeOf(verifier: string): Promise<string> {
  return base64url(new Uint8Array(await crypto.subtle.digest('SHA-256', new TextEncoder().encode(verifier))));
}

export function safeNext(next: string | null | undefined, origin: string = window.location.origin): string | null {
  if (typeof next !== 'string' || !next.startsWith('/') || [...next].some((c) => c <= '\u001f' || c === '\u007f' || c === '\\')) return null;
  let url: URL;
  try {
    url = new URL(next, origin);
  } catch {
    return null;
  }
  if (url.origin !== new URL(origin).origin) return null;
  const path = `${url.pathname}${url.search}${url.hash}`;
  return path.startsWith('//') || path.startsWith('/sign-in') ? null : path;
}

export async function signInInfo(client: 'web' | 'portal' = 'web'): Promise<SignInInfo | null> {
  const info = await readSignInInfo();
  return info === null || (info.clients[client] ?? null) === null ? null : info;
}

let signInRead: Promise<SignInInfo | null> | null = null;

export function readSignInInfo(): Promise<SignInInfo | null> {
  if (localDemo) return Promise.resolve(null);
  signInRead ??= visitorClient(null, undefined, true)
    .call('auth.sign-in.get', {})
    .catch(() => {
      signInRead = null;
      return null;
    });
  return signInRead;
}

export async function startSignIn(info: SignInInfo, next: string | null, portal: PortalReturn | null = null, open?: (path: string) => void): Promise<void> {
  const clientId = portal === null ? info.clients.web : (info.clients.portal ?? null);
  if (clientId === null) throw new Error(portal === null ? 'This host has no web client.' : 'This host has no portal client.');
  const pending: Pending = {
    verifier: randomText(48),
    state: randomText(16),
    next: portal === null ? safeNext(next) : portalNext(portal.slug, next),
    tokenEndpoint: info.tokenEndpoint,
    clientId,
    redirectUri: `${window.location.origin}${CALLBACK_PATH}`,
    portal,
  };
  window.sessionStorage.setItem(PENDING_KEY, JSON.stringify(pending));
  const url = new URL(info.authorizationEndpoint);
  url.search = new URLSearchParams({
    client_id: clientId,
    redirect_uri: pending.redirectUri,
    response_type: 'code',
    scope: SCOPE,
    code_challenge: await challengeOf(pending.verifier),
    code_challenge_method: 'S256',
    state: pending.state,
  }).toString();
  if (open !== undefined && url.origin === window.location.origin) {
    try {
      const answer = await fetch(url, { headers: { accept: 'text/html' } });
      const landed = new URL(answer.url);
      if (answer.ok && landed.origin === window.location.origin && landed.pathname === '/sign-in' && landed.searchParams.has('authRequest')) {
        open(`${landed.pathname}${landed.search}`);
        return;
      }
    } catch {
    }
  }
  window.location.assign(url.toString());
}

function portalNext(slug: string, next: string | null): string | null {
  const path = safeNext(next);
  return path !== null && (path === `/portal/${slug}` || path.startsWith(`/portal/${slug}/`) || path.startsWith(`/portal/${slug}?`)) ? path : null;
}

function portalOf(value: unknown): PortalReturn | null {
  if (typeof value !== 'object' || value === null) return null;
  const v = value as Record<string, unknown>;
  return typeof v['slug'] === 'string' && v['slug'] !== '' && typeof v['page'] === 'string' ? { slug: v['slug'], page: v['page'] } : null;
}

function readPending(peek = false): Pending | null {
  try {
    const saved = window.sessionStorage.getItem(PENDING_KEY);
    if (!peek) window.sessionStorage.removeItem(PENDING_KEY);
    const value = (saved ? JSON.parse(saved) : null) as Partial<Pending> | null;
    if (!value || typeof value.verifier !== 'string' || typeof value.state !== 'string' || typeof value.tokenEndpoint !== 'string' || typeof value.clientId !== 'string' || typeof value.redirectUri !== 'string') return null;
    return {
      verifier: value.verifier,
      state: value.state,
      next: typeof value.next === 'string' ? value.next : null,
      tokenEndpoint: value.tokenEndpoint,
      clientId: value.clientId,
      redirectUri: value.redirectUri,
      portal: portalOf(value.portal),
    };
  } catch {
    return null;
  }
}

const HANDOVER_KEY = 'madops.sign-in.handover';
const CONNECT_KEY = 'madops.sign-in.connect';
const PAGE_KEY = 'madops.sign-in.page';

export function keepConnect(fresh: boolean): void {
  const id = new URLSearchParams(window.location.search).get('connect');
  try {
    if (id === null || !/^[A-Za-z0-9_-]{32}$/.test(id)) {
      if (fresh) window.sessionStorage.removeItem(CONNECT_KEY);
      return;
    }
    window.sessionStorage.setItem(CONNECT_KEY, `${id} ${Date.now()}`);
  } catch {
  }
}

function stillKept(key: string): string | null {
  let kept: string | null = null;
  try {
    kept = window.sessionStorage.getItem(key);
  } catch {
  }
  const cut = (kept ?? '').lastIndexOf(' ');
  const [value, at] = [(kept ?? '').slice(0, Math.max(cut, 0)), (kept ?? '').slice(cut + 1)];
  return value && Date.now() - Number(at) <= 30 * 60_000 ? value : null;
}

export const pendingConnect = (): string | null => stillKept(CONNECT_KEY);

export function keepPage(page: string): void {
  try {
    window.sessionStorage.setItem(PAGE_KEY, `${page} ${Date.now()}`);
  } catch {
  }
}

export const keptPage = (): string | null => stillKept(PAGE_KEY);

export const takingOver = (): boolean => (stillKept(PAGE_KEY) ?? '').startsWith('/handover');

export function forgetPage(): void {
  try {
    window.sessionStorage.removeItem(PAGE_KEY);
  } catch {
  }
}

export function withKept(next: string): string {
  const url = new URL(next);
  for (const [name, key] of [['connect', CONNECT_KEY], ['next', PAGE_KEY]] as const) {
    const value = stillKept(key);
    if (value !== null) url.searchParams.set(name, value);
    try {
      window.sessionStorage.removeItem(key);
    } catch {
    }
  }
  return url.href;
}

export function keepNext(fresh: boolean): void {
  const next = safeNext(new URLSearchParams(window.location.search).get('next'));
  if (next !== null) keepPage(next);
  else if (fresh && !takingOver()) forgetPage();
}

export function keepHandover(code: string): void {
  try {
    window.sessionStorage.setItem(HANDOVER_KEY, code);
  } catch {
  }
}

export function takeHandover(): string | null {
  try {
    const code = window.sessionStorage.getItem(HANDOVER_KEY);
    window.sessionStorage.removeItem(HANDOVER_KEY);
    return code;
  } catch {
    return null;
  }
}

export function pendingPortal(): PortalReturn | null {
  return readPending(true)?.portal ?? null;
}

export function portalRequestPage(authRequest: string): string | null {
  const portal = pendingPortal();
  if (portal === null) return null;
  const page = portal.page.replace(/^\/+/, '') || 'sign-in';
  return `/portal/${encodeURIComponent(portal.slug)}/${page}${page.includes('?') ? '&' : '?'}${new URLSearchParams({ authRequest }).toString()}`;
}

interface TokenAnswer {
  access_token?: string;
  refresh_token?: string;
  error?: string;
  error_description?: string;
}

export class SignInError extends Error {
  readonly reason: 'stale' | 'refused' | 'no-user';
  readonly detail: string | null;

  constructor(reason: 'stale' | 'refused' | 'no-user', detail: string | null = null) {
    super(detail ?? reason);
    this.name = 'SignInError';
    this.reason = reason;
    this.detail = detail;
  }
}

async function tokenRequest(endpoint: string, form: Record<string, string>): Promise<TokenAnswer> {
  const response = await fetch(endpoint, { method: 'POST', headers: { 'content-type': 'application/x-www-form-urlencoded', accept: 'application/json' }, body: new URLSearchParams(form).toString() });
  try {
    return (await response.json()) as TokenAnswer;
  } catch (cause) {
    throw transportError(true, new Error(`Invalid sign-in response (HTTP ${response.status})`, { cause }));
  }
}

interface SessionGet {
  user: { id: string; name: string } | null;
  subAccounts: SubAccountRef[];
}

interface OperatorsList {
  me: string | null;
  operators: { id: string; email: string; name: string }[];
}

async function operatorOf(token: string, host: string, refresh: Refresh | undefined): Promise<Session | null> {
  const response = await fetch(`${window.location.origin}/api/operators/list`, { headers: { accept: 'application/json', authorization: `Bearer ${token}`, 'x-forwarded-host': host } });
  const body = (await response.json().catch(() => ({}))) as { data?: OperatorsList };
  const me = body.data?.operators.find((o) => o.id === body.data?.me);
  if (!response.ok || me === undefined) return null;
  return { token, host, userId: me.id, userName: me.name || me.email, subAccounts: [], via: 'oidc', operator: true, ...(refresh === undefined ? {} : { refresh }) };
}

async function sessionOf(token: string, refresh: Refresh | undefined): Promise<Session> {
  const host = window.location.host;
  const response = await fetch(`${window.location.origin}/api/session/get`, { headers: { accept: 'application/json', authorization: `Bearer ${token}`, 'x-forwarded-host': host } });
  const body = (await response.json().catch(() => ({}))) as { data?: SessionGet; error?: ErrorBody };
  if (body.error?.code === 'forbidden') {
    const operator = await operatorOf(token, host, refresh);
    if (operator !== null) return operator;
  }
  if (body.error) throw new ToolCallError(body.error);
  const user = body.data?.user;
  if (!user) throw new SignInError('no-user');
  return {
    token,
    host,
    userId: user.id,
    userName: user.name,
    subAccounts: (body.data?.subAccounts ?? []).map(subAccountRef),
    via: 'oidc',
    ...(refresh === undefined ? {} : { refresh }),
  };
}

interface MemberHome {
  member: { contactId: string; name: string | null };
}

async function memberOf(token: string, refresh: Refresh | undefined): Promise<Session> {
  const host = window.location.host;
  const response = await fetch(`${window.location.origin}/api/memberships/portal/home`, { headers: { accept: 'application/json', authorization: `Bearer ${token}`, 'x-forwarded-host': host } });
  const body = (await response.json().catch(() => ({}))) as { data?: MemberHome; error?: ErrorBody };
  if (body.error) throw new ToolCallError(body.error);
  const member = body.data?.member;
  if (!member) throw new SignInError('no-user');
  return { token, host, userId: member.contactId, userName: member.name ?? '', subAccounts: [], via: 'oidc', ...(refresh === undefined ? {} : { refresh }) };
}

export async function finishSignIn(params: URLSearchParams): Promise<{ session: Session; next: string | null; portal: string | null }> {
  const pending = readPending();
  const problem = params.get('error');
  if (problem !== null) throw new SignInError('refused', params.get('error_description') ?? problem);
  const code = params.get('code');
  if (pending === null || code === null || params.get('state') !== pending.state) throw new SignInError('stale');
  const answer = await tokenRequest(pending.tokenEndpoint, {
    grant_type: 'authorization_code',
    code,
    redirect_uri: pending.redirectUri,
    client_id: pending.clientId,
    code_verifier: pending.verifier,
  });
  if (typeof answer.access_token !== 'string') throw new SignInError('refused', answer.error_description ?? answer.error ?? null);
  const refresh = typeof answer.refresh_token === 'string' ? { token: answer.refresh_token, endpoint: pending.tokenEndpoint, clientId: pending.clientId } : undefined;
  if (pending.portal !== null) return { session: await memberOf(answer.access_token, refresh), next: pending.next, portal: pending.portal.slug };
  return { session: await sessionOf(answer.access_token, refresh), next: pending.next, portal: null };
}

const RENEW_LOCK = 'madops.session.renew';
const RENEW_WAITS_MS = [1_000, 2_000, 4_000, 8_000];

export interface SessionStore {
  read: () => Session | null;
  write: (session: Session) => Session | null;
}

const STAFF: SessionStore = { read: readSession, write: writeSession };

export function renewSession(session: Session, store: SessionStore = STAFF): Promise<Session | null> {
  if (session.via === 'dev') return store === STAFF ? renewDevSession(session).then((next) => keepRenewal(store, session, next)) : Promise.resolve(null);
  const running = renewing.get(session.token);
  if (running) return running;
  const asked = Date.now();
  const renewal = (typeof navigator.locks === 'undefined' ? renewHeld(store, session, asked) : navigator.locks.request(RENEW_LOCK, () => renewHeld(store, session, asked))).finally(() => renewing.delete(session.token));
  renewing.set(session.token, renewal);
  return renewal;
}

const renewing = new Map<string, Promise<Session | null>>();

const RENEW_FAILED = 'madops.session.renew-failed';
const tail = (token: string) => token.slice(-16);
function failedBefore(token: string, asked: number): boolean {
  try {
    const failed = JSON.parse(localStorage.getItem(RENEW_FAILED) ?? 'null') as { token?: unknown; at?: unknown } | null;
    return failed?.token === tail(token) && typeof failed.at === 'number' && asked <= failed.at;
  } catch {
    return false;
  }
}
function markFailed(token: string): void {
  try {
    localStorage.setItem(RENEW_FAILED, JSON.stringify({ token: tail(token), at: Date.now() }));
  } catch {
  }
}

function keepRenewal(store: SessionStore, previous: Session, renewed: Session | null, newRefresh = false): Session | null {
  const current = store.read();
  if (!sameSessionUser(current, previous)) return null;
  if (current.token === previous.token) return renewed === null ? null : store.write(renewed);
  if (renewed?.refresh === undefined || !newRefresh) return current;
  return store.write({ ...current, token: renewed.token, refresh: renewed.refresh });
}

async function renewHeld(store: SessionStore, session: Session, asked: number): Promise<Session | null> {
  const saved = store.read();
  if (!sameSessionUser(saved, session)) return null;
  if (saved.token !== session.token) return saved;
  if (failedBefore(saved.token, asked)) throw new Error('The sign-in service did not answer; the session is kept.');
  const refresh = saved.refresh;
  if (refresh === undefined) return null;
  for (let attempt = 0; ; attempt++) {
    let status = 0;
    let answer: TokenAnswer = {};
    try {
      const response = await fetch(refresh.endpoint, {
        method: 'POST',
        headers: { 'content-type': 'application/x-www-form-urlencoded', accept: 'application/json' },
        body: new URLSearchParams({ grant_type: 'refresh_token', refresh_token: refresh.token, client_id: refresh.clientId }).toString(),
      });
      status = response.status;
      answer = (await response.json().catch(() => ({}))) as TokenAnswer;
    } catch {
    }
    if (typeof answer.access_token === 'string') {
      const renewed: Session = { ...saved, token: answer.access_token, refresh: { ...refresh, token: answer.refresh_token ?? refresh.token } };
      return keepRenewal(store, saved, renewed, typeof answer.refresh_token === 'string');
    }
    if (status === 400 || status === 401) return null;
    const wait = RENEW_WAITS_MS[attempt];
    if (wait === undefined) {
      markFailed(saved.token);
      throw new Error(`The sign-in service did not answer (${status === 0 ? 'no answer' : status}); the session is kept.`);
    }
    await new Promise((resolve) => setTimeout(resolve, wait));
  }
}

export function endSession(session: Session): void {
  const refresh = session.refresh;
  if (refresh === undefined) return;
  const endpoint = refresh.endpoint.replace(/\/token$/, '/revoke');
  void fetch(endpoint, {
    method: 'POST',
    keepalive: true,
    headers: { 'content-type': 'application/x-www-form-urlencoded' },
    body: new URLSearchParams({ token: refresh.token, token_type_hint: 'refresh_token', client_id: refresh.clientId }).toString(),
  }).catch(() => undefined);
}
