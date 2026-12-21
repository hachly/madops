// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { lookup } from 'node:dns/promises';
import { isIP } from 'node:net';
import { isLoopbackAddress, isPublicAddress } from '@mados/shared/network';
import type { FetchMessageObject, ImapFlow } from 'imapflow';
import { ProviderError } from './http.ts';
import { arrivedAt, buildMail, parseMail, type ParsedMail } from './mime.ts';
import type { Outgoing, Pulled, SendOutcome } from './types.ts';

export interface ImapLogin {
  host: string;
  port: number;
  username: string;
  password: string;
  smtpHost: string;
  smtpPort: number;
}

export interface ImapPolicy {
  plaintextLoopback?: boolean | undefined;
  tlsLoopback?: { ca: string | readonly string[]; directPorts?: readonly number[] | undefined } | undefined;
  resolve?: ((host: string) => Promise<string[]>) | undefined;
}

const HOUR = 3_600_000;
const TLS_CODES = /^(ERR_TLS_|CERT_|DEPTH_ZERO_SELF_SIGNED_CERT|SELF_SIGNED_CERT_IN_CHAIN|UNABLE_TO_(GET|VERIFY)_|ERR_SSL_)/;
const PER_PULL = 200;
const FETCH_CHUNK = 50;

async function reachable(host: string, policy: ImapPolicy): Promise<Target> {
  const name = host.trim().toLowerCase().replace(/^\[(.*)\]$/, '$1');
  if (name === '') throw new ProviderError('refused', 'The server details name no host.');
  let addresses: string[];
  try {
    addresses = isIP(name) ? [name] : policy.resolve ? await policy.resolve(name) : (await lookup(name, { all: true, verbatim: true })).map((a) => a.address);
  } catch {
    throw new ProviderError('refused', `The mail server ${host} could not be found.`);
  }
  if (addresses.length === 0) throw new ProviderError('refused', `The mail server ${host} could not be found.`);
  const address = addresses[0] ?? name;
  if (addresses.every(isLoopbackAddress)) {
    if (policy.tlsLoopback !== undefined) return { address, plaintext: false, ca: policy.tlsLoopback.ca, directPorts: policy.tlsLoopback.directPorts ?? [] };
    if (policy.plaintextLoopback === true) return { address, plaintext: true };
  }
  if (!addresses.every((a) => isPublicAddress(a))) {
    throw new ProviderError('revoked', `The mail server ${host} is on a private or internal network, which we never connect to. Give its public address.`);
  }
  return { address, plaintext: false };
}

interface Target {
  address: string;
  directPorts?: readonly number[];
  plaintext: boolean;
  ca?: string | readonly string[];
}

const sniOf = (host: string) => (isIP(host.trim().replace(/^\[(.*)\]$/, '$1')) ? undefined : host.trim().toLowerCase());

export const isGoogleMailHost = (host: string): boolean => /^(imap|smtp)\.(gmail|googlemail)\.com\.?$/i.test(host.trim());

export const googleAppPassword = (password: string): string => (/^[a-z]{4}( ?[a-z]{4}){3}$/i.test(password.trim()) ? password.replace(/\s+/g, '') : password);

export function googleRefusal(text: string): string | null {
  if (/application-specific password required|InvalidSecondFactor/i.test(text)) {
    return 'Google needs an app password here, not your Google password. Turn on 2-Step Verification for the account, create an app password at myaccount.google.com/apppasswords and paste it in.';
  }
  if (/not enabled for IMAP|IMAP access is disabled/i.test(text)) {
    return "Google has IMAP turned off for this account. Turn it on in Gmail's settings (See all settings, Forwarding and POP/IMAP); on Google Workspace, your admin may need to allow it.";
  }
  if (/log ?in via your web ?browser|WEBALERT|accounts\.google\.com\/signin\/continue/i.test(text)) {
    return 'Google wants this sign-in confirmed first: sign in to Gmail in your browser, then try again.';
  }
  return null;
}

const GOOGLE_WRONG_PASSWORD = "Google didn't accept that app password. Paste the 16-letter app password made for this Google account, not your Google password.";

