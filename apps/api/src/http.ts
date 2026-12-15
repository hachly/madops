// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { createReadStream, existsSync, readFileSync, statSync } from 'node:fs';
import { createServer, type IncomingMessage, type Server, type ServerResponse } from 'node:http';
import path from 'node:path';
import { Readable, pipeline } from 'node:stream';
import { MCP_PATHS, SIGN_IN_PATHS, normalizeHost, trustedPeer } from '@mados/identity';
import type pg from 'pg';
import { loggedPath } from '@mados/shared/log';
import { log } from './log.ts';
import type { KeepRaw } from './raw-inbound.ts';

const TYPES: Record<string, string> = {
  '.html': 'text/html; charset=utf-8',
  '.js': 'text/javascript; charset=utf-8',
  '.mjs': 'text/javascript; charset=utf-8',
  '.css': 'text/css; charset=utf-8',
  '.json': 'application/json',
  '.svg': 'image/svg+xml',
  '.png': 'image/png',
  '.jpg': 'image/jpeg',
  '.ico': 'image/x-icon',
  '.webp': 'image/webp',
  '.woff2': 'font/woff2',
  '.woff': 'font/woff',
  '.map': 'application/json',
  '.txt': 'text/plain; charset=utf-8',
  '.webmanifest': 'application/manifest+json',
};

const MAX_BODY_BYTES = 64 * 1024 * 1024;

const HSTS = 'max-age=86400';

const PERMISSIONS_POLICY = 'camera=(self), microphone=(self), display-capture=(self), geolocation=(), usb=(), midi=(), magnetometer=(), gyroscope=(), accelerometer=()';


export function pageConnectSources(env: Readonly<Record<string, string | undefined>>, origins: readonly (string | undefined)[]): string[] {
  const origin = (value: string | undefined): string | null => {
    if (value === undefined || value.trim() === '' || !URL.canParse(value.trim())) return null;
    const url = new URL(value.trim());
    return ['https:', 'http:', 'wss:', 'ws:'].includes(url.protocol) ? url.origin : null;
  };
  const out = new Set<string>();
  const add = (value: string | null) => (value === null ? undefined : out.add(value));
  for (const own of origins) add(origin(own));
  const fileOrigin = origins[0];
  add(origin(env['MADOS_MEDIA_ORIGIN'] ?? (fileOrigin !== undefined && URL.canParse(fileOrigin) ? `https://media.${new URL(fileOrigin).host}` : undefined)));
  add(origin(env['LIVE_PUBLIC_URL']));
  const rooms = origin(env['LIVEKIT_URL']);
  if (rooms !== null) {
    const host = new URL(rooms).host;
    const secure = !rooms.startsWith('ws:') && !rooms.startsWith('http:');
    if (host.endsWith('.livekit.cloud')) {
      add('wss://*.livekit.cloud');
      add('https://*.livekit.cloud');
    } else {
      add(`${secure ? 'wss' : 'ws'}://${host}`);
      add(`${secure ? 'https' : 'http'}://${host}`);
    }
  }
  for (const twilio of ['wss://*.twilio.com', 'https://*.twilio.com', 'https://media.twiliocdn.com']) add(twilio);
  for (const stripe of ['https://api.stripe.com', 'https://js.stripe.com']) add(stripe);
  add('https://cloudflareinsights.com');
  return [...out];
}

function webPageHeaders(analytics: string | null, connect?: readonly string[]) {
  const collector = analytics === null ? '' : ` ${analytics}`;
  const policy = (calls: string, forms: string) =>
    `default-src 'self'; script-src 'self' https://static.cloudflareinsights.com; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob: https:; media-src 'self' blob: https:; font-src 'self' data:; connect-src 'self'${calls}${collector}; frame-src 'self' https:; worker-src 'self' blob:; object-src 'none'; base-uri 'self';${forms} frame-ancestors 'self'`;
  return {
    'content-security-policy': policy(' https: wss:', ''),
    ...(connect === undefined ? {} : { 'content-security-policy-report-only': policy(connect.length === 0 ? '' : ` ${connect.join(' ')}`, " form-action 'self';") }),
    'x-frame-options': 'SAMEORIGIN',
    'referrer-policy': 'strict-origin-when-cross-origin',
    'strict-transport-security': HSTS,
    'permissions-policy': PERMISSIONS_POLICY,
  };
}
const WEB_PAGE_HEADERS = webPageHeaders(null);

