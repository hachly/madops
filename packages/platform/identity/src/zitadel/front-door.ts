// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { createHash, createHmac, randomBytes, timingSafeEqual } from 'node:crypto';
import { decodeJwt } from 'jose';
import { productName } from '@mados/shared';
import { FRONT_ACCESS_PREFIX } from '../authenticate.ts';
import type { Pool } from 'pg';
import { MCP_CALLBACK_PATH, MCP_REGISTER_PATH, metadataAddress, plainName, redirectMatches, redirectsOf, type McpClients } from './mcp-clients.ts';
import type { SignInPassThrough } from './passthrough.ts';

export interface FrontBinding {
  host: string;
  accountId: string;
  brandId: string;
  userId: string;
  grantId: string;
  signedInAt: number;
}

export interface McpFrontDoor {
  host: string;
  isMcp(pathname: string): boolean;
  fetch(request: Request, clientAddress: string | null): Promise<Response>;
  challenge(url: URL): string;
  find(token: string): Promise<FrontBinding | null>;
}

const REFRESH_PREFIX = 'mfr_';
const CLIENT_PREFIX = 'mfc_';
const CODE_PREFIX = 'mfk_';
const BROWSER_COOKIE = '__Host-mados-mcp';
const WORKSPACE_COOKIE = '__Host-mados-mcp-workspace';
const REQUEST_MINUTES = 30;
const CODE_MINUTES = 10;
const ACCESS_SECONDS = 3600;
const REFRESH_DAYS = 90;
const REUSE_GRACE_SECONDS = 30;
const PER_MINUTE = 60;