function imapFailure(error: unknown, host = ''): ProviderError {
  if (error instanceof ProviderError) return error;
  const e = (error ?? {}) as { serverResponseCode?: unknown; authenticationFailed?: unknown; responseText?: unknown; code?: unknown; message?: unknown };
  const text = `${typeof e.responseText === 'string' ? e.responseText : ''} ${typeof e.message === 'string' ? e.message : ''}`.trim();
  if (e.serverResponseCode === 'LIMIT' || /\[LIMIT\]|too many (simultaneous )?connections/i.test(text)) return new ProviderError('rate-limited', `The IMAP server is busy: ${text}`, null, 60_000);
  const google = isGoogleMailHost(host) ? googleRefusal(text) : null;
  if (google !== null) return new ProviderError('revoked', google);
  if (e.authenticationFailed === true || e.serverResponseCode === 'AUTHENTICATIONFAILED') {
    if (!isGoogleMailHost(host)) return new ProviderError('revoked', 'The IMAP server refused the sign-in: the username or password is wrong.');
    return new ProviderError('revoked', e.serverResponseCode === 'AUTHENTICATIONFAILED' || /invalid credentials/i.test(text) ? GOOGLE_WRONG_PASSWORD : `Google refused the sign-in: ${text}`);
  }
  if ((typeof e.code === 'string' && TLS_CODES.test(e.code)) || /STARTTLS|certificate|altnames|self[- ]signed/i.test(text)) {
    return new ProviderError('revoked', `The IMAP server could not be reached securely: ${text || String(e.code)}. Check its name and port, which must offer TLS.`);
  }
  if (typeof e.code === 'string' && /^(ECONN|ETIMEDOUT|EHOST|ENET|EPIPE|NoConnection|CONNECT_TIMEOUT|ETIMEOUT)/.test(e.code)) return new ProviderError('unavailable', `The IMAP server could not be reached: ${text}`);
  return new ProviderError('unavailable', `The IMAP server failed: ${text || String(error)}`);
}

async function imapClient(login: ImapLogin, at: Target, idle: boolean): Promise<ImapFlow> {
  const { ImapFlow } = await import('imapflow');
  const sni = sniOf(login.host);
  const tls = { ...(at.ca === undefined ? {} : { ca: typeof at.ca === 'string' ? at.ca : [...at.ca] }), ...(sni ? { servername: sni } : {}) };
  const client = new ImapFlow({
    host: at.address,
    port: login.port,
    ...(at.plaintext ? { secure: false, doSTARTTLS: false } : login.port === 993 || at.directPorts?.includes(login.port) ? { secure: true } : { secure: false, doSTARTTLS: true }),
    ...(sni ? { servername: sni } : {}),
    ...(at.plaintext ? {} : { tls }),
    auth: { user: login.username, pass: login.password },
    logger: false,
    disableAutoIdle: !idle,
    autoIdleDelay: 1_000,
    connectionTimeout: 30_000,
    greetingTimeout: 16_000,
    maxLiteralSize: 64 * 1024 * 1024,
    maxResponseSize: 128 * 1024 * 1024,
  });
  client.on('error', () => undefined);
  return client;
}

async function smtpTransport(login: ImapLogin, at: Target) {
  const { default: nodemailer } = await import('nodemailer');
  const sni = sniOf(login.smtpHost);
  const ca = at.ca === undefined ? {} : { ca: typeof at.ca === 'string' ? at.ca : [...at.ca] };
  return nodemailer.createTransport({
    host: at.address,
    port: login.smtpPort,
    ...(at.plaintext ? { secure: false, ignoreTLS: true } : login.smtpPort === 465 || at.directPorts?.includes(login.smtpPort) ? { secure: true } : { secure: false, requireTLS: true }),
    ...(at.plaintext ? {} : { tls: { ...ca, ...(sni ? { servername: sni } : {}) } }),
    auth: { user: login.username, pass: login.password },
    connectionTimeout: 30_000,
    greetingTimeout: 16_000,
    socketTimeout: 60_000,
  });
}