function bookingPageHeaders(connect: readonly string[] | undefined): Record<string, string> {
  const page = webPageHeaders(null, connect);
  const framable = (policy: string) => policy.replace("frame-ancestors 'self'", 'frame-ancestors https: http://localhost:* http://*.localhost:*');
  const reported = page['content-security-policy-report-only'];
  return {
    'content-security-policy': framable(page['content-security-policy']),
    ...(reported === undefined ? {} : { 'content-security-policy-report-only': framable(reported) }),
    'referrer-policy': page['referrer-policy'],
    'strict-transport-security': page['strict-transport-security'],
    'permissions-policy': page['permissions-policy'],
  };
}
function signupPageHeaders(page: ReturnType<typeof webPageHeaders>): Record<string, string> {
  const turnstile = (policy: string) => policy.replace("script-src 'self'", "script-src 'self' https://challenges.cloudflare.com https://js.stripe.com https://*.js.stripe.com");
  const reported = page['content-security-policy-report-only'];
  return { ...page, 'content-security-policy': turnstile(page['content-security-policy']), ...(reported === undefined ? {} : { 'content-security-policy-report-only': turnstile(reported) }) };
}

function analyticsPage(file: string, analytics: { origin: string; websiteId: string }): Buffer {
  const html = readFileSync(file, 'utf8');
  const tags = `<meta name="analytics-origin" content="${analytics.origin}" /><meta name="analytics-website" content="${analytics.websiteId}" />`;
  return Buffer.from(html.replace('</head>', () => `${tags}</head>`), 'utf8');
}

function sendPage(reply: ServerResponse, body: Buffer, method: string, headers: Readonly<Record<string, string>>): void {
  reply.writeHead(200, { 'content-type': 'text/html; charset=utf-8', 'content-length': String(body.length), 'cache-control': 'no-cache', 'x-content-type-options': 'nosniff', ...headers });
  reply.end(method === 'HEAD' ? undefined : body);
}

const bookingPage = (pathname: string): boolean => pathname === '/book' || pathname.startsWith('/book/') || pathname.startsWith('/webinar/watch/');

const SIGN_IN_PREFIXES = [...SIGN_IN_PATHS, ...MCP_PATHS].map((p) => (p.endsWith('*') ? { prefix: p.slice(0, -1) } : { exact: p }));
const signInPath = (pathname: string): boolean => SIGN_IN_PREFIXES.some((p) => ('exact' in p ? pathname === p.exact : pathname.startsWith(p.prefix)));

const PEERS = new WeakMap<Request, string>();

export function peerAddressOf(request: Request): string | undefined {
  return PEERS.get(request);
}

export function carryPeer(from: Request, to: Request): void {
  const peer = PEERS.get(from);
  if (peer !== undefined) PEERS.set(to, peer);
}

class BadRequest extends Error {
  readonly status = 400;
}

function requestUrl(target: string | undefined, host: string | undefined): URL {
  if (target === undefined || !target.startsWith('/')) throw new BadRequest('bad request target');
  let base: URL;
  try {
    base = new URL(`http://${host ?? 'localhost'}`);
  } catch {
    throw new BadRequest('bad Host header');
  }
  if (base.pathname !== '/' || base.search !== '' || base.hash !== '' || base.username !== '' || base.password !== '') throw new BadRequest('bad Host header');
  try {
    return new URL(`${base.origin}${target}`);
  } catch {
    throw new BadRequest('bad request target');
  }
}

export interface HttpOptions {
  turnstileSignupHosts?: readonly string[];
  mcpHost?: string | null;
  mcpMovedFrom?: readonly string[];
  port: number;
  role: string;
  version: string;
  source?: string | null;
  analytics?: { origin: string; websiteId: string } | null;
  connect?: readonly string[];
  fetch?: (request: Request) => Promise<Response>;
  webRoot: string | null;
  database: pg.Pool;
  tlsAsk?: { trustedProxies: readonly string[]; live(name: string): Promise<boolean> };
  routed?: (request: Request) => Promise<boolean>;
  webHost?: (host: string) => Promise<boolean>;
  pendingHost?: (host: string) => Promise<boolean>;
  pageHost?: (host: string) => Promise<string | null>;
  keepRaw?: KeepRaw;
}