const sha256 = (text: string) => createHash('sha256').update(text).digest('hex');
const token = (prefix: string) => `${prefix}${randomBytes(32).toString('base64url')}`;
const challengeOf = (verifier: string) => createHash('sha256').update(verifier).digest('base64url');
const sameText = (a: string, b: string) => a.length === b.length && timingSafeEqual(Buffer.from(a), Buffer.from(b));
const escape = (text: string) => text.replace(/[&<>"']/g, (c) => `&#${c.charCodeAt(0)};`);

function json(status: number, body: unknown, extra: Record<string, string> = {}): Response {
  return new Response(JSON.stringify(body), { status, headers: { 'content-type': 'application/json', 'cache-control': 'no-store', ...extra } });
}

function oauthError(status: number, error: string, description: string): Response {
  return json(status, { error, error_description: description });
}

function cookies(request: Request): Map<string, string> {
  const found = new Map<string, string>();
  for (const part of (request.headers.get('cookie') ?? '').split(';')) {
    const at = part.indexOf('=');
    if (at > 0) found.set(part.slice(0, at).trim(), part.slice(at + 1).trim());
  }
  return found;
}

function single(params: URLSearchParams, key: string): string | null {
  const values = params.getAll(key);
  return values.length === 1 ? (values[0] ?? null) : null;
}

interface RequestRow {
  id: string;
  client_id: string;
  redirect_uri: string;
  client_state: string | null;
  code_challenge: string;
  resource: string;
  browser_sha256: string;
  host: string | null;
  account_id: string | null;
  brand_id: string | null;
  upstream_verifier: string | null;
  user_id: string | null;
  grant_id: string | null;
  approved_at: Date | null;
}

export function mcpFrontDoor(options: {
  pool: Pool;
  host: string;
  appHost: string | null;
  signupHost?: string | null;
  neutralDomain: string | null;
  openaiAppsChallenge?: string | null;
  mcp: McpClients;
  passThrough: SignInPassThrough;
  sealKey: Buffer;
  now?: () => number;
}): McpFrontDoor {
  const { pool, host: front } = options;
  const issuer = `https://${front}`;
  const callback = `${issuer}${MCP_CALLBACK_PATH}`;
  const formKey = createHmac('sha256', options.sealKey).update('mcp-front-door-form').digest();
  const now = options.now ?? Date.now;
  const minute = new Map<string, { window: number; count: number }>();
  const flooded = (key: string, limit = PER_MINUTE): boolean => {
    const window = Math.floor(now() / 60_000);
    const seen = minute.get(key);
    const count = seen && seen.window === window ? seen.count + 1 : 1;
    minute.set(key, { window, count });
    if (minute.size > 50_000) minute.clear();
    return count > limit;
  };
  const formToken = (requestId: string, browser: string) => createHmac('sha256', formKey).update(`${requestId}\n${browser}`).digest('base64url');

  const resourceOf = (pathname: string, tools: string | null): string => {
    const surface = tools === 'lean' || tools === 'code' ? `?tools=${tools}` : '';
    if (pathname === '/mcp') return `${issuer}/mcp${surface}`;
    return surface === '' ? issuer : `${issuer}/${surface}`;
  };
  const resources = new Set(['/', '/mcp'].flatMap((path) => [null, 'lean', 'code'].map((tools) => resourceOf(path, tools))));
  const canonical = (given: string): string | null => {
    if (resources.has(given)) return given;
    if (given === `${issuer}/`) return issuer;
    return null;
  };

  function protectedResource(url: URL): Response {
    const path = url.pathname.endsWith('/mcp') ? '/mcp' : '/';
    return json(
      200,
      { resource: resourceOf(path, url.searchParams.get('tools')), authorization_servers: [issuer], bearer_methods_supported: ['header'], scopes_supported: ['offline_access'] },
      { 'cache-control': 'public, max-age=300' },
    );
  }

  function authorizationServer(): Response {
    return json(
      200,
      {
        issuer,
        authorization_endpoint: `${issuer}/oauth/v2/authorize`,
        token_endpoint: `${issuer}/oauth/v2/token`,
        revocation_endpoint: `${issuer}/oauth/v2/revoke`,
        registration_endpoint: `${issuer}${MCP_REGISTER_PATH}`,
        response_types_supported: ['code'],
        grant_types_supported: ['authorization_code', 'refresh_token'],
        code_challenge_methods_supported: ['S256'],
        token_endpoint_auth_methods_supported: ['none'],
        revocation_endpoint_auth_methods_supported: ['none'],
        scopes_supported: ['offline_access'],
        client_id_metadata_document_supported: true,
        authorization_response_iss_parameter_supported: true,
      },
      { 'cache-control': 'public, max-age=300' },
    );
  }

  async function register(request: Request, clientAddress: string | null): Promise<Response> {
    if (flooded(`register ${clientAddress ?? 'unknown'}`, 20)) return oauthError(429, 'slow_down', 'too many registrations; try again in a minute');
    const body: unknown = await request.json().catch(() => null);
    const doc = typeof body === 'object' && body !== null && !Array.isArray(body) ? (body as Record<string, unknown>) : null;
    if (doc === null) return oauthError(400, 'invalid_client_metadata', 'send the client metadata as a JSON object');
    const redirectUris = redirectsOf(doc['redirect_uris']);
    if (redirectUris === null) return oauthError(400, 'invalid_redirect_uri', "name 1 to 10 redirect_uris, each https, http on the loopback (localhost, 127.0.0.1) or an app's own scheme");
    const grants = Array.isArray(doc['grant_types']) ? doc['grant_types'] : ['authorization_code'];
    if (!grants.every((g) => g === 'authorization_code' || g === 'refresh_token')) return oauthError(400, 'invalid_client_metadata', 'only the authorization_code and refresh_token grants are offered');
    const name = plainName(doc['client_name']) ?? 'An assistant';
    const clientId = token(CLIENT_PREFIX);
    await pool.query('INSERT INTO identity.front_clients (client_id, name, redirect_uris, registered) VALUES ($1, $2, $3, true)', [clientId, name, redirectUris]);
    return json(201, {
      client_id: clientId,
      client_id_issued_at: Math.floor(now() / 1000),
      client_name: name,
      redirect_uris: redirectUris,
      grant_types: ['authorization_code', 'refresh_token'],
      response_types: ['code'],
      token_endpoint_auth_method: 'none',
    });
  }

  async function client(clientId: string): Promise<{ name: string; redirectUris: readonly string[]; domain: string | null } | { refused: string }> {
    if (clientId.startsWith(CLIENT_PREFIX)) {
      const { rows } = await pool.query<{ name: string; redirect_uris: string[] }>('SELECT name, redirect_uris FROM identity.front_clients WHERE client_id = $1', [clientId]);
      const row = rows[0];
      return row ? { name: row.name, redirectUris: row.redirect_uris, domain: null } : { refused: 'This assistant is not registered here. Add the connector again.' };
    }
    const address = metadataAddress(clientId);
    if (address === null) return { refused: 'This assistant is not registered here. Add the connector again.' };
    const read = await options.mcp.describe(clientId);
    if ('refused' in read) return { refused: read.refused.description };
    return { name: read.name, redirectUris: read.redirectUris, domain: address.host };
  }

  function page(status: number, title: string, body: string, setCookies: readonly string[] = []): Response {
    const headers = new Headers({
      'content-type': 'text/html; charset=utf-8',
      'cache-control': 'no-store',
      'content-security-policy': "default-src 'none'; style-src 'unsafe-inline'; frame-ancestors 'none'; base-uri 'none'",
      'referrer-policy': 'same-origin',
      'x-frame-options': 'DENY',
    });
    for (const cookie of setCookies) headers.append('set-cookie', cookie);
    return new Response(
      `<!doctype html><html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1"><title>${escape(title)}</title><style>
body{margin:0;font:14px/1.5 Inter,system-ui,-apple-system,sans-serif;color:#101828;background:#f9fafb;display:flex;min-height:100vh;align-items:center;justify-content:center}
main{background:#fff;border:1px solid #eaecf0;border-radius:12px;padding:32px;width:min(400px,calc(100vw - 48px))}
h1{font-size:18px;font-weight:600;margin:0 0 8px}p{margin:0 0 16px;color:#475467}label{display:block;font-weight:500;margin:0 0 6px}
input{box-sizing:border-box;width:100%;padding:9px 12px;font:inherit;border:1px solid #d0d5dd;border-radius:8px}
button{margin-top:16px;width:100%;padding:9px 12px;font:inherit;font-weight:600;color:#fff;background:#155eef;border:0;border-radius:8px;cursor:pointer}
.error{color:#b42318;margin:8px 0 0}.small{font-size:12px;color:#667085;margin:16px 0 0}</style></head><body><main>${body}</main></body></html>`,
      { status, headers },
    );
  }

  const failed = (message: string) => page(400, 'Connect an assistant', `<h1>This connection can't go on</h1><p>${escape(message)}</p>`);

  function picker(row: Pick<RequestRow, 'id'>, browser: string, who: { name: string; domain: string | null; redirectUri: string }, workspace: string, error: string | null, setCookies: readonly string[] = []): Response {
    const returnsTo = URL.canParse(who.redirectUri) ? new URL(who.redirectUri).host || new URL(who.redirectUri).protocol : who.redirectUri;
    return page(
      error === null ? 200 : 400,
      'Connect an assistant',
      `<h1>Connect ${escape(who.name)} to ${escape(productName())}</h1><p>Enter your workspace address. You sign in there and choose what the assistant may use.</p>
<form method="post" action="/oauth/mcp/workspace"><input type="hidden" name="request" value="${escape(row.id)}"><input type="hidden" name="form" value="${escape(formToken(row.id, browser))}">
<label for="workspace">Workspace address</label><input id="workspace" name="workspace" autocomplete="url" autocapitalize="none" spellcheck="false" required maxlength="253" placeholder="youragency.${escape(options.neutralDomain ?? 'example.com')}" value="${escape(workspace)}">
${error === null ? '' : `<p class="error">${escape(error)}</p>`}<button type="submit">Continue</button></form>
${options.signupHost ? `<p>No workspace yet? <a href="https://${escape(options.signupHost)}/sign-up?plan=free&amp;connect=${escape(row.id)}">Create a free one</a>. ${options.appHost ? `Signed up with Google? <a href="https://${escape(options.appHost)}/sign-in/social?provider=google&amp;connect=${escape(row.id)}">Continue with Google</a>.` : ''}</p>` : ''}
<p class="small">${escape(who.domain === null ? `${who.name} named itself; ${productName()} has not checked it.` : `From ${who.domain}.`)} It returns to ${escape(returnsTo)}.</p>`,
      setCookies,
    );
  }

  const browserCookie = (value: string) => `${BROWSER_COOKIE}=${value}; Path=/; Secure; HttpOnly; SameSite=Lax; Max-Age=31536000`;

  async function authorize(request: Request, url: URL, clientAddress: string | null): Promise<Response> {
    if (flooded(`authorize ${clientAddress ?? 'unknown'}`)) return failed('Too many sign-ins from here. Try again in a minute.');
    const params = url.searchParams;
    const clientId = single(params, 'client_id') ?? '';
    const who = await client(clientId);
    if ('refused' in who) return failed(who.refused);
    const redirectUri = single(params, 'redirect_uri') ?? '';
    if (!redirectMatches(who.redirectUris, redirectUri) || new URL(redirectUri).username !== '' || new URL(redirectUri).password !== '') return failed("The assistant asked to return to an address it didn't register.");
    const back = (error: string, description: string): Response => {
      const to = new URL(redirectUri);
      to.searchParams.set('error', error);
      to.searchParams.set('error_description', description);
      const state = single(params, 'state');
      if (state !== null) to.searchParams.set('state', state);
      to.searchParams.set('iss', issuer);
      return new Response(null, { status: 302, headers: { location: to.href, 'cache-control': 'no-store', 'referrer-policy': 'no-referrer' } });
    };
    const challenge = single(params, 'code_challenge') ?? '';
    if (single(params, 'response_type') !== 'code') return back('unsupported_response_type', 'only the authorization code flow is offered');
    if (single(params, 'code_challenge_method') !== 'S256' || !/^[A-Za-z0-9_-]{43,128}$/.test(challenge)) return back('invalid_request', 'send one S256 code_challenge');
    const asked = params.getAll('resource');
    if (asked.length > 1) return back('invalid_target', 'name one resource');
    const resource = asked.length === 0 ? issuer : canonical(asked[0] ?? '');
    if (resource === null) return back('invalid_target', `the resource is not served here; use ${issuer}`);
    const state = single(params, 'state');
    if (state !== null && state.length > 2000) return back('invalid_request', 'the state is too long');
    const jar = cookies(request);
    const known = jar.get(BROWSER_COOKIE);
    const browser = known !== undefined && /^[A-Za-z0-9_-]{43}$/.test(known) ? known : randomBytes(32).toString('base64url');
    const id = randomBytes(24).toString('base64url');
    await pool.query(`DELETE FROM identity.front_requests WHERE created_at < now() - interval '1 day'`);
    await pool.query(
      'INSERT INTO identity.front_requests (id, client_id, redirect_uri, client_state, code_challenge, resource, browser_sha256) VALUES ($1, $2, $3, $4, $5, $6, $7)',
      [id, clientId, redirectUri, state, challenge, resource, sha256(browser)],
    );
    const remembered = decodeURIComponent(jar.get(WORKSPACE_COOKIE) ?? '');
    return picker({ id }, browser, { name: who.name, domain: who.domain, redirectUri }, /^[a-z0-9.-]{1,253}$/.test(remembered) ? remembered : '', null, known === browser ? [] : [browserCookie(browser)]);
  }

  async function workspaceHost(given: string): Promise<{ host: string; accountId: string; brandId: string } | null> {
    let name = given.trim().toLowerCase().replace(/^https:\/\//, '').replace(/\/+$/, '').replace(/\.$/, '');
    if (!/^[a-z0-9](?:[a-z0-9.-]{0,251}[a-z0-9])?$/.test(name) || name.includes('..')) return null;
    if (!name.includes('.')) {
      if (options.neutralDomain === null) return null;
      name = `${name}.${options.neutralDomain}`;
    }
    if (name === front) return null;
    const { rows } = await pool.query<{ account_id: string; brand_id: string; kind: string; staff: boolean }>(
      'SELECT account_id, brand_id, kind, account_id = tenancy.install_account_id() AS staff FROM identity.host_brand($1)',
      [name],
    );
    const row = rows[0];
    if (!row || row.kind !== 'app' || row.staff) return null;
    return { host: name, accountId: row.account_id, brandId: row.brand_id };
  }

  async function chooseWorkspace(request: Request, clientAddress: string | null): Promise<Response> {
    const origin = request.headers.get('origin');
    if (origin !== null && origin !== 'null' && origin !== issuer) return failed('Open the connection again from your assistant.');
    const form = new URLSearchParams(await request.text());
    const id = single(form, 'request') ?? '';
    const browser = cookies(request).get(BROWSER_COOKIE) ?? '';
    const { rows } = await pool.query<RequestRow>(
      `SELECT * FROM identity.front_requests WHERE id = $1 AND host IS NULL AND created_at > now() - make_interval(mins => ${REQUEST_MINUTES})`,
      [id],
    );
    const row = rows[0];
    if (!row || !sameText(row.browser_sha256, sha256(browser)) || !sameText(single(form, 'form') ?? '', formToken(row.id, browser))) return failed('This sign-in has ended. Connect the assistant again from where you started.');
    const who = await client(row.client_id);
    if ('refused' in who) return failed(who.refused);
    const typed = (single(form, 'workspace') ?? '').slice(0, 300);
    const slow = flooded(`workspace ${clientAddress ?? 'unknown'}`, 20);
    const found = slow ? null : await workspaceHost(typed);
    if (found === null) {
      return picker(row, browser, { name: who.name, domain: who.domain, redirectUri: row.redirect_uri }, typed, slow ? 'Too many tries. Wait a minute and try again.' : "There's no workspace at that address. Check it and try again.");
    }
    return upstream(row, who.name, found);
  }

  async function upstream(row: RequestRow, name: string, found: { host: string; accountId: string; brandId: string }): Promise<Response> {
    const standIn = await options.mcp.standIn(found.host, row.client_id, name, callback);
    if (standIn === null) return failed("There's no workspace at that address.");
    const verifier = randomBytes(32).toString('base64url');
    const { rowCount } = await pool.query('UPDATE identity.front_requests SET host = $2, account_id = $3, brand_id = $4, upstream_verifier = $5 WHERE id = $1 AND host IS NULL', [
      row.id,
      found.host,
      found.accountId,
      found.brandId,
      verifier,
    ]);
    if (!rowCount) return failed('This sign-in has ended. Connect the assistant again from where you started.');
    const to = new URL(`https://${found.host}/oauth/v2/authorize`);
    to.searchParams.set('client_id', standIn.clientId);
    to.searchParams.set('redirect_uri', callback);
    to.searchParams.set('response_type', 'code');
    to.searchParams.set('scope', 'openid');
    to.searchParams.set('code_challenge', challengeOf(verifier));
    to.searchParams.set('code_challenge_method', 'S256');
    to.searchParams.set('state', row.id);
    const headers = new Headers({ location: to.href, 'cache-control': 'no-store', 'referrer-policy': 'no-referrer' });
    headers.append('set-cookie', `${WORKSPACE_COOKIE}=${encodeURIComponent(found.host)}; Path=/; Secure; HttpOnly; SameSite=Lax; Max-Age=31536000`);
    return new Response(null, { status: 303, headers });
  }

  async function continueTo(request: Request, url: URL, clientAddress: string | null): Promise<Response> {
    const browser = cookies(request).get(BROWSER_COOKIE) ?? '';
    const { rows } = await pool.query<RequestRow>(
      `SELECT * FROM identity.front_requests WHERE id = $1 AND host IS NULL AND created_at > now() - make_interval(mins => ${REQUEST_MINUTES})`,
      [single(url.searchParams, 'request') ?? ''],
    );
    const row = rows[0];
    if (!row || !sameText(row.browser_sha256, sha256(browser))) return failed('This sign-in has ended. Connect the assistant again from where you started.');
    const who = await client(row.client_id);
    if ('refused' in who) return failed(who.refused);
    const found = flooded(`workspace ${clientAddress ?? 'unknown'}`, 20) ? null : await workspaceHost(single(url.searchParams, 'workspace') ?? '');
    if (found === null) return picker(row, browser, { name: who.name, domain: who.domain, redirectUri: row.redirect_uri }, '', "That workspace isn't ready yet. Enter its address to go on.");
    return upstream(row, who.name, found);
  }


  async function landed(request: Request, url: URL): Promise<Response> {
    const params = url.searchParams;
    const id = single(params, 'state') ?? '';
    const { rows } = await pool.query<RequestRow>(
      `SELECT * FROM identity.front_requests WHERE id = $1 AND host IS NOT NULL AND code_sha256 IS NULL AND created_at > now() - make_interval(mins => ${REQUEST_MINUTES})`,
      [id],
    );
    const row = rows[0];
    const browser = cookies(request).get(BROWSER_COOKIE) ?? '';
    if (!row || row.host === null || row.upstream_verifier === null || !sameText(row.browser_sha256, sha256(browser))) return failed('This sign-in has ended. Connect the assistant again from where you started.');
    if (single(params, 'iss') !== `https://${row.host}`) return failed('This sign-in came back from somewhere else. Connect the assistant again.');
    const back = new URL(row.redirect_uri);
    if (row.client_state !== null) back.searchParams.set('state', row.client_state);
    back.searchParams.set('iss', issuer);
    const finish = async (): Promise<Response> => {
      await pool.query('DELETE FROM identity.front_requests WHERE id = $1 AND code_sha256 IS NULL', [row.id]);
      back.searchParams.set('error', 'access_denied');
      back.searchParams.set('error_description', 'the sign-in did not finish');
      return new Response(null, { status: 302, headers: { location: back.href, 'cache-control': 'no-store', 'referrer-policy': 'no-referrer' } });
    };
    const code = single(params, 'code');
    if (code === null || params.has('error')) return finish();
    const standIn = await options.mcp.standIn(row.host, row.client_id, (await client(row.client_id).then((c) => ('refused' in c ? null : c.name))) ?? 'An assistant', callback);
    if (standIn === null) return finish();
    const form = new URLSearchParams({ grant_type: 'authorization_code', code, redirect_uri: callback, client_id: standIn.clientId, code_verifier: row.upstream_verifier });
    const exchanged = await options.passThrough.fetch(
      new Request(`https://${row.host}/oauth/v2/token`, { method: 'POST', headers: { 'content-type': 'application/x-www-form-urlencoded', accept: 'application/json' }, body: form.toString() }),
      row.host,
    );
    const body = exchanged.ok ? ((await exchanged.json().catch(() => null)) as { access_token?: unknown } | null) : null;
    const subject = typeof body?.access_token === 'string' ? (() => {
      try {
        return decodeJwt(body.access_token).sub ?? null;
      } catch {
        return null;
      }
    })() : null;
    if (subject === null) return finish();
    const { rows: approved } = await pool.query<{ user_id: string | null; grant_id: string | null; same: boolean | null }>(
      'SELECT user_id, grant_id, identity.subject_user($2, $3) = user_id AS same FROM identity.front_requests WHERE id = $1',
      [row.id, row.host, subject],
    );
    if (approved[0]?.same !== true || approved[0].grant_id === null) return finish();
    const issued = token(CODE_PREFIX);
    await pool.query('UPDATE identity.front_requests SET code_sha256 = $2, approved_at = now() WHERE id = $1 AND code_sha256 IS NULL', [row.id, sha256(issued)]);
    back.searchParams.set('code', issued);
    return new Response(null, { status: 302, headers: { location: back.href, 'cache-control': 'no-store', 'referrer-policy': 'no-referrer' } });
  }

  async function tokens(binding: { family: string; clientId: string; resource: string; host: string; accountId: string; brandId: string; userId: string; grantId: string; signedInAt: Date }): Promise<Response> {
    const access = token(FRONT_ACCESS_PREFIX);
    const refresh = token(REFRESH_PREFIX);
    const insert = `INSERT INTO identity.front_tokens (token_sha256, kind, family, client_id, resource, host, account_id, brand_id, user_id, grant_id, signed_in_at, expires_at)
                    VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, now() + make_interval(secs => $12))`;
    const values = [binding.family, binding.clientId, binding.resource, binding.host, binding.accountId, binding.brandId, binding.userId, binding.grantId, binding.signedInAt];
    await pool.query(insert, [sha256(access), 'access', ...values, ACCESS_SECONDS]);
    await pool.query(insert, [sha256(refresh), 'refresh', ...values, REFRESH_DAYS * 86_400]);
    return json(200, { access_token: access, token_type: 'Bearer', expires_in: ACCESS_SECONDS, refresh_token: refresh, scope: 'offline_access' });
  }

  interface TokenRow {
    family: string;
    client_id: string;
    resource: string;
    host: string;
    account_id: string;
    brand_id: string;
    user_id: string;
    grant_id: string;
    signed_in_at: Date;
    revoked_at: Date | null;
    expires_at: Date;
    kind: string;
  }

  async function exchange(request: Request, clientAddress: string | null): Promise<Response> {
    const form = new URLSearchParams(await request.text());
    const clientId = single(form, 'client_id') ?? '';
    if (clientId === '') return oauthError(401, 'invalid_client', 'name the client_id');
    if (flooded(`token ${clientAddress ?? 'unknown'} ${clientId}`)) return oauthError(429, 'slow_down', 'too many requests for this client; try again in a minute');
    const asked = form.getAll('resource');
    if (asked.length > 1) return oauthError(400, 'invalid_target', 'name one resource');
    const resource = asked.length === 0 ? null : canonical(asked[0] ?? '');
    if (asked.length === 1 && resource === null) return oauthError(400, 'invalid_target', `the resource is not served here; use ${issuer}`);
    const grant = single(form, 'grant_type');
    if (grant === 'authorization_code') {
      const code = single(form, 'code') ?? '';
      const verifier = single(form, 'code_verifier') ?? '';
      const { rows } = await pool.query<RequestRow>(
        `DELETE FROM identity.front_requests WHERE code_sha256 = $1 AND approved_at > now() - make_interval(mins => ${CODE_MINUTES}) RETURNING *`,
        [sha256(code)],
      );
      const row = rows[0];
      const fails = oauthError(400, 'invalid_grant', 'the code was not given to this client at this redirect_uri, or is used or old; sign in again');
      if (!row || row.client_id !== clientId || row.redirect_uri !== (single(form, 'redirect_uri') ?? row.redirect_uri)) return fails;
      if (!/^[A-Za-z0-9._~-]{43,128}$/.test(verifier) || !sameText(challengeOf(verifier), row.code_challenge)) return fails;
      if (row.host === null || row.account_id === null || row.brand_id === null || row.user_id === null || row.grant_id === null || row.approved_at === null) return fails;
      if (clientId.startsWith(CLIENT_PREFIX)) await pool.query('UPDATE identity.front_clients SET used_at = now() WHERE client_id = $1', [clientId]);
      return tokens({
        family: row.id,
        clientId,
        resource: row.resource,
        host: row.host,
        accountId: row.account_id,
        brandId: row.brand_id,
        userId: row.user_id,
        grantId: row.grant_id,
        signedInAt: row.approved_at,
      });
    }
    if (grant === 'refresh_token') {
      const presented = single(form, 'refresh_token') ?? '';
      const { rows } = await pool.query<TokenRow>("SELECT * FROM identity.front_tokens WHERE token_sha256 = $1 AND kind = 'refresh'", [sha256(presented)]);
      const row = rows[0];
      const fails = oauthError(400, 'invalid_grant', 'the refresh token is not valid; sign in again');
      if (!row || row.client_id !== clientId || row.expires_at.getTime() <= now()) return fails;
      if (row.revoked_at !== null && now() - row.revoked_at.getTime() > REUSE_GRACE_SECONDS * 1000) {
        await pool.query('UPDATE identity.front_tokens SET revoked_at = coalesce(revoked_at, now()), expires_at = least(expires_at, now()) WHERE family = $1', [row.family]);
        return fails;
      }
      const { rows: here } = await pool.query<{ account_id: string; brand_id: string; kind: string; staff: boolean }>(
        'SELECT account_id, brand_id, kind, account_id = tenancy.install_account_id() AS staff FROM identity.host_brand($1)',
        [row.host],
      );
      const place = here[0];
      if (!place || place.kind !== 'app' || place.staff || place.account_id !== row.account_id || place.brand_id !== row.brand_id) return fails;
      await pool.query('UPDATE identity.front_tokens SET revoked_at = now() WHERE token_sha256 = $1 AND revoked_at IS NULL', [sha256(presented)]);
      await pool.query("DELETE FROM identity.front_tokens WHERE expires_at < now() - interval '1 day'");
      return tokens({
        family: row.family,
        clientId,
        resource: row.resource,
        host: row.host,
        accountId: row.account_id,
        brandId: row.brand_id,
        userId: row.user_id,
        grantId: row.grant_id,
        signedInAt: row.signed_in_at,
      });
    }
    return oauthError(400, 'unsupported_grant_type', 'authorization_code or refresh_token');
  }

  async function revoke(request: Request): Promise<Response> {
    const form = new URLSearchParams(await request.text());
    const presented = single(form, 'token') ?? '';
    const clientId = single(form, 'client_id') ?? '';
    const { rows } = await pool.query<{ family: string; client_id: string; kind: string }>('SELECT family, client_id, kind FROM identity.front_tokens WHERE token_sha256 = $1', [sha256(presented)]);
    const row = rows[0];
    if (row && (clientId === '' || row.client_id === clientId)) {
      if (row.kind === 'refresh') await pool.query('UPDATE identity.front_tokens SET revoked_at = coalesce(revoked_at, now()), expires_at = least(expires_at, now()) WHERE family = $1', [row.family]);
      else await pool.query('UPDATE identity.front_tokens SET revoked_at = now() WHERE token_sha256 = $1 AND revoked_at IS NULL', [sha256(presented)]);
    }
    return new Response(null, { status: 200, headers: { 'cache-control': 'no-store' } });
  }

  return {
    host: front,
    isMcp: (pathname) => pathname === '/' || pathname === '/mcp',

    async fetch(request, clientAddress) {
      const url = new URL(request.url);
      const { pathname } = url;
      const method = request.method;
      if (pathname === '/.well-known/oauth-protected-resource' || pathname === '/.well-known/oauth-protected-resource/mcp') return method === 'GET' || method === 'HEAD' ? protectedResource(url) : new Response(null, { status: 405 });
      if (pathname === '/.well-known/openai-apps-challenge' && options.openaiAppsChallenge) return method === 'GET' || method === 'HEAD' ? new Response(options.openaiAppsChallenge, { headers: { 'content-type': 'text/plain; charset=utf-8' } }) : new Response(null, { status: 405 });
      if (pathname === '/.well-known/oauth-authorization-server') return method === 'GET' || method === 'HEAD' ? authorizationServer() : new Response(null, { status: 405 });
      if (pathname === MCP_REGISTER_PATH) return method === 'POST' ? register(request, clientAddress) : new Response(null, { status: 405, headers: { allow: 'POST' } });
      if (pathname === '/oauth/v2/authorize') return method === 'GET' ? authorize(request, url, clientAddress) : new Response(null, { status: 405, headers: { allow: 'GET' } });
      if (pathname === '/oauth/mcp/workspace') return method === 'POST' ? chooseWorkspace(request, clientAddress) : new Response(null, { status: 405, headers: { allow: 'POST' } });
      if (pathname === '/oauth/mcp/continue') return method === 'GET' ? continueTo(request, url, clientAddress) : new Response(null, { status: 405, headers: { allow: 'GET' } });
      if (pathname === MCP_CALLBACK_PATH) return method === 'GET' ? landed(request, url) : new Response(null, { status: 405, headers: { allow: 'GET' } });
      if (pathname === '/oauth/v2/token') return method === 'POST' ? exchange(request, clientAddress) : new Response(null, { status: 405, headers: { allow: 'POST' } });
      if (pathname === '/oauth/v2/revoke') return method === 'POST' ? revoke(request) : new Response(null, { status: 405, headers: { allow: 'POST' } });
      if ((method === 'GET' || method === 'HEAD') && (request.headers.get('accept') ?? '').includes('text/html') && options.appHost !== null) {
        return new Response(null, { status: 302, headers: { location: `https://${options.appHost}/`, 'cache-control': 'no-store' } });
      }
      return json(404, { error: 'not_found' });
    },

    challenge(url) {
      const path = url.pathname === '/mcp' ? '/mcp' : '';
      const tools = url.searchParams.get('tools');
      const surface = tools === 'lean' || tools === 'code' ? `?tools=${tools}` : '';
      return `Bearer resource_metadata="${issuer}/.well-known/oauth-protected-resource${path}${surface}"`;
    },

    async find(presented) {
      if (!presented.startsWith(FRONT_ACCESS_PREFIX)) return null;
      const { rows } = await pool.query<TokenRow>(
        "SELECT * FROM identity.front_tokens WHERE token_sha256 = $1 AND kind = 'access' AND revoked_at IS NULL AND expires_at > now()",
        [sha256(presented)],
      );
      const row = rows[0];
      if (!row) return null;
      return { host: row.host, accountId: row.account_id, brandId: row.brand_id, userId: row.user_id, grantId: row.grant_id, signedInAt: row.signed_in_at.getTime() };
    },
  };
}
