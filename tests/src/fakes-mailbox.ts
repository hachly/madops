// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { randomBytes, randomUUID } from 'node:crypto';
import { SignJWT, exportJWK, generateKeyPair, type CryptoKey, type JWK } from 'jose';
import PostalMime from 'postal-mime';

const DAY = 86_400_000;
const HOUR = 3_600_000;
const GMAIL_WATCH_MS = 7 * DAY;
const GRAPH_MAX_SUBSCRIPTION_MS = 10_080 * 60_000;

export interface MailIn {
  from: string;
  fromName?: string;
  subject: string;
  text: string;
  html?: string;
  cc?: string[];
  at?: number;
  inReplyTo?: string;
  headers?: Readonly<Record<string, string>>;
}

export interface OwnerMail {
  to: string;
  subject: string;
  text: string;
  inReplyTo?: string;
}

export interface HeldMail {
  id: string;
  threadId: string;
  messageId: string;
  folder: 'inbox' | 'sent' | 'drafts';
  from: string;
  to: string[];
  cc: string[];
  subject: string;
  text: string;
  html: string | null;
  inReplyTo: string | null;
  references: string[];
  at: string;
  by: 'outside' | 'owner' | 'api';
}

export interface MailProviderFake {
  consent(address: string, options?: { without?: readonly ('read' | 'send')[] }): string;
  deliver(address: string, mail: MailIn, options?: { push?: boolean; times?: number }): Promise<HeldMail>;
  write(address: string, mail: OwnerMail): Promise<HeldMail>;
  outage(address: string, mails: readonly MailIn[]): HeldMail[];
  repeat(address: string): Promise<void>;
  redeliver(): Promise<void>;
  revoke(address: string): Promise<void>;
  rateLimit(address: string, on: boolean, retryAfterSeconds?: number): void;
  sent(address: string): HeldMail[];
  inbox(address: string): HeldMail[];
  watching(address: string): boolean;
  grants(address: string): number;
  readonly requests: { at: string; method: string; url: string; status: number }[];
  readonly pushes: { at: string; url: string; address: string; status: number | null }[];
}

export interface HeldStop {
  reached: Promise<void>;
  go(): void;
}

export interface GmailFake extends MailProviderFake {
  holdStop(address: string): HeldStop;
  rewritesMessageIds(on: boolean): void;
}

export interface FakeMailProviders {
  gmail: GmailFake;
  outlook: MailProviderFake;
  fetch(request: Request): Promise<Response>;
  google: {
    clientId: string;
    clientSecret: string;
    topic: string;
    subscription: string;
    pushServiceAccount: string;
    pushTo(endpoint: string, audience?: string): void;
  };
  microsoft: { clientId: string; clientSecret: string; tenantId: string };
  bindReceiver(receive: ((request: Request) => Promise<Response>) | null): void;
  bindClock(now: () => number): void;
}

interface Held extends HeldMail {
  immutableId: string;
  seq: number;
  labels: string[];
  fromName?: string;
  headers?: Readonly<Record<string, string>>;
}

interface Account {
  address: string;
  userId: string;
  mail: Held[];
  seq: number;
  floor: number;
  revoked: boolean;
  limited: { retryAfter: number } | null;
}

interface Grant {
  refresh: string;
  address: string;
  scopes: string[];
  revoked: boolean;
}

interface Token {
  address: string;
  scopes: string[];
  expires: number;
  grant: Grant;
}

interface Pushed {
  address: string;
  url: string;
  make: () => Promise<Request>;
}

type Json = Record<string, unknown>;

const lower = (address: string) => address.trim().toLowerCase();
const b64url = (text: string | Buffer) => Buffer.from(text).toString('base64url');
const unb64 = (text: string) => Buffer.from(text.replace(/-/g, '+').replace(/_/g, '/'), 'base64').toString('utf8');
const iso = (ms: number) => new Date(ms).toISOString();
const plainSubject = (subject: string) => subject.replace(/^\s*((re|fw|fwd|aw|sv)\s*:\s*)+/i, '').trim().toLowerCase();
const hex = (bytes: number) => randomBytes(bytes).toString('hex');
const digits = (n: number) => Array.from(randomBytes(n), (b) => String(b % 10)).join('');

function json(status: number, body: unknown, headers: Record<string, string> = {}): Response {
  return new Response(body === null ? null : JSON.stringify(body), { status, headers: { ...(body === null ? {} : { 'content-type': 'application/json; charset=UTF-8' }), ...headers } });
}

async function readJson(request: Request): Promise<Json> {
  const text = await request.text();
  if (!text) return {};
  try {
    const value: unknown = JSON.parse(text);
    return value !== null && typeof value === 'object' && !Array.isArray(value) ? (value as Json) : {};
  } catch {
    return {};
  }
}

const str = (value: unknown): string | undefined => (typeof value === 'string' ? value : undefined);

function encodeHeader(value: string): string {
  return /^[\x20-\x7e]*$/.test(value) ? value : `=?UTF-8?B?${Buffer.from(value, 'utf8').toString('base64')}?=`;
}

function headersOf(m: Held, fromName: string | null): { name: string; value: string }[] {
  const list = [
    { name: 'From', value: fromName ? `${encodeHeader(fromName)} <${m.from}>` : m.from },
    { name: 'To', value: m.to.join(', ') },
    ...(m.cc.length ? [{ name: 'Cc', value: m.cc.join(', ') }] : []),
    { name: 'Subject', value: encodeHeader(m.subject) },
    { name: 'Date', value: new Date(m.at).toUTCString().replace('GMT', '+0000') },
    { name: 'Message-ID', value: m.messageId },
    ...(m.inReplyTo ? [{ name: 'In-Reply-To', value: m.inReplyTo }] : []),
    ...(m.references.length ? [{ name: 'References', value: m.references.join(' ') }] : []),
    { name: 'MIME-Version', value: '1.0' },
    ...Object.entries(m.headers ?? {}).map(([name, value]) => ({ name, value })),
  ];
  return list;
}

function rfc822(m: Held, fromName: string | null): string {
  const head = headersOf(m, fromName).map((h) => `${h.name}: ${h.value}`);
  const b64 = (text: string) => (Buffer.from(text, 'utf8').toString('base64').match(/.{1,76}/g) ?? ['']).join('\r\n');
  if (m.html === null) {
    return [...head, 'Content-Type: text/plain; charset="UTF-8"', 'Content-Transfer-Encoding: base64', '', b64(m.text)].join('\r\n');
  }
  const boundary = `b_${hex(8)}`;
  return [
    ...head,
    `Content-Type: multipart/alternative; boundary="${boundary}"`,
    '',
    `--${boundary}`,
    'Content-Type: text/plain; charset="UTF-8"',
    'Content-Transfer-Encoding: base64',
    '',
    b64(m.text),
    `--${boundary}`,
    'Content-Type: text/html; charset="UTF-8"',
    'Content-Transfer-Encoding: base64',
    '',
    b64(m.html),
    `--${boundary}--`,
  ].join('\r\n');
}

const escapeHtml = (text: string) => text.replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;').replace(/\n/g, '<br>');

function signer() {
  let made: Promise<{ key: CryptoKey; jwk: JWK }> | null = null;
  return () => {
    made ??= (async () => {
      const { privateKey, publicKey } = await generateKeyPair('RS256', { extractable: true });
      const jwk = await exportJWK(publicKey);
      return { key: privateKey, jwk: { ...jwk, kid: hex(10), alg: 'RS256', use: 'sig' } };
    })();
    return made;
  };
}

async function sign(get: ReturnType<typeof signer>, claims: Json, issuer: string, audience: string, now: number, ttlSeconds = 3600): Promise<string> {
  const { key, jwk } = await get();
  const at = Math.floor(now / 1000);
  return new SignJWT(claims)
    .setProtectedHeader({ alg: 'RS256', kid: jwk.kid ?? '', typ: 'JWT' })
    .setIssuer(issuer)
    .setAudience(audience)
    .setIssuedAt(at)
    .setExpirationTime(at + ttlSeconds)
    .sign(key);
}