const WAITING_PAGE = `<!doctype html><html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1"><meta name="robots" content="noindex"><meta http-equiv="refresh" content="2"><title>One moment</title></head><body style="font:16px system-ui,sans-serif;max-width:32rem;margin:4rem auto;padding:0 1rem"><h1 style="font-size:1.25rem">Getting your account ready</h1><p>This takes a few seconds. The page opens by itself.</p></body></html>`;

const NOT_FOUND_PAGE = `<!doctype html><html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1"><meta name="robots" content="noindex"><title>Not found</title></head><body style="font:16px system-ui,sans-serif;max-width:32rem;margin:4rem auto;padding:0 1rem"><h1 style="font-size:1.25rem">Not found</h1><p>There is nothing at this address.</p></body></html>`;
const NOT_FOUND_HEADERS = {
  'content-type': 'text/html; charset=utf-8',
  'cache-control': 'no-store',
  'x-content-type-options': 'nosniff',
  'content-security-policy': "default-src 'none'; style-src 'unsafe-inline'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'",
  'referrer-policy': 'no-referrer',
} as const;

const TLS_ASKS_PER_SECOND = 20;

async function sendMcpMoved(reply: ServerResponse, message: IncomingMessage, method: string, to: string): Promise<void> {
  const text = `This MCP address has moved to ${to}. Remove this connector and add one with the new address.`;
  const length = Number(message.headers['content-length'] ?? NaN);
  let id: string | number | null = null;
  if (method === 'POST' && length > 0 && length <= 64 * 1024) {
    try {
      const parsed: unknown = JSON.parse((await readBody(message)).toString('utf8'));
      if (parsed !== null && typeof parsed === 'object' && !Array.isArray(parsed) && 'id' in parsed && (typeof parsed.id === 'string' || typeof parsed.id === 'number')) id = parsed.id;
    } catch {
      id = null;
    }
  }
  if (id === null) {
    reply.writeHead(410, { 'content-type': 'text/plain; charset=utf-8', 'cache-control': 'no-store', connection: 'close' }).end(method === 'HEAD' ? undefined : `${text}\n`);
    return;
  }
  const body = JSON.stringify({ jsonrpc: '2.0', id, error: { code: -32001, message: text } });
  reply.writeHead(200, { 'content-type': 'application/json', 'cache-control': 'no-store', 'content-length': String(Buffer.byteLength(body)) }).end(body);
}

async function readBody(message: IncomingMessage): Promise<Buffer> {
  const chunks: Buffer[] = [];
  let size = 0;
  for await (const chunk of message) {
    size += (chunk as Buffer).length;
    if (size > MAX_BODY_BYTES) throw Object.assign(new Error('request body too large'), { status: 413 });
    chunks.push(chunk as Buffer);
  }
  return Buffer.concat(chunks);
}

function sendFile(reply: ServerResponse, file: string, immutable: boolean, method: string, headers: Readonly<Record<string, string>> = WEB_PAGE_HEADERS): void {
  const type = TYPES[path.extname(file).toLowerCase()] ?? 'application/octet-stream';
  reply.writeHead(200, {
    'content-type': type,
    'content-length': String(statSync(file).size),
    'cache-control': immutable ? 'public, max-age=31536000, immutable' : 'no-cache',
    'x-content-type-options': 'nosniff',
    'strict-transport-security': HSTS,
    'permissions-policy': PERMISSIONS_POLICY,
    ...(type.startsWith('text/html') ? headers : {}),
  });
  if (method === 'HEAD') reply.end();
  else createReadStream(file).on('error', () => reply.destroy()).pipe(reply);
}

function webFile(root: string, pathname: string): string | null {
  let decoded: string;
  try {
    decoded = decodeURIComponent(pathname);
  } catch {
    return null;
  }
  const file = path.resolve(root, `.${decoded}`);
  if (!file.startsWith(root + path.sep)) return null;
  return existsSync(file) && statSync(file).isFile() ? file : null;
}