export async function verifyLogin(login: ImapLogin, policy: ImapPolicy): Promise<void> {
  const at = await reachable(login.host, policy);
  const client = await imapClient(login, at, false);
  try {
    await client.connect();
  } catch (error) {
    const failed = imapFailure(error, login.host);
    throw failed.kind === 'revoked' ? new ProviderError('refused', failed.message) : failed;
  } finally {
    await client.logout().catch(() => client.close());
  }
  const smtpAt = await reachable(login.smtpHost, policy);
  const transport = await smtpTransport(login, smtpAt);
  try {
    await transport.verify();
  } catch (error) {
    throw new ProviderError('refused', smtpRefusal(error, login.smtpHost) ?? `The SMTP server could not be used: ${error instanceof Error ? error.message : String(error)}`);
  } finally {
    transport.close();
  }
}

function smtpRefusal(error: unknown, host: string): string | null {
  const code = (error as { responseCode?: unknown } | null)?.responseCode;
  if (code !== 535 && code !== 534) return null;
  const text = smtpText(error);
  if (isGoogleMailHost(host)) return googleRefusal(text) ?? (code === 535 ? GOOGLE_WRONG_PASSWORD : `Google refused the sign-in: ${text}`);
  return code === 535 ? 'The SMTP server refused the sign-in: the username or password is wrong.' : `The SMTP server refused the sign-in: ${text || 'it asks for another way to sign in.'}`;
}

function smtpText(error: unknown): string {
  const e = (error ?? {}) as { response?: unknown; message?: unknown };
  return `${typeof e.response === 'string' ? e.response : ''} ${typeof e.message === 'string' ? e.message : ''}`.trim();
}

interface FolderState {
  v: string;
  u: number;
  since?: number;
}

interface Cursor {
  p: 'imap';
  t: number;
  f: { inbox?: FolderState; sent?: FolderState };
}

function readCursor(cursor: string | null): Cursor | null {
  if (cursor === null) return null;
  try {
    const c = JSON.parse(cursor) as Partial<Cursor>;
    if (c.p !== 'imap' || typeof c.t !== 'number' || c.f === undefined || c.f === null || typeof c.f !== 'object') return null;
    const ok = (s: unknown): s is FolderState => s !== null && typeof s === 'object' && typeof (s as FolderState).v === 'string' && typeof (s as FolderState).u === 'number';
    return { p: 'imap', t: c.t, f: { ...(ok(c.f.inbox) ? { inbox: c.f.inbox } : {}), ...(ok(c.f.sent) ? { sent: c.f.sent } : {}) } };
  } catch {
    return null;
  }
}

const EMPTY: ParsedMail = { from: null, to: [], cc: [], bcc: [], subject: '', text: '', html: null, messageId: null, inReplyTo: null, references: [], date: null, authentication: null, bounce: null, automated: false };

export interface ImapSession {
  readonly closed: boolean;
  run<T>(work: (client: ImapFlow) => Promise<T>): Promise<T>;
  sent(): Promise<string | null>;
  close(): Promise<void>;
}

export async function openSession(login: ImapLogin, policy: ImapPolicy, events: { onExists(): void; onClose(): void }): Promise<ImapSession> {
  const at = await reachable(login.host, policy);
  const client = await imapClient(login, at, true);
  let closed = false;
  client.on('exists', () => events.onExists());
  client.on('close', () => {
    closed = true;
    events.onClose();
  });
  try {
    await client.connect();
    await client.mailboxOpen('INBOX');
  } catch (error) {
    closed = true;
    client.close();
    throw imapFailure(error, login.host);
  }
  let chain: Promise<unknown> = Promise.resolve();
  let sentPath: string | null | undefined;
  const session: ImapSession = {
    get closed() {
      return closed;
    },
    run<T>(work: (c: ImapFlow) => Promise<T>): Promise<T> {
      const next = chain.then(async () => {
        if (closed) throw new ProviderError('unavailable', 'The IMAP connection closed.');
        try {
          return await work(client);
        } catch (error) {
          throw imapFailure(error, login.host);
        } finally {
          if (!closed) {
            await client
              .getMailboxLock('INBOX')
              .then((lock) => lock.release())
              .catch(() => undefined);
          }
        }
      });
      chain = next.catch(() => undefined);
      return next;
    },
    async sent() {
      if (sentPath !== undefined) return sentPath;
      const list = await session.run((c) => c.list());
      sentPath = list.find((box) => box.specialUse === '\\Sent')?.path ?? list.find((box) => /^(sent|sent items|sent messages)$/i.test(box.path))?.path ?? null;
      return sentPath;
    },
    async close() {
      closed = true;
      await client.logout().catch(() => client.close());
    },
  };
  return session;
}