export function createFakeMailProviders(): FakeMailProviders {
  let clock: () => number = Date.now;
  let receiver: ((request: Request) => Promise<Response>) | null = null;
  const now = () => clock();

  function store(prefix: string) {
    const accounts = new Map<string, Account>();
    const grants: Grant[] = [];
    const tokens = new Map<string, Token>();
    const codes = new Map<string, { address: string; scopes: string[] }>();
    const requests: MailProviderFake['requests'] = [];
    const pushes: MailProviderFake['pushes'] = [];
    const pending: Pushed[] = [];
    const taken: Pushed[] = [];
    const account = (address: string): Account => {
      const key = lower(address);
      let found = accounts.get(key);
      if (!found) {
        found = { address: key, userId: randomUUID(), mail: [], seq: 1000 + Math.floor(Math.random() * 9000), floor: 0, revoked: false, limited: null };
        accounts.set(key, found);
      }
      return found;
    };
    const findAccount = (who: string): Account | undefined => accounts.get(lower(who)) ?? [...accounts.values()].find((a) => a.userId === who);
    const issue = (grant: Grant): { access: string; expiresIn: number } => {
      const access = `${prefix}at_${hex(16)}`;
      tokens.set(access, { address: grant.address, scopes: grant.scopes, expires: now() + HOUR, grant });
      return { access, expiresIn: 3599 };
    };
    const newGrant = (address: string, scopes: string[]): Grant => {
      const grant: Grant = { refresh: `${prefix}rt_${hex(20)}`, address, scopes, revoked: false };
      grants.push(grant);
      return grant;
    };
    const bearer = (request: Request): { ok: true; token: Token; account: Account } | { ok: false; why: 'missing' | 'expired' } => {
      const header = request.headers.get('authorization') ?? '';
      const value = /^Bearer\s+(.+)$/i.exec(header)?.[1]?.trim();
      const token = value === undefined ? undefined : tokens.get(value);
      if (!token) return { ok: false, why: 'missing' };
      const a = account(token.address);
      if (token.expires <= now() || token.grant.revoked || a.revoked) return { ok: false, why: 'expired' };
      return { ok: true, token, account: a };
    };
    async function post(item: Pushed): Promise<boolean> {
      let status: number | null = null;
      try {
        if (receiver) status = (await receiver(await item.make())).status;
      } catch {
        status = null;
      }
      pushes.push({ at: iso(now()), url: item.url, address: item.address, status });
      return status !== null && ((status >= 200 && status < 300) || status === 102);
    }
    async function push(item: Pushed, times = 1): Promise<void> {
      for (let i = 0; i < Math.max(1, times); i++) {
        if (await post(item)) taken.push(item);
        else if (!pending.includes(item)) pending.push(item);
      }
    }
    async function redeliver(): Promise<void> {
      for (const item of pending.splice(0)) {
        if (await post(item)) taken.push(item);
        else pending.push(item);
      }
    }
    async function repeat(address: string): Promise<void> {
      for (const item of taken.filter((t) => t.address === lower(address))) await post(item);
    }
    const revokeAll = (address: string) => {
      const a = account(address);
      a.revoked = true;
      for (const g of grants) if (g.address === a.address) g.revoked = true;
    };
    const limitedAnswer = (a: Account) => a.limited;
    return { accounts, grants, tokens, codes, requests, pushes, account, findAccount, issue, newGrant, bearer, push, redeliver, repeat, revokeAll, limitedAnswer };
  }

  const nextSeq = (a: Account) => ++a.seq;
  const add = (a: Account, m: Omit<Held, 'seq'>): Held => {
    const held: Held = { ...m, seq: nextSeq(a) };
    a.mail.push(held);
    return held;
  };
  const threadFor = (a: Account, subject: string, refs: readonly string[], fresh: () => string): string => {
    for (const ref of [...refs].reverse()) {
      const parent = a.mail.find((m) => m.messageId === ref);
      if (parent && plainSubject(parent.subject) === plainSubject(subject)) return parent.threadId;
    }
    return fresh();
  };
  const referencesFor = (a: Account, inReplyTo: string | undefined): string[] => {
    if (!inReplyTo) return [];
    const parent = a.mail.find((m) => m.messageId === inReplyTo);
    return [...(parent?.references ?? []), inReplyTo];
  };
  const view = (m: Held): HeldMail => ({
    id: m.id,
    threadId: m.threadId,
    messageId: m.messageId,
    folder: m.folder,
    from: m.from,
    to: [...m.to],
    cc: [...m.cc],
    subject: m.subject,
    text: m.text,
    html: m.html,
    inReplyTo: m.inReplyTo,
    references: [...m.references],
    at: m.at,
    by: m.by,
  });

  const google = store('ya29.');
  const googleKey = signer();
  const GOOGLE_SCOPES = {
    base: ['openid', 'https://www.googleapis.com/auth/userinfo.email'],
    read: ['https://www.googleapis.com/auth/gmail.modify', 'https://www.googleapis.com/auth/gmail.readonly'],
    send: ['https://www.googleapis.com/auth/gmail.send'],
  };
  const canRead = (scopes: readonly string[]) => scopes.some((s) => ['https://mail.google.com/', 'https://www.googleapis.com/auth/gmail.modify', 'https://www.googleapis.com/auth/gmail.readonly'].includes(s));
  const canSend = (scopes: readonly string[]) => scopes.some((s) => ['https://mail.google.com/', 'https://www.googleapis.com/auth/gmail.modify', 'https://www.googleapis.com/auth/gmail.compose', 'https://www.googleapis.com/auth/gmail.send'].includes(s));
  const googleApp = {
    clientId: `${digits(12)}-${hex(16)}.apps.googleusercontent.com`,
    clientSecret: `GOCSPX-${hex(14)}`,
    topic: 'projects/fake-mail-sync/topics/gmail-push',
    subscription: 'projects/fake-mail-sync/subscriptions/gmail-push-sub',
    pushServiceAccount: 'gmail-push@fake-mail-sync.iam.gserviceaccount.com',
    endpoint: null as string | null,
    audience: null as string | null,
  };
  const watches = new Map<string, { labelIds: string[]; include: boolean; expiration: number }>();
  const stopHolds = new Map<string, { reached: () => void; gate: Promise<void> }>();
  let pushTimes = 1;

  const gError = (status: number, message: string, statusText: string, reason?: string, headers: Record<string, string> = {}) =>
    json(status, { error: { code: status, message, errors: [{ message, domain: 'global', reason: reason ?? statusText.toLowerCase() }], status: statusText } }, headers);

  async function gmailPublish(a: Account): Promise<void> {
    const w = watches.get(a.address);
    if (!w || w.expiration <= now() || a.revoked) return;
    const historyId = String(a.seq);
    const messageId = digits(16);
    const publishTime = iso(now());
    const endpoint = googleApp.endpoint;
    const item: Pushed = {
      address: a.address,
      url: endpoint ?? '(no push endpoint)',
      make: async () => {
        if (endpoint === null) throw new TypeError('the push subscription has no endpoint');
        const token = await sign(googleKey, { email: googleApp.pushServiceAccount, email_verified: true, sub: digits(21), azp: digits(21) }, 'https://accounts.google.com', googleApp.audience ?? endpoint, now());
        const data = Buffer.from(JSON.stringify({ emailAddress: a.address, historyId: Number(historyId) })).toString('base64');
        return new Request(endpoint, {
          method: 'POST',
          headers: { 'content-type': 'application/json', authorization: `Bearer ${token}`, 'user-agent': 'APIs-Google; (+https://developers.google.com/webmasters/APIs-Google.html)' },
          body: JSON.stringify({ message: { data, messageId, message_id: messageId, publishTime, publish_time: publishTime, attributes: {} }, subscription: googleApp.subscription }),
        });
      },
    };
    await google.push(item, pushTimes);
  }

  const watched = (a: Account, labels: readonly string[]) => {
    const w = watches.get(a.address);
    if (!w || w.expiration <= now()) return false;
    if (w.labelIds.length === 0) return true;
    const hit = labels.some((l) => w.labelIds.includes(l));
    return w.include ? hit : !hit;
  };

  function gmailMessage(m: Held, format: string, metadataHeaders: readonly string[]): Json {
    const base: Json = {
      id: m.id,
      threadId: m.threadId,
      labelIds: [...m.labels],
      snippet: m.text.slice(0, 200),
      historyId: String(m.seq),
      internalDate: String(Date.parse(m.at)),
      sizeEstimate: m.text.length + 600,
    };
    if (format === 'minimal') return base;
    if (format === 'raw') return { ...base, raw: b64url(rfc822(m, m.fromName ?? null)) };
    let headers = headersOf(m, m.fromName ?? null);
    if (format === 'metadata') {
      if (metadataHeaders.length) headers = headers.filter((h) => metadataHeaders.some((x) => x.toLowerCase() === h.name.toLowerCase()));
      return { ...base, payload: { mimeType: m.html === null ? 'text/plain' : 'multipart/alternative', headers } };
    }
    const part = (mimeType: string, text: string, partId: string) => ({ partId, mimeType, filename: '', headers: [{ name: 'Content-Type', value: `${mimeType}; charset="UTF-8"` }], body: { size: Buffer.byteLength(text), data: b64url(text) } });
    const payload =
      m.html === null
        ? { partId: '', mimeType: 'text/plain', filename: '', headers: [...headers, { name: 'Content-Type', value: 'text/plain; charset="UTF-8"' }], body: { size: Buffer.byteLength(m.text), data: b64url(m.text) } }
        : { partId: '', mimeType: 'multipart/alternative', filename: '', headers: [...headers, { name: 'Content-Type', value: 'multipart/alternative' }], body: { size: 0 }, parts: [part('text/plain', m.text, '0'), part('text/html', m.html, '1')] };
    return { ...base, payload };
  }

  function gmailMatches(m: Held, q: string): boolean {
    const t = Date.parse(m.at);
    for (const term of q.split(/\s+/).filter(Boolean)) {
      const [rawKey, ...rest] = term.split(':');
      const key = (rawKey ?? '').toLowerCase();
      const value = rest.join(':').toLowerCase();
      const when = (v: string) => (/^\d+$/.test(v) ? Number(v) * 1000 : Date.parse(v.replace(/\//g, '-')));
      const span = (v: string) => {
        const n = Number(v.slice(0, -1));
        const unit = v.slice(-1);
        return n * (unit === 'd' ? DAY : unit === 'm' ? 30 * DAY : unit === 'y' ? 365 * DAY : unit === 'h' ? HOUR : NaN);
      };
      if (rest.length === 0) {
        if (!`${m.subject} ${m.text}`.toLowerCase().includes(term.toLowerCase())) return false;
      } else if (key === 'after') {
        if (!(t > when(value))) return false;
      } else if (key === 'before') {
        if (!(t < when(value))) return false;
      } else if (key === 'newer_than') {
        if (!(t > now() - span(value))) return false;
      } else if (key === 'older_than') {
        if (!(t < now() - span(value))) return false;
      } else if (key === 'in' || key === 'label') {
        if (value !== 'anywhere' && !m.labels.map((l) => l.toLowerCase()).includes(value)) return false;
      } else if (key === 'from') {
        if (!m.from.includes(value)) return false;
      } else if (key === 'to') {
        if (!m.to.some((x) => x.includes(value))) return false;
      } else if (key === 'rfc822msgid') {
        const held = m.messageId.toLowerCase();
        if (held !== value && held !== `<${value.replace(/^<|>$/g, '')}>`) return false;
      } else if (key.startsWith('-')) {
        continue;
      }
    }
    return true;
  }

  const pageOf = <T>(list: readonly T[], token: string | null, size: number): { items: T[]; next: string | null } => {
    const from = token === null ? 0 : Number(unb64(token)) || 0;
    const items = list.slice(from, from + size);
    return { items, next: from + size < list.length ? b64url(String(from + size)) : null };
  };

  let rewriteIds = false;
  async function gmailSend(a: Account, raw: string, threadId: string | undefined): Promise<Response> {
    const parsed = await PostalMime.parse(Buffer.from(raw.replace(/-/g, '+').replace(/_/g, '/'), 'base64'));
    const addresses = (list: { address?: string | undefined }[] | undefined) => (list ?? []).map((x) => lower(x.address ?? '')).filter(Boolean);
    const to = addresses(parsed.to);
    const cc = addresses(parsed.cc);
    if (to.length + cc.length + addresses(parsed.bcc).length === 0) return gError(400, 'Invalid To header', 'INVALID_ARGUMENT', 'invalidArgument');
    const subject = parsed.subject ?? '';
    const inReplyTo = parsed.inReplyTo?.trim() || null;
    const references = (parsed.references ?? '').split(/\s+/).filter(Boolean);
    const refs = [...references, ...(inReplyTo ? [inReplyTo] : [])];
    let thread: string | null = null;
    if (threadId !== undefined) {
      const members = a.mail.filter((m) => m.threadId === threadId);
      if (members.length === 0) return gError(404, 'Requested entity was not found.', 'NOT_FOUND', 'notFound');
      if (members.some((m) => refs.includes(m.messageId) && plainSubject(m.subject) === plainSubject(subject))) thread = threadId;
    }
    const id = hex(8);
    const held = add(a, {
      id,
      immutableId: id,
      threadId: thread ?? threadFor(a, subject, refs, () => id),
      messageId: (!rewriteIds && parsed.messageId?.trim()) || `<CA${hex(20)}@mail.gmail.com>`,
      folder: 'sent',
      labels: ['SENT'],
      from: a.address,
      to,
      cc,
      subject,
      text: parsed.text ?? '',
      html: parsed.html ?? null,
      inReplyTo,
      references,
      at: iso(now()),
      by: 'api',
    });
    if (watched(a, held.labels)) await gmailPublish(a);
    return json(200, { id: held.id, threadId: held.threadId, labelIds: held.labels });
  }

  async function gmailApi(request: Request, url: URL): Promise<Response> {
    const upload = url.pathname.startsWith('/upload/gmail/v1/users/');
    const match = /^\/(?:upload\/)?gmail\/v1\/users\/([^/]+)\/(.+)$/.exec(url.pathname);
    if (!match) return gError(404, 'Not Found', 'NOT_FOUND', 'notFound');
    const auth = google.bearer(request);
    if (!auth.ok) return gError(401, 'Request had invalid authentication credentials. Expected OAuth 2 access token, login cookie or other valid authentication credential.', 'UNAUTHENTICATED', 'authError', { 'www-authenticate': 'Bearer realm="https://accounts.google.com/"' });
    const user = decodeURIComponent(match[1] ?? '');
    const a = auth.account;
    if (user !== 'me' && lower(user) !== a.address) return gError(403, 'Delegation denied for ' + a.address, 'PERMISSION_DENIED', 'forbidden');
    if (a.limited) return gError(429, `User-rate limit exceeded.  Retry after ${iso(now() + a.limited.retryAfter * 1000)}`, 'RESOURCE_EXHAUSTED', 'rateLimitExceeded');
    const path = match[2] ?? '';
    const method = request.method.toUpperCase();
    const scopes = auth.token.scopes;
    const needRead = () => (canRead(scopes) ? null : gError(403, 'Request had insufficient authentication scopes.', 'PERMISSION_DENIED', 'insufficientPermissions'));
    const q = url.searchParams;

    if (path === 'profile' && method === 'GET') {
      return json(200, { emailAddress: a.address, messagesTotal: a.mail.length, threadsTotal: new Set(a.mail.map((m) => m.threadId)).size, historyId: String(a.seq) });
    }
    if (path === 'messages/send' && method === 'POST') {
      if (!canSend(scopes)) return gError(403, 'Request had insufficient authentication scopes.', 'PERMISSION_DENIED', 'insufficientPermissions');
      if (upload) return gmailSend(a, Buffer.from(await request.text(), 'utf8').toString('base64url'), q.get('threadId') ?? undefined);
      const body = await readJson(request);
      const raw = str(body['raw']);
      if (!raw) return gError(400, "'raw' RFC822 payload message string or uploading message via /upload/* URL required", 'INVALID_ARGUMENT', 'invalidArgument');
      return gmailSend(a, raw, str(body['threadId']));
    }
    const refused = needRead();
    if (refused) return refused;
    if (path === 'watch' && method === 'POST') {
      const body = await readJson(request);
      const topic = str(body['topicName']);
      if (topic !== googleApp.topic) return gError(404, `Resource not found (resource=${topic ?? ''}).`, 'NOT_FOUND', 'notFound');
      const labelIds = Array.isArray(body['labelIds']) ? body['labelIds'].filter((x): x is string => typeof x === 'string') : [];
      const action = str(body['labelFilterBehavior']) ?? str(body['labelFilterAction']) ?? 'include';
      const expiration = now() + GMAIL_WATCH_MS;
      watches.set(a.address, { labelIds, include: action.toLowerCase() !== 'exclude', expiration });
      return json(200, { historyId: String(a.seq), expiration: String(expiration) });
    }
    if (path === 'stop' && method === 'POST') {
      const held = stopHolds.get(a.address);
      if (held) {
        stopHolds.delete(a.address);
        held.reached();
        await held.gate;
      }
      watches.delete(a.address);
      return json(204, null);
    }
    if (path === 'history' && method === 'GET') {
      const start = Number(q.get('startHistoryId') ?? NaN);
      if (!Number.isFinite(start)) return gError(400, 'Invalid startHistoryId', 'INVALID_ARGUMENT', 'invalidArgument');
      if (start < a.floor) return gError(404, 'Requested entity was not found.', 'NOT_FOUND', 'notFound');
      const label = q.get('labelId');
      const types = q.getAll('historyTypes');
      const list = a.mail
        .filter((m) => m.seq > start && (label === null || m.labels.includes(label)) && (types.length === 0 || types.includes('messageAdded')))
        .sort((x, y) => x.seq - y.seq);
      const size = Math.min(Math.max(Number(q.get('maxResults') ?? 100) || 100, 1), 500);
      const page = pageOf(list, q.get('pageToken'), size);
      const history = page.items.map((m) => ({ id: String(m.seq), messages: [{ id: m.id, threadId: m.threadId }], messagesAdded: [{ message: { id: m.id, threadId: m.threadId, labelIds: [...m.labels] } }] }));
      return json(200, { ...(history.length ? { history } : {}), ...(page.next ? { nextPageToken: page.next } : {}), historyId: String(a.seq) });
    }
    if (path === 'messages' && method === 'GET') {
      const query = q.get('q') ?? '';
      const labelIds = q.getAll('labelIds');
      const list = a.mail
        .filter((m) => m.folder !== 'drafts' && labelIds.every((l) => m.labels.includes(l)) && gmailMatches(m, query))
        .sort((x, y) => Date.parse(y.at) - Date.parse(x.at) || y.seq - x.seq);
      const size = Math.min(Math.max(Number(q.get('maxResults') ?? 100) || 100, 1), 500);
      const page = pageOf(list, q.get('pageToken'), size);
      return json(200, { ...(page.items.length ? { messages: page.items.map((m) => ({ id: m.id, threadId: m.threadId })) } : {}), ...(page.next ? { nextPageToken: page.next } : {}), resultSizeEstimate: list.length });
    }
    const one = /^messages\/([^/]+)$/.exec(path);
    if (one && method === 'GET') {
      const m = a.mail.find((x) => x.id === one[1]);
      if (!m) return gError(404, 'Requested entity was not found.', 'NOT_FOUND', 'notFound');
      return json(200, gmailMessage(m, (q.get('format') ?? 'full').toLowerCase(), q.getAll('metadataHeaders')));
    }
    const thread = /^threads\/([^/]+)$/.exec(path);
    if (thread && method === 'GET') {
      const members = a.mail.filter((x) => x.threadId === thread[1]).sort((x, y) => x.seq - y.seq);
      if (members.length === 0) return gError(404, 'Requested entity was not found.', 'NOT_FOUND', 'notFound');
      const format = (q.get('format') ?? 'full').toLowerCase();
      return json(200, { id: thread[1], historyId: String(Math.max(...members.map((m) => m.seq))), messages: members.map((m) => gmailMessage(m, format, q.getAll('metadataHeaders'))) });
    }
    return gError(404, 'Not Found', 'NOT_FOUND', 'notFound');
  }

  async function googleOAuth(request: Request, url: URL): Promise<Response> {
    const form = new URLSearchParams(await request.text());
    if (url.pathname === '/revoke') {
      const token = form.get('token') ?? url.searchParams.get('token') ?? '';
      const grant = google.grants.find((g) => g.refresh === token) ?? google.tokens.get(token)?.grant;
      if (!grant) return json(400, { error: 'invalid_token', error_description: 'Token expired or revoked' });
      for (const g of google.grants) if (g.address === grant.address) g.revoked = true;
      return json(200, {});
    }
    if (url.pathname !== '/token' || request.method.toUpperCase() !== 'POST') return json(404, { error: 'not_found' });
    if (form.get('client_id') !== googleApp.clientId || form.get('client_secret') !== googleApp.clientSecret) return json(401, { error: 'invalid_client', error_description: 'Unauthorized' });
    const type = form.get('grant_type');
    if (type === 'authorization_code') {
      const code = form.get('code') ?? '';
      const given = google.codes.get(code);
      if (!given) return json(400, { error: 'invalid_grant', error_description: 'Bad Request' });
      google.codes.delete(code);
      const a = google.account(given.address);
      a.revoked = false;
      const grant = google.newGrant(a.address, given.scopes);
      const { access, expiresIn } = google.issue(grant);
      const idToken = await sign(googleKey, { sub: a.userId, email: a.address, email_verified: true, azp: googleApp.clientId }, 'https://accounts.google.com', googleApp.clientId, now());
      return json(200, { access_token: access, expires_in: expiresIn, refresh_token: grant.refresh, scope: given.scopes.join(' '), token_type: 'Bearer', id_token: idToken });
    }
    if (type === 'refresh_token') {
      const grant = google.grants.find((g) => g.refresh === form.get('refresh_token'));
      if (!grant || grant.revoked || google.account(grant.address).revoked) return json(400, { error: 'invalid_grant', error_description: 'Token has been expired or revoked.' });
      const { access, expiresIn } = google.issue(grant);
      return json(200, { access_token: access, expires_in: expiresIn, scope: grant.scopes.join(' '), token_type: 'Bearer' });
    }
    return json(400, { error: 'unsupported_grant_type', error_description: `Invalid grant_type: ${type ?? ''}` });
  }

  async function googleAdd(address: string, held: Omit<Held, 'seq'>, push: boolean, times: number): Promise<HeldMail> {
    const a = google.account(address);
    const m = add(a, held);
    if (push && watched(a, m.labels)) {
      pushTimes = times;
      try {
        await gmailPublish(a);
      } finally {
        pushTimes = 1;
      }
    }
    return view(m);
  }

  const gmailIncoming = (a: Account, mail: MailIn): Omit<Held, 'seq'> => {
    const id = hex(8);
    const references = referencesFor(a, mail.inReplyTo);
    return {
      id,
      immutableId: id,
      threadId: threadFor(a, mail.subject, references, () => id),
      messageId: `<${hex(12)}@${lower(mail.from).split('@')[1] ?? 'example.com'}>`,
      folder: 'inbox',
      labels: ['INBOX', 'UNREAD'],
      ...(mail.fromName === undefined ? {} : { fromName: mail.fromName }),
      ...(mail.headers === undefined ? {} : { headers: mail.headers }),
      from: lower(mail.from),
      to: [a.address],
      cc: (mail.cc ?? []).map(lower),
      subject: mail.subject,
      text: mail.text,
      html: mail.html ?? null,
      inReplyTo: mail.inReplyTo ?? null,
      references,
      at: iso(mail.at ?? now()),
      by: 'outside',
    };
  };

  const gmail: GmailFake = {
    rewritesMessageIds(on) {
      rewriteIds = on;
    },
    holdStop(address) {
      const reached = Promise.withResolvers<void>();
      const gate = Promise.withResolvers<void>();
      stopHolds.set(lower(address), { reached: () => reached.resolve(), gate: gate.promise });
      return { reached: reached.promise, go: () => gate.resolve() };
    },
    requests: google.requests,
    pushes: google.pushes,
    consent(address, options = {}) {
      const without = new Set(options.without ?? []);
      const scopes = [...GOOGLE_SCOPES.base, ...(without.has('read') ? [] : GOOGLE_SCOPES.read), ...(without.has('send') ? [] : GOOGLE_SCOPES.send)];
      const code = `4/0A${hex(24)}`;
      google.codes.set(code, { address: lower(address), scopes });
      google.account(address);
      return code;
    },
    deliver(address, mail, options = {}) {
      const a = google.account(address);
      return googleAdd(address, gmailIncoming(a, mail), options.push !== false, options.times ?? 1);
    },
    write(address, mail) {
      const a = google.account(address);
      const id = hex(8);
      const references = referencesFor(a, mail.inReplyTo);
      return googleAdd(
        address,
        {
          id,
          immutableId: id,
          threadId: threadFor(a, mail.subject, references, () => id),
          messageId: `<CA${hex(20)}@mail.gmail.com>`,
          folder: 'sent',
          labels: ['SENT'],
          from: a.address,
          to: [lower(mail.to)],
          cc: [],
          subject: mail.subject,
          text: mail.text,
          html: null,
          inReplyTo: mail.inReplyTo ?? null,
          references,
          at: iso(now()),
          by: 'owner',
        },
        true,
        1,
      );
    },
    outage(address, mails) {
      const a = google.account(address);
      const out = mails.map((mail) => view(add(a, gmailIncoming(a, mail))));
      a.floor = a.seq;
      return out;
    },
    repeat: (address) => google.repeat(address),
    redeliver: () => google.redeliver(),
    revoke(address) {
      google.revokeAll(address);
      watches.delete(lower(address));
      return Promise.resolve();
    },
    rateLimit(address, on, retryAfterSeconds = 30) {
      google.account(address).limited = on ? { retryAfter: retryAfterSeconds } : null;
    },
    sent: (address) => google.account(address).mail.filter((m) => m.folder === 'sent').map(view),
    inbox: (address) => google.account(address).mail.filter((m) => m.folder === 'inbox').map(view),
    watching(address) {
      const a = google.account(address);
      return !a.revoked && watched(a, ['INBOX']);
    },
    grants: (address) => google.grants.filter((g) => g.address === lower(address) && !g.revoked).length,
  };

  const microsoft = store('EwB');
  const microsoftKey = signer();
  const msApp = { clientId: randomUUID(), clientSecret: `${hex(4)}~${hex(18)}`, tenantId: randomUUID() };
  const MS_SCOPES = { base: ['openid', 'profile', 'email', 'offline_access', 'User.Read'], read: ['Mail.ReadWrite'], send: ['Mail.Send'] };
  const msRead = (scopes: readonly string[]) => scopes.some((s) => s === 'Mail.ReadWrite' || s === 'Mail.Read');
  const msSend = (scopes: readonly string[]) => scopes.includes('Mail.Send');
  interface Subscription {
    id: string;
    address: string;
    folder: 'inbox' | 'sent' | 'all';
    changeType: string;
    notificationUrl: string;
    lifecycleNotificationUrl: string | null;
    clientState: string | null;
    resource: string;
    expiration: number;
  }
  const subscriptions: Subscription[] = [];
  const liveSubscriptions = () => subscriptions.filter((s) => s.expiration > now());
  const GRAPH = 'https://graph.microsoft.com/v1.0';

  const msError = (status: number, code: string, message: string, headers: Record<string, string> = {}) =>
    json(status, { error: { code, message, innerError: { date: iso(now()), 'request-id': randomUUID(), 'client-request-id': randomUUID() } } }, headers);

  const folderName = (raw: string): 'inbox' | 'sent' | 'drafts' | null => {
    const name = raw.replace(/^\(['"]?|['"]?\)$/g, '').toLowerCase();
    if (name === 'inbox') return 'inbox';
    if (name === 'sentitems') return 'sent';
    if (name === 'drafts') return 'drafts';
    return null;
  };

  function graphMessage(a: Account, m: Held, request: Request, select: readonly string[]): Json {
    const prefer = request.headers.get('prefer') ?? '';
    const immutable = /IdType\s*=\s*"?ImmutableId"?/i.test(prefer);
    const asText = /outlook\.body-content-type\s*=\s*"?text"?/i.test(prefer);
    const who = (address: string) => ({ emailAddress: { name: address, address } });
    const body = asText ? { contentType: 'text', content: m.text } : { contentType: 'html', content: m.html ?? `<html><head></head><body><div>${escapeHtml(m.text)}</div></body></html>` };
    const all: Json = {
      '@odata.etag': `W/"${m.seq}"`,
      id: immutable ? m.immutableId : m.id,
      createdDateTime: m.at,
      lastModifiedDateTime: m.at,
      receivedDateTime: m.at,
      sentDateTime: m.at,
      hasAttachments: false,
      internetMessageId: m.messageId,
      subject: m.subject,
      bodyPreview: m.text.slice(0, 255),
      importance: 'normal',
      parentFolderId: `${a.userId}:${m.folder}`,
      conversationId: m.threadId,
      isRead: m.folder !== 'inbox',
      isDraft: m.folder === 'drafts',
      body,
      sender: { emailAddress: { name: m.fromName ?? m.from, address: m.from } },
      from: { emailAddress: { name: m.fromName ?? m.from, address: m.from } },
      toRecipients: m.to.map(who),
      ccRecipients: m.cc.map(who),
      bccRecipients: [],
      replyTo: [],
    };
    if (select.some((s) => s.toLowerCase() === 'internetmessageheaders')) {
      all['internetMessageHeaders'] = [
        { name: 'Message-ID', value: m.messageId },
        ...(m.inReplyTo ? [{ name: 'In-Reply-To', value: m.inReplyTo }] : []),
        ...(m.references.length ? [{ name: 'References', value: m.references.join(' ') }] : []),
        ...Object.entries(m.headers ?? {}).map(([name, value]) => ({ name, value })),
      ];
    }
    if (select.length === 0) return all;
    const keep = new Set(['@odata.etag', 'id', ...select.map((s) => s.toLowerCase())]);
    return Object.fromEntries(Object.entries(all).filter(([k]) => keep.has(k.toLowerCase())));
  }

  async function graphNotify(a: Account, m: Held, times: number): Promise<void> {
    for (const s of liveSubscriptions().filter((x) => x.address === a.address && x.changeType.split(',').includes('created'))) {
      if (!(s.folder === 'all' || s.folder === m.folder)) continue;
      const resource = `Users/${a.userId}/Messages/${m.id}`;
      const payload = {
        value: [
          {
            subscriptionId: s.id,
            subscriptionExpirationDateTime: iso(s.expiration),
            changeType: 'created',
            resource,
            resourceData: { '@odata.type': '#Microsoft.Graph.Message', '@odata.id': resource, '@odata.etag': `W/"${m.seq}"`, id: m.id },
            ...(s.clientState === null ? {} : { clientState: s.clientState }),
            tenantId: msApp.tenantId,
          },
        ],
      };
      const item: Pushed = { address: a.address, url: s.notificationUrl, make: () => Promise.resolve(new Request(s.notificationUrl, { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify(payload) })) };
      await microsoft.push(item, times);
    }
  }

  async function lifecycle(s: Subscription, event: 'reauthorizationRequired' | 'subscriptionRemoved' | 'missed'): Promise<void> {
    if (s.lifecycleNotificationUrl === null) return;
    const url = s.lifecycleNotificationUrl;
    const payload = { value: [{ subscriptionId: s.id, subscriptionExpirationDateTime: iso(s.expiration), tenantId: msApp.tenantId, ...(s.clientState === null ? {} : { clientState: s.clientState }), lifecycleEvent: event }] };
    await microsoft.push({ address: s.address, url, make: () => Promise.resolve(new Request(url, { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify(payload) })) });
  }

  async function validates(url: string): Promise<boolean> {
    if (!receiver) return false;
    const token = `Validation: Testing client application reachability for subscription Request-Id: ${randomUUID()}`;
    try {
      const target = new URL(url);
      target.searchParams.set('validationToken', token);
      const res = await receiver(new Request(target.toString(), { method: 'POST', headers: { 'content-type': 'text/plain; charset=utf-8' } }));
      return res.status === 200 && (await res.text()) === token;
    } catch {
      return false;
    }
  }

  async function graphAdd(a: Account, held: Omit<Held, 'seq'>, push: boolean, times: number): Promise<Held> {
    const m = add(a, held);
    if (push) await graphNotify(a, m, times);
    return m;
  }

  const graphIncoming = (a: Account, mail: MailIn): Omit<Held, 'seq'> => {
    const references = referencesFor(a, mail.inReplyTo);
    return {
      id: `AAMk${hex(30)}`,
      immutableId: `AAkAL${hex(30)}`,
      threadId: threadFor(a, mail.subject, references, () => `AAQk${hex(24)}`),
      messageId: `<${hex(12)}@${lower(mail.from).split('@')[1] ?? 'example.com'}>`,
      folder: 'inbox',
      labels: [],
      ...(mail.fromName === undefined ? {} : { fromName: mail.fromName }),
      ...(mail.headers === undefined ? {} : { headers: mail.headers }),
      from: lower(mail.from),
      to: [a.address],
      cc: (mail.cc ?? []).map(lower),
      subject: mail.subject,
      text: mail.text,
      html: mail.html ?? null,
      inReplyTo: mail.inReplyTo ?? null,
      references,
      at: iso(mail.at ?? now()),
      by: 'outside',
    };
  };

  async function sendDraft(a: Account, draft: Held): Promise<void> {
    a.mail.splice(a.mail.indexOf(draft), 1);
    await graphAdd(a, { ...draft, id: `AAMk${hex(30)}`, folder: 'sent', at: iso(now()) }, true, 1);
  }

  const recipients = (value: unknown): string[] =>
    Array.isArray(value)
      ? value.flatMap((r) => {
          const address = (r as { emailAddress?: { address?: unknown } } | null)?.emailAddress?.address;
          return typeof address === 'string' ? [lower(address)] : [];
        })
      : [];
  const bodyOf = (value: unknown): { text: string; html: string | null } => {
    const b = (value ?? {}) as { contentType?: unknown; content?: unknown };
    const content = typeof b.content === 'string' ? b.content : '';
    return String(b.contentType).toLowerCase() === 'html' ? { text: content.replace(/<[^>]*>/g, ''), html: content } : { text: content, html: null };
  };

  function replyDraft(a: Account, original: Held, comment: string, message: Json): Omit<Held, 'seq'> {
    const own = original.folder === 'sent';
    const to = recipients(message['toRecipients']);
    const given = bodyOf(message['body']);
    const text = [comment, given.text].filter(Boolean).join('\n');
    return {
      id: `AAMk${hex(30)}`,
      immutableId: `AAkAL${hex(30)}`,
      threadId: original.threadId,
      messageId: `<${hex(14)}@${a.address.split('@')[1] ?? 'outlook.com'}>`,
      folder: 'drafts',
      labels: [],
      from: a.address,
      to: to.length ? to : own ? original.to : [original.from],
      cc: recipients(message['ccRecipients']),
      subject: str(message['subject']) ?? `RE: ${original.subject}`,
      text,
      html: given.html,
      inReplyTo: original.messageId,
      references: [...original.references, original.messageId],
      at: iso(now()),
      by: 'api',
    };
  }

  async function graphApi(request: Request, url: URL): Promise<Response> {
    if (!url.pathname.startsWith('/v1.0/')) return msError(400, 'BadRequest', 'Invalid version.');
    const path = url.pathname.slice('/v1.0/'.length);
    const method = request.method.toUpperCase();
    const auth = microsoft.bearer(request);
    if (!auth.ok) return msError(401, 'InvalidAuthenticationToken', auth.why === 'missing' ? 'IDX14100: JWT is not well formed.' : 'Lifetime validation failed, the token is expired.');
    const a = auth.account;
    if (a.limited) return msError(429, 'ApplicationThrottled', 'Application is over its MailboxConcurrency limit.', { 'retry-after': String(a.limited.retryAfter) });
    const scopes = auth.token.scopes;
    const denied = () => msError(403, 'ErrorAccessDenied', 'Access is denied. Check credentials and try again.');

    if (path === 'subscriptions' && method === 'GET') return json(200, { value: liveSubscriptions().filter((s) => s.address === a.address).map(subscriptionJson) });
    if (path === 'subscriptions' && method === 'POST') {
      if (!msRead(scopes)) return denied();
      const body = await readJson(request);
      const notificationUrl = str(body['notificationUrl']) ?? '';
      const lifecycleUrl = str(body['lifecycleNotificationUrl']) ?? null;
      const resource = str(body['resource']) ?? '';
      const changeType = str(body['changeType']) ?? '';
      const expiration = Date.parse(str(body['expirationDateTime']) ?? '');
      if (!/^https:\/\//i.test(notificationUrl) || (lifecycleUrl !== null && !/^https:\/\//i.test(lifecycleUrl))) return msError(400, 'InvalidRequest', 'The notification URL must use https.');
      const r = /^(?:me|users\/([^/]+))\/(?:mailFolders(?:\/|\()['"]?([A-Za-z]+)['"]?\)?\/)?messages$/i.exec(resource);
      if (!r || (r[1] !== undefined && findAccount(microsoft, r[1]) !== a)) return msError(400, 'ExtensionError', `Resource '${resource}' is not supported.`);
      const folder = r[2] === undefined ? 'all' : folderName(r[2]);
      if (folder === null || folder === 'drafts') return msError(400, 'ExtensionError', `Resource '${resource}' is not supported.`);
      if (!changeType || changeType.split(',').some((t) => !['created', 'updated', 'deleted'].includes(t.trim()))) return msError(400, 'InvalidRequest', `Invalid changeType '${changeType}'.`);
      if (!Number.isFinite(expiration) || expiration <= now() || expiration > now() + GRAPH_MAX_SUBSCRIPTION_MS) {
        return msError(400, 'InvalidRequest', 'Subscription expiration can only be 10080 minutes in the future.');
      }
      if (!(await validates(notificationUrl)) || (lifecycleUrl !== null && !(await validates(lifecycleUrl)))) {
        return msError(400, 'ValidationError', 'Subscription validation request failed. Notification endpoint must respond with 200 OK to validation request.');
      }
      const s: Subscription = { id: randomUUID(), address: a.address, folder, changeType, notificationUrl, lifecycleNotificationUrl: lifecycleUrl, clientState: str(body['clientState']) ?? null, resource, expiration };
      subscriptions.push(s);
      return json(201, { '@odata.context': `${GRAPH}/$metadata#subscriptions/$entity`, ...subscriptionJson(s) });
    }
    const sub = /^subscriptions\/([^/]+)$/.exec(path);
    if (sub) {
      const s = liveSubscriptions().find((x) => x.id === sub[1] && x.address === a.address);
      if (!s) return msError(404, 'ResourceNotFound', `The object was not found.`);
      if (method === 'GET') return json(200, subscriptionJson(s));
      if (method === 'DELETE') {
        subscriptions.splice(subscriptions.indexOf(s), 1);
        return json(204, null);
      }
      if (method === 'PATCH') {
        const expiration = Date.parse(str((await readJson(request))['expirationDateTime']) ?? '');
        if (!Number.isFinite(expiration) || expiration <= now() || expiration > now() + GRAPH_MAX_SUBSCRIPTION_MS) {
          return msError(400, 'InvalidRequest', 'Subscription expiration can only be 10080 minutes in the future.');
        }
        s.expiration = expiration;
        return json(200, subscriptionJson(s));
      }
    }

    const scoped = /^(?:me|users\/([^/]+))(?:\/(.*))?$/.exec(path);
    if (!scoped) return msError(400, 'BadRequest', `Resource not found for the segment '${path.split('/')[0] ?? ''}'.`);
    if (scoped[1] !== undefined && findAccount(microsoft, decodeURIComponent(scoped[1])) !== a) return msError(403, 'ErrorAccessDenied', 'Access is denied. Check credentials and try again.');
    const rest = scoped[2] ?? '';
    if (rest === '' && method === 'GET') return json(200, { id: a.userId, displayName: a.address.split('@')[0] ?? '', mail: a.address, userPrincipalName: a.address });
    const select = (url.searchParams.get('$select') ?? '').split(',').map((s) => s.trim()).filter(Boolean);
    const immutable = /IdType\s*=\s*"?ImmutableId"?/i.test(request.headers.get('prefer') ?? '');
    const byId = (id: string) => a.mail.find((m) => (immutable ? m.immutableId === id : m.id === id) || m.immutableId === id);

    if (rest === 'sendMail' && method === 'POST') {
      if (!msSend(scopes)) return denied();
      const body = await readJson(request);
      const message = (body['message'] ?? {}) as Json;
      const to = recipients(message['toRecipients']);
      if (to.length === 0) return msError(400, 'ErrorInvalidRecipients', 'At least one recipient is not valid.');
      const given = bodyOf(message['body']);
      const id = `AAMk${hex(30)}`;
      const held: Omit<Held, 'seq'> = {
        id,
        immutableId: `AAkAL${hex(30)}`,
        threadId: `AAQk${hex(24)}`,
        messageId: `<${hex(14)}@${a.address.split('@')[1] ?? 'outlook.com'}>`,
        folder: 'sent',
        labels: [],
        from: a.address,
        to,
        cc: recipients(message['ccRecipients']),
        subject: str(message['subject']) ?? '',
        text: given.text,
        html: given.html,
        inReplyTo: null,
        references: [],
        at: iso(now()),
        by: 'api',
      };
      if (body['saveToSentItems'] === false) outbox.push(view({ ...held, seq: 0 }));
      else await graphAdd(a, held, true, 1);
      return json(202, null);
    }

    if (/^mailFolders(?:\/|\()['"]?inbox['"]?\)?\/childFolders$/i.test(rest) && method === 'GET') {
      if (!msRead(scopes)) return denied();
      return json(200, { value: [] });
    }
    const delta = /^mailFolders(?:\/|\()['"]?([A-Za-z]+)['"]?\)?\/messages\/delta$/.exec(rest);
    if (delta && method === 'GET') {
      if (!msRead(scopes)) return denied();
      const folder = folderName(delta[1] ?? '');
      if (folder === null) return msError(404, 'ErrorInvalidIdMalformed', 'Id is malformed.');
      const prefer = request.headers.get('prefer') ?? '';
      const size = Math.min(Math.max(Number(/odata\.maxpagesize\s*=\s*(\d+)/i.exec(prefer)?.[1] ?? 10) || 10, 1), 50);
      const q = url.searchParams;
      let state: { f: string; from: number; to: number; off: number; g: number | null; sel: string[] };
      const skip = q.get('$skiptoken');
      const deltaToken = q.get('$deltatoken');
      try {
        if (skip !== null) state = JSON.parse(unb64(skip)) as typeof state;
        else if (deltaToken !== null) {
          const d = JSON.parse(unb64(deltaToken)) as { f: string; s: number; g: number | null; sel: string[] };
          if (d.s < a.floor) return msError(410, 'SyncStateNotFound', 'The sync state generation is not valid or has expired. A full resync is required.');
          state = { f: d.f, from: d.s, to: a.seq, off: 0, g: d.g, sel: d.sel };
        } else {
          const filter = q.get('$filter');
          let since: number | null = null;
          if (filter !== null) {
            const f = /^\s*receivedDateTime\s+(ge|gt)\s+(\S+)\s*$/i.exec(filter);
            if (!f) return msError(400, 'ErrorInvalidUrlQueryFilter', 'The query filter contains one or more invalid nodes.');
            since = Date.parse(f[2] ?? '') + (f[1]?.toLowerCase() === 'gt' ? 1 : 0);
            if (!Number.isFinite(since)) return msError(400, 'ErrorInvalidUrlQueryFilter', 'The query filter contains one or more invalid nodes.');
          }
          state = { f: folder, from: 0, to: a.seq, off: 0, g: since, sel: select };
        }
      } catch {
        return msError(400, 'BadRequest', 'The skip or delta token is malformed.');
      }
      if (state.f !== folder) return msError(400, 'BadRequest', 'The token belongs to another folder.');
      if (state.from < a.floor && state.from !== 0) return msError(410, 'SyncStateNotFound', 'The sync state generation is not valid or has expired. A full resync is required.');
      const list = a.mail
        .filter((m) => m.folder === folder && m.seq > state.from && m.seq <= state.to && (state.g === null || Date.parse(m.at) >= state.g))
        .sort((x, y) => x.seq - y.seq);
      const items = list.slice(state.off, state.off + size);
      const base = `${GRAPH}/${scoped[1] === undefined ? 'me' : `users/${scoped[1]}`}/mailFolders('${delta[1] ?? ''}')/messages/delta`;
      const more = state.off + size < list.length;
      const link = more
        ? { '@odata.nextLink': `${base}?$skiptoken=${b64url(JSON.stringify({ ...state, off: state.off + size }))}` }
        : { '@odata.deltaLink': `${base}?$deltatoken=${b64url(JSON.stringify({ f: folder, s: state.to, g: state.g, sel: state.sel }))}` };
      return json(200, { '@odata.context': `${GRAPH}/$metadata#Collection(message)`, value: items.map((m) => graphMessage(a, m, request, state.sel)), ...link });
    }

    const inFolder = /^mailFolders(?:\/|\()['"]?[A-Za-z]+['"]?\)?\/messages\/([^/]+)$/.exec(rest);
    const msg = /^messages\/([^/]+)(?:\/([A-Za-z]+))?$/.exec(rest);
    if ((inFolder && method === 'GET') || (msg && msg[2] === undefined && method === 'GET')) {
      if (!msRead(scopes)) return denied();
      const m = byId(decodeURIComponent((inFolder ?? msg)?.[1] ?? ''));
      if (!m) return msError(404, 'ErrorItemNotFound', 'The specified object was not found in the store.');
      return json(200, graphMessage(a, m, request, select));
    }
    if (rest === 'messages' && method === 'POST') {
      if (!msRead(scopes)) return denied();
      const body = await readJson(request);
      const given = bodyOf(body['body']);
      const id = `AAMk${hex(30)}`;
      const draft = add(a, {
        id,
        immutableId: `AAkAL${hex(30)}`,
        threadId: `AAQk${hex(24)}`,
        messageId: `<${hex(14)}@${a.address.split('@')[1] ?? 'outlook.com'}>`,
        folder: 'drafts',
        labels: [],
        from: a.address,
        to: recipients(body['toRecipients']),
        cc: recipients(body['ccRecipients']),
        subject: str(body['subject']) ?? '',
        text: given.text,
        html: given.html,
        inReplyTo: null,
        references: [],
        at: iso(now()),
        by: 'api',
      });
      return json(201, graphMessage(a, draft, request, []));
    }
    if (msg && msg[2] === undefined && method === 'PATCH') {
      const m = byId(decodeURIComponent(msg[1] ?? ''));
      if (!m) return msError(404, 'ErrorItemNotFound', 'The specified object was not found in the store.');
      if (m.folder !== 'drafts') return msError(400, 'ErrorInvalidRequest', 'Only a draft can be changed this way here.');
      const body = await readJson(request);
      if (body['subject'] !== undefined) m.subject = str(body['subject']) ?? m.subject;
      if (body['body'] !== undefined) Object.assign(m, bodyOf(body['body']));
      if (body['toRecipients'] !== undefined) m.to = recipients(body['toRecipients']);
      if (body['ccRecipients'] !== undefined) m.cc = recipients(body['ccRecipients']);
      return json(200, graphMessage(a, m, request, []));
    }
    if (msg && msg[2] !== undefined && method === 'POST') {
      const m = byId(decodeURIComponent(msg[1] ?? ''));
      if (!m) return msError(404, 'ErrorItemNotFound', 'The specified object was not found in the store.');
      const action = msg[2].toLowerCase();
      if (action === 'send') {
        if (!msSend(scopes)) return denied();
        if (m.folder !== 'drafts') return msError(400, 'ErrorInvalidRequest', 'Only a draft can be sent.');
        if (m.to.length === 0) return msError(400, 'ErrorInvalidRecipients', 'At least one recipient is not valid.');
        await sendDraft(a, m);
        return json(202, null);
      }
      if (action === 'createreply' || action === 'reply') {
        const body = await readJson(request);
        const draft = replyDraft(a, m, str(body['comment']) ?? '', (body['message'] ?? {}) as Json);
        if (action === 'createreply') return json(201, graphMessage(a, add(a, draft), request, []));
        if (!msSend(scopes)) return denied();
        await graphAdd(a, { ...draft, folder: 'sent' }, true, 1);
        return json(202, null);
      }
    }
    return msError(400, 'BadRequest', `Resource not found for the segment '${rest.split('/')[0] ?? ''}'.`);
  }

  function subscriptionJson(s: Subscription): Json {
    return {
      id: s.id,
      resource: s.resource,
      applicationId: msApp.clientId,
      changeType: s.changeType,
      clientState: s.clientState,
      notificationUrl: s.notificationUrl,
      lifecycleNotificationUrl: s.lifecycleNotificationUrl,
      expirationDateTime: iso(s.expiration),
      creatorId: microsoft.account(s.address).userId,
      latestSupportedTlsVersion: 'v1_2',
    };
  }

  function findAccount(st: typeof microsoft, who: string): Account | undefined {
    return st.findAccount(who);
  }

  const outbox: HeldMail[] = [];

  async function microsoftOAuth(request: Request, url: URL): Promise<Response> {
    if (/\/discovery\/v2\.0\/keys$/.test(url.pathname)) return json(200, { keys: [(await microsoftKey()).jwk] });
    if (!/\/oauth2\/v2\.0\/token$/.test(url.pathname) || request.method.toUpperCase() !== 'POST') return json(404, { error: 'not_found' });
    const form = new URLSearchParams(await request.text());
    const fail = (status: number, error: string, code: number, description: string) => json(status, { error, error_description: `AADSTS${code}: ${description}`, error_codes: [code], timestamp: iso(now()), trace_id: randomUUID(), correlation_id: randomUUID() });
    if (form.get('client_id') !== msApp.clientId) return fail(400, 'unauthorized_client', 700016, `Application with identifier '${form.get('client_id') ?? ''}' was not found in the directory.`);
    if (form.get('client_secret') !== msApp.clientSecret) return fail(401, 'invalid_client', 7000215, 'Invalid client secret provided.');
    const type = form.get('grant_type');
    const shortScopes = (scopes: readonly string[]) => scopes.filter((s) => !['openid', 'profile', 'email', 'offline_access'].includes(s)).join(' ');
    const tokens = async (grant: Grant, address: string) => {
      const { access, expiresIn } = microsoft.issue(grant);
      const a = microsoft.account(address);
      const idToken = await sign(microsoftKey, { oid: a.userId, tid: msApp.tenantId, preferred_username: a.address, email: a.address, name: a.address.split('@')[0] ?? '' }, `https://login.microsoftonline.com/${msApp.tenantId}/v2.0`, msApp.clientId, now());
      return { token_type: 'Bearer', scope: shortScopes(grant.scopes), expires_in: expiresIn, ext_expires_in: expiresIn, access_token: access, refresh_token: grant.refresh, id_token: idToken };
    };
    if (type === 'authorization_code') {
      const code = form.get('code') ?? '';
      const given = microsoft.codes.get(code);
      if (!given) return fail(400, 'invalid_grant', 70008, 'The provided authorization code or refresh token has expired due to inactivity.');
      microsoft.codes.delete(code);
      const a = microsoft.account(given.address);
      a.revoked = false;
      return json(200, await tokens(microsoft.newGrant(a.address, given.scopes), a.address));
    }
    if (type === 'refresh_token') {
      const old = microsoft.grants.find((g) => g.refresh === form.get('refresh_token'));
      if (!old || old.revoked || microsoft.account(old.address).revoked) return fail(400, 'invalid_grant', 50173, 'The provided grant has expired due to it being revoked, a fresh auth token is needed.');
      const next = microsoft.newGrant(old.address, old.scopes);
      return json(200, await tokens(next, old.address));
    }
    return fail(400, 'unsupported_grant_type', 70003, `The app requested an unsupported grant type '${type ?? ''}'.`);
  }

  const outlook: MailProviderFake = {
    requests: microsoft.requests,
    pushes: microsoft.pushes,
    consent(address, options = {}) {
      const without = new Set(options.without ?? []);
      const scopes = [...MS_SCOPES.base, ...(without.has('read') ? [] : MS_SCOPES.read), ...(without.has('send') ? [] : MS_SCOPES.send)];
      const code = `M.C5${hex(4)}_BAY.2.U.${hex(24)}`;
      microsoft.codes.set(code, { address: lower(address), scopes });
      microsoft.account(address);
      return code;
    },
    async deliver(address, mail, options = {}) {
      const a = microsoft.account(address);
      return view(await graphAdd(a, graphIncoming(a, mail), options.push !== false, options.times ?? 1));
    },
    async write(address, mail) {
      const a = microsoft.account(address);
      const references = referencesFor(a, mail.inReplyTo);
      const held = await graphAdd(
        a,
        {
          id: `AAMk${hex(30)}`,
          immutableId: `AAkAL${hex(30)}`,
          threadId: threadFor(a, mail.subject, references, () => `AAQk${hex(24)}`),
          messageId: `<${hex(14)}@${a.address.split('@')[1] ?? 'outlook.com'}>`,
          folder: 'sent',
          labels: [],
          from: a.address,
          to: [lower(mail.to)],
          cc: [],
          subject: mail.subject,
          text: mail.text,
          html: null,
          inReplyTo: mail.inReplyTo ?? null,
          references,
          at: iso(now()),
          by: 'owner',
        },
        true,
        1,
      );
      return view(held);
    },
    outage(address, mails) {
      const a = microsoft.account(address);
      const out = mails.map((mail) => view(add(a, graphIncoming(a, mail))));
      a.floor = a.seq;
      return out;
    },
    repeat: (address) => microsoft.repeat(address),
    redeliver: () => microsoft.redeliver(),
    async revoke(address) {
      const a = microsoft.account(address);
      microsoft.revokeAll(address);
      for (const s of liveSubscriptions().filter((x) => x.address === a.address)) {
        await lifecycle(s, 'reauthorizationRequired');
        await lifecycle(s, 'subscriptionRemoved');
        subscriptions.splice(subscriptions.indexOf(s), 1);
      }
    },
    rateLimit(address, on, retryAfterSeconds = 30) {
      microsoft.account(address).limited = on ? { retryAfter: retryAfterSeconds } : null;
    },
    sent: (address) => [...microsoft.account(address).mail.filter((m) => m.folder === 'sent').map(view), ...outbox.filter((m) => m.from === lower(address))],
    inbox: (address) => microsoft.account(address).mail.filter((m) => m.folder === 'inbox').map(view),
    watching(address) {
      const a = microsoft.account(address);
      return !a.revoked && liveSubscriptions().some((s) => s.address === a.address && (s.folder === 'inbox' || s.folder === 'all') && s.changeType.split(',').includes('created'));
    },
    grants: (address) => microsoft.grants.filter((g) => g.address === lower(address) && !g.revoked).length,
  };

  async function route(request: Request): Promise<Response> {
    const url = new URL(request.url);
    const host = url.hostname.toLowerCase();
    if (host === 'oauth2.googleapis.com') return googleOAuth(request, url);
    if (host === 'gmail.googleapis.com' || (host === 'www.googleapis.com' && url.pathname.startsWith('/upload/gmail/'))) return gmailApi(request, url);
    if (host === 'www.googleapis.com' && url.pathname === '/oauth2/v3/certs') return json(200, { keys: [(await googleKey()).jwk] });
    if (host === 'login.microsoftonline.com') return microsoftOAuth(request, url);
    if (host === 'graph.microsoft.com') return graphApi(request, url);
    throw new TypeError(`fetch failed: getaddrinfo ENOTFOUND ${host}`);
  }

  return {
    gmail,
    outlook,
    async fetch(request) {
      const url = new URL(request.url);
      const log = url.hostname.endsWith('microsoft.com') || url.hostname.endsWith('microsoftonline.com') ? microsoft.requests : google.requests;
      const response = await route(request);
      log.push({ at: iso(now()), method: request.method.toUpperCase(), url: request.url, status: response.status });
      return response;
    },
    google: {
      get clientId() {
        return googleApp.clientId;
      },
      get clientSecret() {
        return googleApp.clientSecret;
      },
      topic: googleApp.topic,
      subscription: googleApp.subscription,
      pushServiceAccount: googleApp.pushServiceAccount,
      pushTo(endpoint, audience) {
        googleApp.endpoint = endpoint;
        googleApp.audience = audience ?? null;
      },
    },
    microsoft: { clientId: msApp.clientId, clientSecret: msApp.clientSecret, tenantId: msApp.tenantId },
    bindReceiver(receive) {
      receiver = receive;
    },
    bindClock(next) {
      clock = next;
    },
  };
}
