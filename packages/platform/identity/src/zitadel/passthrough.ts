// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { createHash, randomBytes, timingSafeEqual } from 'node:crypto';
import { INSTANCE_HOST_HEADER, PUBLIC_HOST_HEADER, instanceDomain, startingRetry } from './client.ts';
import { decodeJwt } from 'jose';
import type { ZitadelAppClients } from './apps.ts';
import { HANDLE_PREFIX, type RefreshChain, type RefreshChains } from './chains.ts';
import { MCP_CALLBACK_PATH, MCP_REGISTER_PATH, redirectMatches, type McpClients } from './mcp-clients.ts';

const CHAIN_PATHS = new Set(['/oauth/v2/token', '/oauth/v2/revoke']);

function chainPath(pathname: string): string | null {
  const canonical = canonicalPath(pathname);
  if (canonical === null) return '/oauth/v2/token';
  return CHAIN_PATHS.has(canonical) ? canonical : null;
}

function canonicalPath(pathname: string): string | null {
  try {
    return decodeURIComponent(pathname).replace(/\/+/g, '/').replace(/\/+$/, '').toLowerCase();
  } catch {
    return null;
  }
}

const DROPPED = /^(host|forwarded|x-forwarded-.*|x-real-ip|x-zitadel-.*|x-mados-.*|connection|keep-alive|proxy-.*|te|trailer|transfer-encoding|upgrade|content-length)$/i;
const HOP = /^(connection|keep-alive|proxy-.*|te|trailer|transfer-encoding|upgrade|content-length|content-encoding)$/i;

export interface AppAudit {
  step: 'authorize' | 'token';
  host: string;
  appClientId: string;
  outcome: 'passed' | 'refused';
  reason?: string;
  grant?: string;
  status?: number;
}

export interface ReuseLine {
  host: string;
  clientId: string;
  clientKind: string;
}

export interface SignInPassThrough {
  matches(pathname: string): boolean;
  fetch(request: Request, host: string): Promise<Response>;
}

const WRONG_SECRETS = 10;
const PAUSE_MS = 10 * 60_000;
const PER_MINUTE = 120;
const REGISTRATIONS_PER_MINUTE = 20;

const sha256hex = (text: string) => createHash('sha256').update(text).digest('hex');
const sameHex = (a: string, b: string) => a.length === b.length && timingSafeEqual(Buffer.from(a), Buffer.from(b));

function oauthError(status: number, error: string, description: string, extra: Record<string, string> = {}): Response {
  return new Response(JSON.stringify({ error, error_description: description }), { status, headers: { 'content-type': 'application/json', 'cache-control': 'no-store', ...extra } });
}

