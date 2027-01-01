// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { createHash, createHmac, randomBytes } from 'node:crypto';
import type { WebhookRequest, WebhookResult, WebhookSender } from './fakes-channels.ts';

export const SES_PROVIDER = 'ses';
export const MAILBOX_PROVIDER = 'mailbox';

interface Media {
  fileName: string;
  contentType: string;
  contentBase64: string;
  infected?: boolean;
}

interface WebhookOptions {
  signedBy?: string;
  signature?: 'valid' | 'wrong';
  times?: number;
}

type RecordType = 'TXT' | 'CNAME' | 'MX' | 'A';

export interface FakeDns {
  publish(records: readonly { type: string; host: string; value: string }[]): void;
  remove(type: string, host: string): void;
  lookup(type: RecordType, host: string): Promise<string[]>;
  readonly lookups: { type: string; host: string; at: string }[];
}

type MailboxProvider = 'gmail' | 'outlook' | 'imap';
type MailboxCredentials = { code: string } | { host: string; port: number; username: string; password: string; smtpHost?: string | undefined; smtpPort?: number | undefined };

export interface FakeMailboxMail {
  id: string;
  from: string;
  to: string;
  subject: string;
  text: string;
  inReplyTo?: string;
  at: string;
  pushed: boolean;
}

export interface FakeMailbox {
  signIn(provider: 'gmail' | 'outlook', address: string): string;
  imap(address: string, password?: string): { host: string; port: number; username: string; password: string };
  deliver(address: string, mail: { from: string; subject: string; text: string }, options?: { push?: boolean }): Promise<{ id: string }>;
  write(address: string, mail: { to: string; subject: string; text: string; inReplyTo?: string }): Promise<{ id: string }>;
  sentFolder(address: string): { id: string; to: string; subject: string; text: string; inReplyTo?: string }[];
  send(address: string, mail: { to: string; subject: string; text: string }): Promise<{ id: string }>;
  revoke(address: string): Promise<WebhookResult>;
  rateLimit(address: string, on: boolean): void;
  signInWith(provider: MailboxProvider, credentials: MailboxCredentials): Promise<{ ok: true; address: string; credentialRef: string } | { ok: false; reason: string }>;
  release(credentialRef: string): Promise<void>;
  readonly connections: { credentialRef: string; provider: MailboxProvider; address: string; status: 'connected' | 'revoked' | 'released' }[];
  inbox(address: string): FakeMailboxMail[];
  limited(address: string): boolean;
  readonly name: string;
  signingSecret(credentialRef: string): string;
  changes(credentialRef: string, cursor: string | null): Promise<FakeMailboxChanges>;
  reconcile(): Promise<void>;
}

export type FakeMailboxChanges =
  | { ok: true; mail: { id: string; folder: 'inbox' | 'sent'; from: string; to: string[]; subject: string; text: string; at: string }[]; cursor: string }
  | { ok: false; reason: 'rate-limited' | 'revoked' };

export interface FakeValidation {
  set(address: string, result: 'valid' | 'invalid' | 'risky'): void;
  readonly checked: { address: string; at: string }[];
  check(addresses: readonly string[]): Promise<{ address: string; result: 'valid' | 'invalid' | 'risky' | 'unknown'; reason: string | null }[]>;
}

type OwnProvider = 'ses' | 'mailgun' | 'sendgrid';

export interface FakeOwnEmail {
  keys(provider: OwnProvider, valid?: boolean): Record<string, string>;
  fail(provider: OwnProvider): void;
  accepts(provider: OwnProvider, keys: Readonly<Record<string, string>>): boolean;
}

export type SenderVerdict = 'PASS' | 'FAIL' | 'GRAY' | 'PROCESSING_FAILED';
export interface SenderVerdicts {
  spf?: SenderVerdict | null;
  dkim?: SenderVerdict | null;
  dmarc?: SenderVerdict | null;
}

export interface FakeSes {
  readonly name: string;
  signingSecret(ref: string): string;
  signed(body: string): boolean;
  report(
    email: { id: string; subAccountId?: string },
    event: 'delivered' | 'deferred' | 'bounced' | 'complained' | 'opened' | 'clicked',
    options?: WebhookOptions & { bounce?: 'mailbox-does-not-exist' | 'permanent-other' | 'temporary'; url?: string; scanner?: boolean; at?: string },
  ): Promise<WebhookResult>;
  receive(message: WebhookOptions & { from: string; to: string[]; subject: string; text?: string; html?: string; attachments?: Media[]; spam?: boolean; ref?: string; authentication?: SenderVerdicts | null }): Promise<WebhookResult>;
  readonly refs: string[];
  readonly rawStore: FakeRawStore;
  failRawStoreNext(): void;
}