async function folderPull(
  client: ImapFlow,
  path: string,
  key: 'inbox' | 'sent',
  state: FolderState | undefined,
  room: number,
  sinceFresh: number,
  now: number,
): Promise<{ mail: Pulled['mail']; state: FolderState; more: boolean }> {
  const lock = await client.getMailboxLock(path);
  try {
    const box = client.mailbox;
    if (!box) throw new ProviderError('unavailable', `${path} could not be opened`);
    const v = String(box.uidValidity);
    const s: FolderState = state && state.v === v ? state : { v, u: 0, since: sinceFresh };
    const found = await client.search(s.since !== undefined ? { uid: `${s.u + 1}:*`, since: new Date(s.since) } : { uid: `${s.u + 1}:*` }, { uid: true });
    const uids = (Array.isArray(found) ? found : []).filter((uid) => uid > s.u).sort((a, b) => a - b);
    const top = Math.max(box.uidNext - 1, uids.at(-1) ?? 0);
    const taken = uids.slice(0, room);
    const more = uids.length > taken.length;
    const mail: Pulled['mail'] = [];
    for (let i = 0; i < taken.length; i += FETCH_CHUNK) {
      const chunk = taken.slice(i, i + FETCH_CHUNK);
      const fetched: FetchMessageObject[] = await client.fetchAll(chunk.join(','), { uid: true, internalDate: true, source: true }, { uid: true });
      for (const m of fetched.sort((a, b) => a.uid - b.uid)) {
        const at = m.internalDate === undefined ? NaN : new Date(m.internalDate).getTime();
        if (s.since !== undefined && Number.isFinite(at) && at < s.since) continue;
        const parsed = m.source ? await parseMail(m.source).catch(() => EMPTY) : EMPTY;
        const messageId = parsed.messageId !== null && parsed.messageId.length <= 400 ? parsed.messageId : null;
        const id = messageId ? `${key}:${messageId}` : `${key}:${v}:${m.uid}`;
        mail.push({
          id,
          folder: key,
          from: parsed.from ?? '',
          to: parsed.to,
          ...(parsed.cc.length ? { cc: parsed.cc } : {}),
          ...(parsed.bcc.length ? { bcc: parsed.bcc } : {}),
          ...(parsed.bounce ? { bounce: parsed.bounce } : {}),
          ...(parsed.automated ? { automated: true } : {}),
          subject: parsed.subject,
          text: parsed.text,
          html: parsed.html,
          at: new Date(Number.isFinite(at) ? arrivedAt(at, now) : now).toISOString(),
          ...(messageId ? { messageId } : {}),
          ...(parsed.inReplyTo ? { inReplyTo: parsed.inReplyTo } : {}),
          ...(parsed.references.length ? { references: parsed.references } : {}),
          matches: [`id:${id}`, ...(messageId ? [`mid:${messageId}`] : [])],
        });
      }
    }
    const last = taken.at(-1);
    const next: FolderState = more ? (last === undefined ? s : { v, u: last, ...(s.since === undefined ? {} : { since: s.since }) }) : { v, u: Math.max(s.u, top) };
    return { mail, state: next, more };
  } finally {
    lock.release();
  }
}