export function signInPassThrough(options: {
  url: string;
  activeHost(host: string): Promise<boolean>;
  apps?: ZitadelAppClients;
  onAudit?: (line: AppAudit) => void;
  chains?: RefreshChains;
  onReuse?: (line: ReuseLine) => void;
  mcp?: McpClients;
  firstParty?(host: string, clientId: string): Promise<boolean>;
  fetch?: typeof fetch;
  timeoutMs?: number;
}): SignInPassThrough {
  const base = new URL(options.url);
  const send = startingRetry(options.fetch ?? fetch);
  const timeoutMs = options.timeoutMs ?? 15_000;
  const matches = (pathname: string) =>
    pathname === '/.well-known/openid-configuration' || pathname === '/idps/callback' || pathname.startsWith('/oauth/v2/') || pathname.startsWith('/oidc/v1/');

  const minute = new Map<string, { window: number; count: number }>();
  const wrong = new Map<string, { count: number; pausedUntil: number }>();
  const clock = () => performance.now();
  const flooded = (key: string, limit = PER_MINUTE): boolean => {
    const window = Math.floor(clock() / 60_000);
    const seen = minute.get(key);
    const count = seen && seen.window === window ? seen.count + 1 : 1;
    minute.set(key, { window, count });
    if (minute.size > 50_000) minute.clear();
    return count > limit;
  };

  async function forward(request: Request, host: string, target: URL, body: ArrayBuffer | string | null, headers?: Headers): Promise<Response> {
    const out = headers ?? new Headers();
    if (!headers) {
      request.headers.forEach((value, key) => {
        if (!DROPPED.test(key)) out.set(key, value);
      });
    }
    out.set(INSTANCE_HOST_HEADER, instanceDomain(host));
    out.set(PUBLIC_HOST_HEADER, host);
    const answer = await send(target, { method: request.method, headers: out, ...(body === null ? {} : { body }), redirect: 'manual', signal: AbortSignal.timeout(timeoutMs) });
    const back = new Headers();
    answer.headers.forEach((value, key) => {
      if (!HOP.test(key) && key !== 'set-cookie') back.set(key, value);
    });
    for (const cookie of answer.headers.getSetCookie()) back.append('set-cookie', cookie);
    return new Response(request.method === 'HEAD' ? null : await answer.arrayBuffer(), { status: answer.status, statusText: answer.statusText, headers: back });
  }

  function credentialsOf(request: Request, form: URLSearchParams): { id: string | null; secret: string | null; basic: boolean } {
    const basic = /^Basic\s+([A-Za-z0-9+/=]+)\s*$/i.exec(request.headers.get('authorization') ?? '')?.[1];
    if (!basic) return { id: form.get('client_id'), secret: form.get('client_secret'), basic: false };
    const decoded = Buffer.from(basic, 'base64').toString('utf8');
    const colon = decoded.indexOf(':');
    const part = (text: string) => {
      try {
        return decodeURIComponent(text.replace(/\+/g, ' '));
      } catch {
        return null;
      }
    };
    return colon < 0 ? { id: null, secret: null, basic: true } : { id: part(decoded.slice(0, colon)), secret: part(decoded.slice(colon + 1)), basic: true };
  }

  async function mcpAuthorize(request: Request, host: string, url: URL, mcp: McpClients): Promise<Response | null> {
    const clientId = url.searchParams.get('client_id') ?? '';
    if (!mcp.ours(clientId)) return null;
    if (flooded(`authorize ${host} ${clientId}`)) return oauthError(429, 'slow_down', 'too many requests for this client; try again in a minute', { 'retry-after': '60' });
    const client = await mcp.forSignIn(host, clientId, () => !flooded(`documents ${host}`, REGISTRATIONS_PER_MINUTE));
    if ('refused' in client) return oauthError(client.refused.status ?? 400, client.refused.error, client.refused.description, client.refused.status === 429 ? { 'retry-after': '60' } : {});
    const redirectUri = url.searchParams.get('redirect_uri') ?? '';
    if (!redirectMatches(client.redirectUris, redirectUri)) return oauthError(400, 'invalid_request', 'the redirect_uri is not one of this client\'s');
    if (url.searchParams.get('response_type') !== 'code' || !url.searchParams.get('code_challenge') || url.searchParams.get('code_challenge_method') !== 'S256') {
      return oauthError(400, 'invalid_request', 'an assistant signs in with the authorization code flow and a S256 code_challenge');
    }
    const target = new URL('/oauth/v2/authorize', base);
    url.searchParams.forEach((value, key) => {
      if (key !== 'resource') target.searchParams.append(key, value);
    });
    const fresh = client.serviceClientId === null;
    const signIn = randomBytes(18).toString('base64url');
    target.searchParams.set('client_id', await mcp.service(client));
    target.searchParams.set('redirect_uri', `https://${host}${MCP_CALLBACK_PATH}`);
    target.searchParams.set('state', mcp.seal({ signIn, host, clientId, redirectUri, state: url.searchParams.get('state') }));
    for (let attempt = 0; ; attempt++) {
      const answer = await forward(request, host, target, null);
      if (!fresh || attempt >= 10 || answer.status !== 400 || !(await answer.clone().text()).includes('App.NotFound')) {
        const location = answer.headers.get('location');
        const authRequest = location === null || !URL.canParse(location, base.href) ? null : new URL(location, base).searchParams.get('authRequest');
        const state = url.searchParams.get('state');
        await mcp.began({ id: signIn, host, clientId, redirectUri, authRequest, state: state !== null && state.length <= 2000 ? state : null });
        return answer;
      }
      await new Promise((resolve) => setTimeout(resolve, 500));
    }
  }

  async function mcpCallback(host: string, url: URL, mcp: McpClients): Promise<Response> {
    const sealed = mcp.open(url.searchParams.get('state') ?? '', host);
    if (sealed === null) return new Response('This sign-in has ended. Connect the assistant again from where you started.', { status: 400, headers: { 'content-type': 'text/plain; charset=utf-8', 'cache-control': 'no-store' } });
    const code = url.searchParams.get('code');
    if (code !== null) await mcp.landed(sealed.signIn, host, code);
    const back = new URL(sealed.redirectUri);
    for (const key of ['code', 'error', 'error_description']) {
      const value = url.searchParams.get(key);
      if (value !== null) back.searchParams.set(key, value);
    }
    if (sealed.state !== null) back.searchParams.set('state', sealed.state);
    back.searchParams.set('iss', `https://${host}`);
    return new Response(null, { status: 302, headers: { location: back.href, 'cache-control': 'no-store', 'referrer-policy': 'no-referrer' } });
  }

  async function mcpToken(request: Request, host: string, url: URL, mcp: McpClients, stored?: () => Response): Promise<Response | null> {
    const form = new URLSearchParams(await request.clone().text());
    const presented = credentialsOf(request, form);
    if (presented.id === null) return null;
    if (!mcp.ours(presented.id)) return (await mcp.standsIn(presented.id)) ? oauthError(401, 'invalid_client', 'client authentication failed') : null;
    if (flooded(`token ${host} ${presented.id}`)) return oauthError(429, 'slow_down', 'too many requests for this client; try again later', { 'retry-after': '60' });
    const client = await mcp.kept(host, presented.id);
    if (client === null || client.serviceClientId === null) return oauthError(401, 'invalid_client', 'the client is not known here; sign in again');
    const grant = form.get('grant_type') ?? '';
    if (grant === 'authorization_code') {
      if (!form.get('code_verifier')) return oauthError(400, 'invalid_grant', 'the code_verifier is missing');
      const redeemed = await mcp.redeem({ host, clientId: client.clientId, redirectUri: form.get('redirect_uri') ?? '', code: form.get('code') ?? '' });
      if (!redeemed) return oauthError(400, 'invalid_grant', 'the code was not given to this client at this redirect_uri, or is used or old; sign in again');
      form.set('redirect_uri', `https://${host}${MCP_CALLBACK_PATH}`);
    } else if (grant !== 'refresh_token') return oauthError(400, 'unsupported_grant_type', 'authorization_code or refresh_token');
    if (stored) return stored();
    form.delete('client_secret');
    form.delete('resource');
    form.set('client_id', client.serviceClientId);
    const headers = new Headers({ 'content-type': 'application/x-www-form-urlencoded', accept: 'application/json' });
    return forward(request, host, new URL(url.pathname, base), form.toString(), headers);
  }

  async function appAuthorize(request: Request, host: string, url: URL, apps: ZitadelAppClients): Promise<Response | null> {
    const clientId = url.searchParams.get('client_id') ?? '';
    if (await apps.standsIn(host, clientId)) return oauthError(400, 'invalid_request', 'the client is not registered here');
    const link = clientId === '' ? null : await apps.link(host, clientId);
    if (link === null) return null;
    const audit = (outcome: AppAudit['outcome'], reason?: string) => options.onAudit?.({ step: 'authorize', host, appClientId: clientId, outcome, ...(reason ? { reason } : {}) });
    if (flooded(`authorize ${host} ${clientId}`)) {
      audit('refused', 'rate');
      return oauthError(429, 'slow_down', 'too many requests for this client; try again in a minute', { 'retry-after': '60' });
    }
    if (!link.redirectUris.includes(url.searchParams.get('redirect_uri') ?? '')) {
      audit('refused', 'redirect_uri');
      return oauthError(400, 'invalid_request', 'the redirect_uri is not registered for this client');
    }
    if (url.searchParams.get('response_type') !== 'code' || !url.searchParams.get('code_challenge') || url.searchParams.get('code_challenge_method') !== 'S256') {
      audit('refused', 'pkce');
      return oauthError(400, 'invalid_request', 'an App signs in with the authorization code flow and a S256 code_challenge');
    }
    const target = new URL(`${url.pathname}${url.search}`, base);
    target.searchParams.set('client_id', link.serviceClientId);
    audit('passed');
    return forward(request, host, target, null);
  }

  async function appToken(request: Request, host: string, url: URL, apps: ZitadelAppClients, stored?: () => Response): Promise<Response | null> {
    const form = new URLSearchParams(await request.clone().text());
    const presented = credentialsOf(request, form);
    if (presented.id !== null && (await apps.standsIn(host, presented.id))) return oauthError(401, 'invalid_client', 'client authentication failed');
    const link = presented.id === null ? null : await apps.link(host, presented.id);
    if (link === null) return null;
    const grant = form.get('grant_type') ?? '';
    const audit = (outcome: AppAudit['outcome'], extra: Partial<AppAudit> = {}) => options.onAudit?.({ step: 'token', host, appClientId: link.appClientId, outcome, grant, ...extra });
    const key = `${host} ${link.appClientId}`;
    const tries = wrong.get(key);
    if ((tries && tries.pausedUntil > clock()) || flooded(`token ${key}`)) {
      audit('refused', { reason: 'rate' });
      return oauthError(429, 'slow_down', 'too many requests for this client; try again later', { 'retry-after': '60' });
    }
    if (presented.secret === null || !sameHex(sha256hex(presented.secret), link.secretSha256)) {
      const count = (tries?.count ?? 0) + 1;
      wrong.set(key, count >= WRONG_SECRETS ? { count: 0, pausedUntil: clock() + PAUSE_MS } : { count, pausedUntil: 0 });
      audit('refused', { reason: 'secret' });
      return oauthError(401, 'invalid_client', 'client authentication failed', presented.basic ? { 'www-authenticate': 'Basic realm="token"' } : {});
    }
    wrong.delete(key);
    if (grant !== 'authorization_code' && grant !== 'refresh_token') {
      audit('refused', { reason: 'grant' });
      return oauthError(400, 'unsupported_grant_type', 'authorization_code or refresh_token');
    }
    if (grant === 'authorization_code' && !form.get('code_verifier')) {
      audit('refused', { reason: 'pkce' });
      return oauthError(400, 'invalid_grant', 'the code_verifier is missing');
    }
    if (stored) {
      audit('passed', { status: 200 });
      return stored();
    }
    const secret = await apps.secretOf(link);
    if (secret === null) {
      audit('refused', { reason: 'service-secret' });
      return oauthError(500, 'server_error', 'the client cannot be used here right now');
    }
    form.delete('client_secret');
    form.set('client_id', link.serviceClientId);
    const headers = new Headers({ 'content-type': 'application/x-www-form-urlencoded', accept: 'application/json' });
    headers.set('authorization', `Basic ${Buffer.from(`${encodeURIComponent(link.serviceClientId)}:${encodeURIComponent(secret)}`).toString('base64')}`);
    const answer = await forward(request, host, new URL(url.pathname, base), form.toString(), headers);
    audit(answer.ok ? 'passed' : 'refused', { status: answer.status });
    return answer;
  }

  async function tokenStep(request: Request, host: string, url: URL, stored?: () => Response): Promise<Response> {
    if (options.mcp) {
      const handled = await mcpToken(request, host, url, options.mcp, stored);
      if (handled) return handled;
    }
    if (options.apps) {
      const handled = await appToken(request, host, url, options.apps, stored);
      if (handled) return handled;
    }
    if (stored) return stored();
    return forward(request, host, new URL(`${url.pathname}${url.search}`, base), await request.arrayBuffer());
  }
  const withForm = (request: Request, form: URLSearchParams) => {
    const headers = new Headers(request.headers);
    headers.set('content-type', 'application/x-www-form-urlencoded');
    const url = new URL(request.url);
    url.search = '';
    return new Request(url, { method: 'POST', headers, body: form.toString() });
  };
  const answerWith = async (answer: Response, handle: string | null): Promise<Response> => {
    const body = (await answer.json()) as Record<string, unknown>;
    if (handle === null) delete body['refresh_token'];
    else body['refresh_token'] = handle;
    return new Response(JSON.stringify(body), { status: answer.status, headers: answer.headers });
  };
  const subjectOf = (body: Record<string, unknown>): string | null => {
    for (const token of [body['id_token'], body['access_token']]) {
      if (typeof token !== 'string') continue;
      try {
        const sub = decodeJwt(token).sub;
        if (typeof sub === 'string' && sub !== '') return sub;
      } catch {
      }
    }
    return null;
  };
  async function revokeAtZitadel(request: Request, host: string, chain: RefreshChain): Promise<void> {
    const headers = new Headers({ 'content-type': 'application/x-www-form-urlencoded' });
    let clientId = chain.clientId;
    if (options.mcp?.ours(clientId)) clientId = (await options.mcp.kept(host, clientId).catch(() => null))?.serviceClientId ?? clientId;
    const link = options.apps ? await options.apps.link(host, chain.clientId).catch(() => null) : null;
    if (link !== null && options.apps) {
      const secret = await options.apps.secretOf(link).catch(() => null);
      if (secret !== null) {
        clientId = link.serviceClientId;
        headers.set('authorization', `Basic ${Buffer.from(`${encodeURIComponent(link.serviceClientId)}:${encodeURIComponent(secret)}`).toString('base64')}`);
      }
    }
    const form = new URLSearchParams({ token: chain.refreshToken, token_type_hint: 'refresh_token', client_id: clientId });
    await forward(withForm(request, form), host, new URL('/oauth/v2/revoke', base), form.toString(), headers).catch(() => undefined);
  }

  async function chained(request: Request, host: string, url: URL, chains: RefreshChains): Promise<Response> {
    if (request.method !== 'POST') return new Response(null, { status: 405, headers: { allow: 'POST', 'cache-control': 'no-store' } });
    if (url.search !== '') return oauthError(400, 'invalid_request', 'send the parameters in the body of a POST, not in the address');
    const form = new URLSearchParams(await request.text());
    if (url.pathname === '/oauth/v2/revoke') {
      const presented = form.get('token') ?? '';
      if (!presented.startsWith(HANDLE_PREFIX)) return forward(withForm(request, form), host, new URL(url.pathname, base), form.toString());
      const chain = await chains.find(presented);
      if (chain !== null && chain.host === host) {
        await chains.end(chain);
        await revokeAtZitadel(request, host, chain);
      }
      return new Response(null, { status: 200, headers: { 'cache-control': 'no-store' } });
    }
    const grant = form.get('grant_type') ?? '';
    if (grant === 'refresh_token') {
      const chain = await chains.find(form.get('refresh_token') ?? '');
      if (chain === null || chain.host !== host) return oauthError(400, 'invalid_grant', 'the refresh token is not valid here; sign in again');
      if (chain.presented === 'spent') {
        await chains.end(chain);
        if (options.onReuse) options.onReuse({ host, clientId: chain.clientId, clientKind: await chains.clientKind(chain) });
        await revokeAtZitadel(request, host, chain);
        return oauthError(400, 'invalid_grant', 'this refresh token was used already; sign in again');
      }
      if (chain.ended) {
        await chains.end(chain);
        await revokeAtZitadel(request, host, chain);
        return oauthError(400, 'invalid_grant', 'this session was ended; sign in again');
      }
      form.set('refresh_token', chain.refreshToken);
      if (!form.get('client_id') && !request.headers.get('authorization')) form.set('client_id', chain.clientId);
      if (chain.presented === 'previous') {
        const replayed = await chains.replay(chain);
        if (replayed === 'ended') {
          await chains.end(chain);
          await revokeAtZitadel(request, host, chain);
          return oauthError(400, 'invalid_grant', 'this session was ended; sign in again');
        }
        if (replayed === 'moved') return oauthError(400, 'invalid_grant', 'the refresh token is not valid here; sign in again');
        if (replayed !== null) {
          if (credentialsOf(request, form).id !== chain.clientId) return oauthError(400, 'invalid_grant', 'the refresh token was not given to this client; sign in again');
          return tokenStep(withForm(request, form), host, url, () => new Response(JSON.stringify(replayed), { status: 200, headers: { 'content-type': 'application/json', 'cache-control': 'no-store', pragma: 'no-cache' } }));
        }
      }
      const answer = await tokenStep(withForm(request, form), host, url);
      if (!answer.ok) return answer;
      const body = (await answer.clone().json()) as Record<string, unknown>;
      const renewed = typeof body['refresh_token'] === 'string' ? body['refresh_token'] : chain.refreshToken;
      const given = { ...body };
      delete given['refresh_token'];
      const kept = await chains.renew(chain, renewed, given);
      if (kept.ended) {
        await chains.end(chain);
        await revokeAtZitadel(request, host, { ...chain, refreshToken: renewed });
        return oauthError(400, 'invalid_grant', 'this session was ended; sign in again');
      }
      return answerWith(answer, kept.handle);
    }
    const answer = await tokenStep(withForm(request, form), host, url);
    if (!answer.ok) return answer;
    const body = (await answer.clone().json()) as Record<string, unknown>;
    const refreshToken = body['refresh_token'];
    if (typeof refreshToken !== 'string') return answer;
    const subject = subjectOf(body);
    const clientId = form.get('client_id') ?? credentialsOf(request, form).id;
    const handle = subject === null || clientId === null ? null : await chains.start({ host, clientId, subject, refreshToken });
    return answerWith(answer, handle);
  }

  return {
    matches,
    async fetch(request, host) {
      const url = new URL(request.url);
      const mcp = options.mcp;
      if (mcp && (url.pathname === MCP_REGISTER_PATH || url.pathname === MCP_CALLBACK_PATH)) {
        if (!(await options.activeHost(host))) return new Response('Not found', { status: 404 });
        if (url.pathname === MCP_CALLBACK_PATH) return request.method === 'GET' ? await mcpCallback(host, url, mcp) : new Response(null, { status: 405, headers: { allow: 'GET' } });
        if (request.method !== 'POST') return new Response(null, { status: 405, headers: { allow: 'POST' } });
        if (flooded(`register ${host}`, REGISTRATIONS_PER_MINUTE)) return oauthError(429, 'slow_down', 'too many registrations here; try again in a minute', { 'retry-after': '60' });
        const text = await request.text();
        let metadata: unknown;
        try {
          metadata = text.length <= 20_000 ? (JSON.parse(text) as unknown) : null;
        } catch {
          metadata = null;
        }
        const made = await mcp.register(host, metadata);
        return new Response(JSON.stringify(made.body), { status: made.status, headers: { 'content-type': 'application/json', 'cache-control': 'no-store' } });
      }
      if (!matches(url.pathname) || !(await options.activeHost(host))) return new Response('Not found', { status: 404 });
      if (options.chains) {
        const path = chainPath(url.pathname);
        if (path !== null) return path === url.pathname ? chained(request, host, url, options.chains) : new Response('Not found', { status: 404 });
      }
      if (options.firstParty && canonicalPath(url.pathname) === '/oauth/v2/authorize') {
        if (url.pathname !== '/oauth/v2/authorize') return new Response('Not found', { status: 404 });
        if (request.method !== 'GET') return new Response(null, { status: 405, headers: { allow: 'GET', 'cache-control': 'no-store' } });
        if (url.searchParams.getAll('client_id').length !== 1) return oauthError(400, 'invalid_request', 'name one client_id');
      }
      if (mcp && url.pathname === '/oauth/v2/authorize' && request.method === 'GET') {
        const handled = await mcpAuthorize(request, host, url, mcp);
        if (handled) return handled;
      }
      if (mcp && url.pathname === '/oauth/v2/token' && request.method === 'POST') {
        const handled = await mcpToken(request, host, url, mcp);
        if (handled) return handled;
      }
      if (options.apps) {
        const apps = options.apps;
        if (url.pathname === '/oauth/v2/authorize' && request.method === 'GET') {
          const handled = await appAuthorize(request, host, url, apps);
          if (handled) return handled;
        }
        if (url.pathname === '/oauth/v2/token' && request.method === 'POST') {
          const handled = await appToken(request, host, url, apps);
          if (handled) return handled;
        }
      }
      if (options.firstParty && url.pathname === '/oauth/v2/authorize' && !(await options.firstParty(host, url.searchParams.get('client_id') ?? ''))) {
        return oauthError(400, 'invalid_request', 'the client is not registered here');
      }
      const target = new URL(`${url.pathname}${url.search}`, base);
      const body = request.method === 'GET' || request.method === 'HEAD' ? null : await request.arrayBuffer();
      return forward(request, host, target, body);
    },
  };
}