export interface FakeRawStore {
  put(object: { key: string; body: string | Uint8Array; contentType?: string }): Promise<{ etag: string }>;
  get(key: string): Promise<Buffer | null>;
  readonly keys: string[];
}

const hex = (secret: string, text: string) => createHmac('sha256', secret).update(text, 'utf8').digest('hex');

const PROCESS_SES_KEY = randomBytes(24).toString('hex');
const sesRunKey = (): string => {
  const run = process.env['MADOS_E2E_RUN'];
  return run === undefined ? PROCESS_SES_KEY : hex('the fake SES of the run', run).slice(0, 48);
};
const SES_RUN_REFS: string[] = [];

export function adoptSesRefs(refs: readonly string[]): void {
  for (const ref of refs) if (!SES_RUN_REFS.includes(ref)) SES_RUN_REFS.push(ref);
}
const id = (prefix: string) => `${prefix}${randomBytes(12).toString('hex')}`;
const lower = (host: string) => host.trim().replace(/\.$/, '').toLowerCase();

export function createFakeEmailProviders(sender: () => WebhookSender | null, now: () => number = Date.now): { dns: FakeDns; mailbox: FakeMailbox; validation: FakeValidation; ownEmail: FakeOwnEmail; ses: FakeSes } {
  const records: { type: string; host: string; value: string }[] = [];
  const lookups: FakeDns['lookups'] = [];
  const dns: FakeDns = {
    lookups,
    publish(list) {
      for (const r of list) {
        const type = r.type.toUpperCase();
        const host = lower(r.host);
        if (!records.some((x) => x.type === type && x.host === host && x.value === r.value)) records.push({ type, host, value: r.value });
      }
    },
    remove(type, host) {
      const t = type.toUpperCase();
      const h = lower(host);
      for (let i = records.length - 1; i >= 0; i--) if (records[i]?.type === t && records[i]?.host === h) records.splice(i, 1);
    },
    lookup(type, host) {
      lookups.push({ type, host, at: new Date().toISOString() });
      const h = lower(host);
      return Promise.resolve(records.filter((r) => r.type === type && r.host === h).map((r) => r.value));
    },
  };

  const codes = new Map<string, { provider: 'gmail' | 'outlook'; address: string }>();
  const imapPasswords = new Map<string, string>();
  const connections: FakeMailbox['connections'] = [];
  const inboxes = new Map<string, FakeMailboxMail[]>();
  const sent = new Map<string, FakeMailboxMail[]>();
  const limits = new Set<string>();
  const IMAP_HOST = 'imap.mail.example.net';
  const seqs = new Map<string, number>();
  let seq = 0;
  const asked = new Map<string, number>();
  const mailboxSecrets = new Map<string, string>();
  const mailboxSecret = (ref: string): string => {
    let secret = mailboxSecrets.get(ref);
    if (secret === undefined) {
      secret = randomBytes(24).toString('hex');
      mailboxSecrets.set(ref, secret);
    }
    return secret;
  };
  async function notice(ref: string): Promise<void> {
    const send = sender();
    if (!send) return;
    const payload = JSON.stringify({ id: id('MN'), type: 'mailbox.changed' });
    const body = JSON.stringify({ provider: MAILBOX_PROVIDER, connection: ref, payload, signature: hex(mailboxSecret(ref), payload) });
    await send(MAILBOX_PROVIDER, (): WebhookRequest => ({ body, headers: { 'content-type': 'application/json' } }));
  }
  const live = (address: string) => connections.filter((c) => c.address === address.toLowerCase() && c.status === 'connected');
  const push = async (address: string) => {
    for (const c of live(address)) await notice(c.credentialRef);
  };
  const headOf = (address: string) => Math.max(0, ...[...listOf(inboxes, address), ...listOf(sent, address)].map((m) => seqs.get(m.id) ?? 0));
  const listOf = (map: Map<string, FakeMailboxMail[]>, address: string) => {
    const key = address.toLowerCase();
    let list = map.get(key);
    if (!list) {
      list = [];
      map.set(key, list);
    }
    return list;
  };
  const mailbox: FakeMailbox = {
    connections,
    signIn(provider, address) {
      const code = `${provider}_${randomBytes(12).toString('hex')}`;
      codes.set(code, { provider, address: address.toLowerCase() });
      return code;
    },
    imap(address, password) {
      const key = address.toLowerCase();
      let real = imapPasswords.get(key);
      if (real === undefined) {
        real = randomBytes(9).toString('base64url');
        imapPasswords.set(key, real);
      }
      return { host: IMAP_HOST, port: 993, username: key, password: password === 'wrong' ? `${real}-wrong` : (password ?? real) };
    },
    deliver(address, mail, options = {}) {
      const item: FakeMailboxMail = { id: id('MSG'), from: mail.from.toLowerCase(), to: address.toLowerCase(), subject: mail.subject, text: mail.text, at: new Date().toISOString(), pushed: options.push !== false };
      listOf(inboxes, address).push(item);
      seqs.set(item.id, ++seq);
      return (item.pushed ? push(address) : Promise.resolve()).then(() => ({ id: item.id }));
    },
    write(address, mail) {
      const item: FakeMailboxMail = {
        id: id('MSG'),
        from: address.toLowerCase(),
        to: mail.to.toLowerCase(),
        subject: mail.subject,
        text: mail.text,
        ...(mail.inReplyTo === undefined ? {} : { inReplyTo: mail.inReplyTo }),
        at: new Date().toISOString(),
        pushed: true,
      };
      listOf(sent, address).push(item);
      seqs.set(item.id, ++seq);
      return push(address).then(() => ({ id: item.id }));
    },
    send(address, mail) {
      const item: FakeMailboxMail = { id: id('MSG'), from: address.toLowerCase(), to: mail.to.toLowerCase(), subject: mail.subject, text: mail.text, at: new Date().toISOString(), pushed: false };
      listOf(sent, address).push(item);
      return Promise.resolve({ id: item.id });
    },
    sentFolder: (address) => listOf(sent, address).map((m) => ({ id: m.id, to: m.to, subject: m.subject, text: m.text, ...(m.inReplyTo === undefined ? {} : { inReplyTo: m.inReplyTo }) })),
    inbox: (address) => [...listOf(inboxes, address)],
    revoke(address) {
      const key = address.toLowerCase();
      let found: string | null = null;
      for (const c of connections) {
        if (c.address === key && c.status === 'connected') {
          c.status = 'revoked';
          found = c.credentialRef;
        }
      }
      const ref = found;
      return (ref === null ? Promise.resolve() : notice(ref)).then(() => ({ status: ref === null ? 404 : 200, externalId: ref ?? key }));
    },
    rateLimit(address, on) {
      if (on) limits.add(address.toLowerCase());
      else limits.delete(address.toLowerCase());
    },
    limited: (address) => limits.has(address.toLowerCase()),
    name: MAILBOX_PROVIDER,
    signingSecret: mailboxSecret,
    changes(credentialRef, cursor) {
      const c = connections.find((x) => x.credentialRef === credentialRef);
      if (!c || c.status !== 'connected') return Promise.resolve({ ok: false as const, reason: 'revoked' as const });
      if (limits.has(c.address)) return Promise.resolve({ ok: false as const, reason: 'rate-limited' as const });
      const from = Number(cursor ?? 0) || 0;
      asked.set(credentialRef, from);
      const mail = [
        ...listOf(inboxes, c.address).map((m) => ({ m, folder: 'inbox' as const })),
        ...listOf(sent, c.address).map((m) => ({ m, folder: 'sent' as const })),
      ]
        .filter(({ m }) => (seqs.get(m.id) ?? 0) > from)
        .sort((a, b) => (seqs.get(a.m.id) ?? 0) - (seqs.get(b.m.id) ?? 0));
      return Promise.resolve({
        ok: true as const,
        mail: mail.map(({ m, folder }) => ({ id: m.id, folder, from: m.from, to: [m.to], subject: m.subject, text: m.text, at: m.at })),
        cursor: String(Math.max(from, headOf(c.address))),
      });
    },
    async reconcile() {
      for (const c of connections.filter((x) => x.status === 'connected')) {
        if (headOf(c.address) > (asked.get(c.credentialRef) ?? 0)) await notice(c.credentialRef);
      }
    },
    signInWith(provider, credentials) {
      if (provider === 'imap') {
        if (!('host' in credentials)) return Promise.resolve({ ok: false as const, reason: 'An IMAP mailbox needs its server, port, username and password.' });
        const real = imapPasswords.get(credentials.username.toLowerCase());
        if (credentials.host !== IMAP_HOST) return Promise.resolve({ ok: false as const, reason: `The mail server ${credentials.host} could not be reached.` });
        if (real === undefined || real !== credentials.password) return Promise.resolve({ ok: false as const, reason: 'The IMAP server refused the sign-in: the username or password is wrong.' });
        const credentialRef = id('cred_');
        connections.push({ credentialRef, provider, address: credentials.username.toLowerCase(), status: 'connected' });
        return Promise.resolve({ ok: true as const, address: credentials.username.toLowerCase(), credentialRef });
      }
      if (!('code' in credentials)) return Promise.resolve({ ok: false as const, reason: `${provider === 'gmail' ? 'Gmail' : 'Outlook'} signs in with the code its own sign-in gives.` });
      const signed = codes.get(credentials.code);
      if (!signed || signed.provider !== provider) return Promise.resolve({ ok: false as const, reason: `${provider === 'gmail' ? 'Google' : 'Microsoft'} refused the sign-in: the code is not valid or has expired. Sign in again.` });
      codes.delete(credentials.code);
      const credentialRef = id('cred_');
      connections.push({ credentialRef, provider, address: signed.address, status: 'connected' });
      return Promise.resolve({ ok: true as const, address: signed.address, credentialRef });
    },
    release(credentialRef) {
      for (const c of connections) if (c.credentialRef === credentialRef) c.status = 'released';
      return Promise.resolve();
    },
  };

  const answers = new Map<string, 'valid' | 'invalid' | 'risky'>();
  const checked: FakeValidation['checked'] = [];
  const validation: FakeValidation = {
    checked,
    set(address, result) {
      answers.set(address.toLowerCase(), result);
    },
    check(addresses) {
      const out: Awaited<ReturnType<FakeValidation['check']>> = [];
      for (const raw of addresses) {
        const address = raw.toLowerCase();
        checked.push({ address, at: new Date().toISOString() });
        const [local = '', domain = ''] = address.split('@');
        const set = answers.get(address);
        if (set !== undefined) out.push({ address, result: set, reason: set === 'invalid' ? 'invalid' : null });
        else if (domain === 'timeout.test') continue;
        else if (domain === 'nowhere.invalid') out.push({ address, result: 'invalid', reason: 'invalid' });
        else if (domain === 'catchall.test') out.push({ address, result: 'risky', reason: 'catch-all' });
        else if (domain === 'unknown.test') out.push({ address, result: 'unknown', reason: null });
        else if (ROLE_NAMES.has(local)) out.push({ address, result: 'risky', reason: 'role' });
        else out.push({ address, result: 'valid', reason: null });
      }
      return Promise.resolve(out);
    },
  };

  const accepted = new Map<OwnProvider, Set<string>>();
  const failing = new Set<OwnProvider>();
  const keyNames: Record<OwnProvider, string[]> = { ses: ['accessKeyId', 'secretAccessKey', 'region'], mailgun: ['apiKey', 'domain'], sendgrid: ['apiKey'] };
  const ownEmail: FakeOwnEmail = {
    keys(provider, valid = true) {
      const keys: Record<string, string> = {};
      for (const name of keyNames[provider]) keys[name] = name === 'region' ? 'us-east-1' : name === 'domain' ? 'mg.acme.example' : `${provider}-${randomBytes(12).toString('hex')}`;
      if (valid) {
        const set = accepted.get(provider) ?? new Set<string>();
        set.add(JSON.stringify(keys));
        accepted.set(provider, set);
      }
      return keys;
    },
    fail(provider) {
      failing.add(provider);
    },
    accepts(provider, keys) {
      if (failing.has(provider)) return false;
      const wanted = Object.fromEntries(keyNames[provider].map((name) => [name, keys[name] ?? '']));
      return accepted.get(provider)?.has(JSON.stringify(wanted)) ?? false;
    },
  };

  const secrets = new Map<string, string>();
  const refs: string[] = [];
  const secretFor = (ref: string): string => {
    let secret = secrets.get(ref);
    if (secret === undefined) {
      secret = hex(sesRunKey(), ref).slice(0, 48);
      secrets.set(ref, secret);
      refs.push(ref);
      if (!SES_RUN_REFS.includes(ref)) SES_RUN_REFS.push(ref);
    }
    return secret;
  };
  async function post(ref: string, payload: string, options: WebhookOptions): Promise<number> {
    const send = sender();
    if (!send) throw new Error('the harness delivers no SES notifications: boot binds the fakes to the API');
    const key = options.signature === 'wrong' ? randomBytes(24).toString('hex') : options.signedBy !== undefined ? (secrets.get(options.signedBy) ?? secrets.get(`ses:${options.signedBy}`) ?? randomBytes(24).toString('hex')) : secretFor(ref);
    const body = JSON.stringify({ provider: SES_PROVIDER, connection: ref, payload, signature: hex(key, payload) });
    let status = 0;
    for (let i = 0; i < Math.max(options.times ?? 1, 1); i++) status = (await send(SES_PROVIDER, (): WebhookRequest => ({ body, headers: { 'content-type': 'application/json' } }))).status;
    return status;
  }
  async function postTo(ref: string | undefined, payload: string, options: WebhookOptions): Promise<number> {
    const candidates = ref !== undefined ? [ref] : [...new Set([...[...refs].reverse(), ...[...SES_RUN_REFS].reverse()])];
    if (candidates.length === 0) throw new Error('SES has no Sub-account to notify: no sending connection has asked for its secret yet');
    let status = 0;
    for (const candidate of candidates) {
      status = await post(candidate, payload, options);
      if ((status >= 200 && status < 300) || status === 429 || status >= 500) break;
    }
    return status;
  }
  const rawObjects = new Map<string, Buffer>();
  const rawKeys: string[] = [];
  let rawFailNext = false;
  const rawStore: FakeRawStore = {
    keys: rawKeys,
    put({ key, body }) {
      if (rawFailNext) {
        rawFailNext = false;
        return Promise.reject(Object.assign(new Error('Please reduce your request rate.'), { code: 'SlowDown', status: 503, retryable: true }));
      }
      const bytes = Buffer.from(body);
      rawObjects.set(key, bytes);
      rawKeys.push(key);
      return Promise.resolve({ etag: `"${createHash('md5').update(bytes).digest('hex')}"` });
    },
    get: (key) => Promise.resolve(rawObjects.get(key) ?? null),
  };

  const ses: FakeSes = {
    name: SES_PROVIDER,
    refs,
    rawStore,
    failRawStoreNext() {
      rawFailNext = true;
    },
    signingSecret: secretFor,
    signed(body) {
      const { connection, payload, signature } = JSON.parse(body) as { connection: string; payload: string; signature: string };
      return hex(secretFor(connection), payload) === signature;
    },
    async report(email, event, options = {}) {
      const eventId = id('EV');
      const at = options.at ?? new Date(now() + (options.scanner ? 500 : 0)).toISOString();
      const payload = JSON.stringify({
        id: eventId,
        type: event,
        providerId: email.id,
        at,
        ...(options.bounce === undefined ? {} : { bounce: options.bounce }),
        ...(options.url === undefined ? {} : { url: options.url }),
        ...(options.scanner === undefined ? {} : { scanner: options.scanner }),
      });
      const status = await postTo(email.subAccountId === undefined ? undefined : `ses:${email.subAccountId}`, payload, options);
      return { status, externalId: eventId };
    },
    async receive(message) {
      const messageId = id('MAIL');
      const given = message.authentication === null ? null : (message.authentication ?? {});
      const verdict = (status: SenderVerdict | null | undefined) => (status === null ? undefined : { status: status ?? 'PASS' });
      const receipt = given === null ? {} : { receipt: { spfVerdict: verdict(given.spf), dkimVerdict: verdict(given.dkim), dmarcVerdict: verdict(given.dmarc) } };
      const payload = JSON.stringify({
        id: messageId,
        type: 'received',
        ...receipt,
        mail: {
          from: message.from,
          to: message.to,
          subject: message.subject,
          text: message.text ?? '',
          ...(message.html === undefined ? {} : { html: message.html }),
          attachments: message.attachments ?? [],
          spam: message.spam === true,
        },
      });
      const status = await postTo(message.ref, payload, message);
      return { status, externalId: messageId };
    },
  };

  return { dns, mailbox, validation, ownEmail, ses };
}

const ROLE_NAMES = new Set(['info', 'admin', 'support', 'sales', 'contact', 'office', 'hello', 'noreply', 'no-reply']);