export function startHttp(options: HttpOptions): Promise<Server> {
  const root = options.webRoot && existsSync(path.join(options.webRoot, 'index.html')) ? path.resolve(options.webRoot) : null;
  const analytics = options.analytics ?? null;
  const webHeaders = webPageHeaders(analytics?.origin ?? null, options.connect);
  const signupHeaders = signupPageHeaders(webHeaders);
  const bookingHeaders = bookingPageHeaders(options.connect);
  let analyticsIndex: Buffer | null = null;
  let tlsSecond = 0;
  let tlsAsked = 0;
  async function tlsAnswer(message: IncomingMessage, method: string, domain: string | null): Promise<boolean> {
    const ask = options.tlsAsk;
    if (ask === undefined || method !== 'GET' || message.headers['x-forwarded-for'] !== undefined || !trustedPeer(message.socket.remoteAddress, ask.trustedProxies)) return false;
    const second = Math.floor(Date.now() / 1000);
    if (second !== tlsSecond) {
      tlsSecond = second;
      tlsAsked = 0;
    }
    if (++tlsAsked > TLS_ASKS_PER_SECOND) return false;
    const name = domain === null ? null : normalizeHost(domain)?.replace(/:\d+$/, '');
    if (name === null || name === undefined || name === '') return false;
    try {
      return await ask.live(name);
    } catch {
      return false;
    }
  }
  const server = createServer((message, reply) => {
    const method = message.method ?? 'GET';
    let url: URL | null = null;
    void (async () => {
      try {
        url = requestUrl(message.url, message.headers.host);
        if (url.pathname === '/_tls/ask' && options.tlsAsk !== undefined) {
          const yes = await tlsAnswer(message, method, url.searchParams.get('domain'));
          reply.writeHead(yes ? 200 : 404, { 'cache-control': 'no-store', 'content-length': '0' }).end();
          return;
        }
        if (url.pathname === '/health' || url.pathname === '/api/health' || url.pathname === '/healthz') {
          let database = 'ok';
          try {
            await options.database.query('SELECT 1');
          } catch {
            database = 'unreachable';
          }
          const ok = database === 'ok';
          reply.writeHead(ok ? 200 : 503, { 'content-type': 'application/json', 'cache-control': 'no-store' });
          reply.end(JSON.stringify({ ok, service: options.role, version: options.version, source: options.source ?? null, database, time: new Date().toISOString() }));
          return;
        }
        if (options.mcpHost != null && options.mcpMovedFrom?.includes(url.hostname.toLowerCase())) {
          await sendMcpMoved(reply, message, method, `https://${options.mcpHost}`);
          return;
        }
        const handler = options.fetch;
        if (!handler) {
          reply.writeHead(404).end();
          return;
        }
        const headers = new Headers();
        for (const [key, value] of Object.entries(message.headers)) {
          if (Array.isArray(value)) for (const item of value) headers.append(key, item);
          else if (value !== undefined) headers.set(key, value);
        }
        const onMcpHost = options.mcpHost != null && url.hostname.toLowerCase() === options.mcpHost && (url.port === '' || url.port === '443');
        const browsing = !onMcpHost && (method === 'GET' || method === 'HEAD') && !url.pathname.startsWith('/api/') && !signInPath(url.pathname);
        const webHere = async (host: string): Promise<boolean> => (options.webHost === undefined ? true : await options.webHost(host).catch(() => false));
        const accept = (message.headers.accept ?? '').trim();
        const signupDocument = /^\/sign-up\/?$/.test(url.pathname);
        const unspecified = accept === '' || accept === '*/*';
        const html = accept.includes('text/html') || (signupDocument && unspecified);
        if (browsing && signupDocument) reply.setHeader('Vary', 'Accept');
        if (browsing && (root || (html && options.pageHost)) && !(await options.routed?.(new Request(url, { method, headers })))) {
          if (await webHere(url.host)) {
            const file = root ? webFile(root, url.pathname) : null;
            if (file) return sendFile(reply, file, url.pathname.startsWith('/assets/'), method, webHeaders);
            if (root && html) {
              const signup = /^\/sign-up\/?$/.test(url.pathname) && options.turnstileSignupHosts?.includes(url.host.toLowerCase());
              const booking = bookingPage(url.pathname);
              const pageHeaders = signup ? signupHeaders : booking ? bookingHeaders : webHeaders;
              if (analytics !== null && !booking) {
                analyticsIndex ??= analyticsPage(path.join(root, 'index.html'), analytics);
                return sendPage(reply, analyticsIndex, method, pageHeaders);
              }
              return sendFile(reply, path.join(root, 'index.html'), false, method, pageHeaders);
            }
          } else if (root && html && (await options.pendingHost?.(url.host).catch(() => false))) {
            reply.writeHead(503, { 'content-type': 'text/html; charset=utf-8', 'cache-control': 'no-store', 'retry-after': '2' });
            reply.end(method === 'HEAD' ? undefined : WAITING_PAGE);
            return;
          } else if (html) {
            const to = await options.pageHost?.(url.hostname).catch(() => null);
            if (to) {
              reply.writeHead(302, { location: `https://${to}${url.pathname}${url.search}`, 'cache-control': 'no-store', 'referrer-policy': 'no-referrer' });
              reply.end();
              return;
            }
          }
        }
        if (onMcpHost) url.port = '';
        else if (url.pathname === '/api' || url.pathname.startsWith('/api/')) url.pathname = url.pathname.slice(4) || '/';
        const body = method === 'GET' || method === 'HEAD' ? undefined : await readBody(message);
        const request = new Request(url, { method, headers, ...(body === undefined ? {} : { body: new Uint8Array(body) }) });
        if (message.socket.remoteAddress !== undefined) PEERS.set(request, message.socket.remoteAddress);
        const answered = body === undefined ? null : ((await options.keepRaw?.(method, url, headers, body)) ?? null);
        let response: Response;
        try {
          response = await handler(request);
        } catch (error) {
          answered?.(error instanceof Error ? error : new Error(String(error)));
          throw error;
        }
        answered?.(response);
        if (browsing && html && response.status === 404 && (response.headers.get('content-type') ?? '').includes('application/json')) {
          void response.body?.cancel().catch(() => undefined);
          const hsts = (await webHere(url.host)) ? { 'strict-transport-security': HSTS } : {};
          reply.writeHead(404, { ...NOT_FOUND_HEADERS, ...hsts, 'content-length': String(Buffer.byteLength(NOT_FOUND_PAGE)) });
          reply.end(method === 'HEAD' ? undefined : NOT_FOUND_PAGE);
          return;
        }
        const out: Record<string, string | string[]> = {};
        response.headers.forEach((value, key) => {
          if (key === 'set-cookie') return;
          out[key] = value;
        });
        const cookies = response.headers.getSetCookie();
        if (cookies.length > 0) out['set-cookie'] = cookies;
        if (out['strict-transport-security'] === undefined && (await webHere(url.host))) out['strict-transport-security'] = HSTS;
        reply.writeHead(response.status, out);
        const answerBody = response.body;
        if (method === 'HEAD' || answerBody === null) {
          reply.end();
          if (answerBody !== null) void answerBody.cancel().catch(() => undefined);
          return;
        }
        pipeline(Readable.fromWeb(answerBody), reply, () => undefined);
      } catch (error) {
        const status = (error as { status?: number }).status ?? 500;
        if (status === 500) log('ERROR', 'request failed', { path: url === null ? null : loggedPath(url.pathname), error }, url === null ? {} : { request: { method, path: url.pathname, status } });
        if (!reply.headersSent) reply.writeHead(status, { 'content-type': 'text/plain' });
        reply.end(status === 500 ? 'internal error' : String((error as Error).message));
      }
    })().catch((error: unknown) => {
      log('ERROR', 'request failed while answering', { error });
      reply.destroy();
    });
  });
  server.on('clientError', (_error, socket) => {
    if (socket.writable) socket.end('HTTP/1.1 400 Bad Request\r\nconnection: close\r\n\r\n');
    else socket.destroy();
  });
  server.keepAliveTimeout = 620_000;
  server.headersTimeout = 630_000;
  return new Promise((resolve, reject) => {
    server.once('error', reject);
    server.listen(options.port, '0.0.0.0', () => resolve(server));
  });
}