export async function imapPull(session: ImapSession, cursor: string | null, now: number, backfillFrom: number): Promise<Pulled> {
  const c = readCursor(cursor);
  const sentPath = await session.sent();
  const sinceFresh = c === null ? backfillFrom : c.t - HOUR;
  return session.run(async (client) => {
    const f: Cursor['f'] = {};
    const mail: Pulled['mail'] = [];
    let more = false;
    for (const [key, path] of [['inbox', 'INBOX'], ['sent', sentPath]] as const) {
      if (path === null) continue;
      const read = await folderPull(client, path, key, c?.f[key], PER_PULL - mail.length, sinceFresh, now);
      for (const item of read.mail) mail.push(item);
      f[key] = read.state;
      more ||= read.more;
    }
    mail.sort((a, b) => Date.parse(a.at) - Date.parse(b.at));
    return { mail, cursor: JSON.stringify({ p: 'imap', t: now, f } satisfies Cursor), more, backlog: more ? 1 : 0 };
  });
}

export async function imapProbe(session: ImapSession, cursor: string | null): Promise<boolean> {
  const c = readCursor(cursor);
  if (c === null) return true;
  const sentPath = await session.sent();
  return session.run(async (client) => {
    for (const [key, path] of [['sent', sentPath], ['inbox', 'INBOX']] as const) {
      if (path === null) continue;
      const state = c.f[key];
      if (!state || state.since !== undefined) return true;
      const status = key === 'inbox' && client.mailbox && client.mailbox.path === 'INBOX' ? { uidNext: client.mailbox.uidNext, uidValidity: client.mailbox.uidValidity } : await client.status(path, { uidNext: true, uidValidity: true });
      if (!status || status.uidNext === undefined) continue;
      if (String(status.uidValidity) !== state.v || status.uidNext - 1 > state.u) return true;
    }
    return false;
  });
}

export async function imapSend(
  login: ImapLogin,
  policy: ImapPolicy,
  session: ImapSession | null,
  mail: Outgoing,
  hooks: { record(match: string): Promise<void>; mayWrite(): boolean },
  now: number,
): Promise<SendOutcome> {
  const domain = mail.from.split('@')[1] ?? 'mail.invalid';
  const messageId = `<${mail.ref}@${domain}>`;
  const answers = mail.answers;
  const references = answers ? [...(answers.references ?? []), ...(answers.messageId ? [answers.messageId] : [])] : [];
  const thread = { messageId, inReplyTo: answers?.messageId ?? null, references, date: new Date(now) };
  const raw = await buildMail(mail, { ...thread, keepBcc: false });
  await hooks.record(`mid:${messageId}`);
  let at: Target;
  try {
    at = await reachable(login.smtpHost, policy);
  } catch (error) {
    return { status: 'refused', reason: error instanceof Error ? error.message : String(error) };
  }
  const transport = await smtpTransport(login, at);
  try {
    if (!hooks.mayWrite()) return { status: 'not_written' };
    await transport.sendMail({ envelope: { from: mail.from, to: [mail.to, ...(mail.cc ?? []), ...(mail.bcc ?? [])] }, raw });
  } catch (error) {
    const e = error as { responseCode?: unknown; code?: unknown; message?: unknown };
    const code = typeof e.responseCode === 'number' ? e.responseCode : null;
    if (code === 535 || code === 534) return { status: 'refused', reason: (isGoogleMailHost(login.smtpHost) ? googleRefusal(smtpText(error)) : null) ?? 'The SMTP server refused the sign-in: the mailbox needs its password again.', code: String(code) };
    if (code !== null && code >= 400 && code < 500) return { status: 'throttled' };
    if (code !== null && code >= 500) return { status: 'refused', reason: typeof e.message === 'string' ? e.message : 'The SMTP server refused it.', code: String(code) };
    return e.code === 'ECONNECTION' || e.code === 'ETIMEDOUT' || e.code === 'EDNS' ? { status: 'not_written' } : { status: 'uncertain' };
  } finally {
    transport.close();
  }
  if (session && !session.closed && !isGoogleMailHost(login.smtpHost)) {
    const sentPath = await session.sent().catch(() => null);
    if (sentPath !== null) {
      const copy = await buildMail(mail, { ...thread, keepBcc: true });
      await session.run((client) => client.append(sentPath, copy, ['\\Seen'], new Date(now))).catch(() => undefined);
    }
  }
  return { status: 'sent', providerId: messageId };
}
