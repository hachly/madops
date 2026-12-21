// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { createHash, createHmac, randomBytes, timingSafeEqual } from 'node:crypto';
import { apart, openSealedSecret, secrets, type TenantDatabase } from '@mados/db';
import { productName, type TenantContext, isEmailShaped } from '@mados/shared';
import { createLocalJWKSet, jwtVerify, type JSONWebKeySet } from 'jose';
import type pg from 'pg';
import { googleProvider, type GoogleApp } from './google.ts';
import { ProviderError, json, list, obj, str, type Fetch } from './http.ts';
import { googleAppPassword, imapProbe, imapPull, imapSend, isGoogleMailHost, openSession, verifyLogin, type ImapLogin, type ImapPolicy, type ImapSession } from './imap.ts';
import { microsoftProvider, type MicrosoftApp } from './microsoft.ts';
import { BACKFILL_DAYS, DAY_MS, type Answers, type MailProvider, type Pulled, type SendOutcome, type SyncedMail } from './types.ts';

const TOKEN_PURPOSE = 'mail-sync.refresh-token';
const IMAP_PURPOSE = 'mail-sync.imap-login';
const SESSION_RETRY_MS = 5_000;
const CLEANUP_FIRST_WAIT_MS = 30_000;
const CLEANUP_MAX_WAIT_MS = 6 * 3_600_000;
const CLEANUP_LEASE_MS = 5 * 60_000;
const SYSTEM: TenantContext['principal'] = { kind: 'system', id: 'mail-sync' };
const GOOGLE_CERTS = 'https://www.googleapis.com/oauth2/v3/certs';
const GOOGLE_ISSUERS = ['https://accounts.google.com', 'accounts.google.com'];
const RENEW_AHEAD_MS = DAY_MS;
const RENEW_JITTER_MS = 6 * 3_600_000;
const WATCH_RETRY_MS = 60_000;
const OUTAGE_WAIT_MS = 5_000;
const LIMIT_WAIT_MS = 30_000;
const BATCH = 100;
const SEND_ANSWER_MS = 2 * 60_000;
export const MAILBOX_LOOKUP_WAIT_MS = 30 * 60_000;
export const MAILBOX_SEND_TIMEOUT_MS = 20_000;

export type MailboxProvider = 'gmail' | 'outlook' | 'imap';
export type MailboxCredentials = { code: string } | { host: string; port: number; username: string; password: string; smtpHost?: string | undefined; smtpPort?: number | undefined };
export type SignInResult = { ok: true; address: string; credentialRef: string } | { ok: false; reason: string };
export type Changes =
  | { ok: true; mail: SyncedMail[]; cursor: string; more: boolean; backlog: number }
  | { ok: false; reason: 'rate-limited' | 'revoked'; detail?: string };

export interface MailboxSend {
  ref: string;
  account?: string | undefined;
  to: string;
  from?: string | undefined;
  fromName?: string | undefined;
  subject?: string | undefined;
  body: string;
  html?: string | undefined;
  cc?: readonly string[] | undefined;
  bcc?: readonly string[] | undefined;
  replyTo?: string | undefined;
  headers?: Readonly<Record<string, string>> | undefined;
  media?: readonly { fileName: string; contentType: string; contentBase64: string }[] | undefined;
  answers?: Answers | undefined;
}

export interface MailSyncOptions {
  system: pg.Pool;
  db: TenantDatabase;
  fetch: Fetch;
  google?: (GoogleApp & { push: { audience: string; serviceAccount: string } }) | undefined;
  microsoft?: MicrosoftApp | undefined;
  noticeKey: string;
  notify(body: string): Promise<void>;
  name?: string;
  now?: () => number;
  reconcileEveryMs?: number;
  keepGoogleGrant?: (ref: string) => Promise<boolean>;
  imap?: ImapPolicy | undefined;
  onError?: (error: unknown) => void;
}

interface SignInRow {
  provider_user_id: string;
  ref: string;
  sub_account_id: string;
  account_id: string;
  provider: 'gmail' | 'outlook' | 'imap';
  address: string;
  refresh_token_id: string | null;
  login_secret_id: string | null;
  status: 'live' | 'revoked' | 'released';
  watch_id: string | null;
  watch_until: Date | null;
  client_state_sha256: string | null;
  last_cursor: string | null;
  checked_at: Date | null;
  limited_until: Date | null;
  owed: boolean;
  created_at: Date;
  status_reason: string | null;
}

export interface MailSync {
  readonly name: string;
  googleWorkspaceAccess(ref: string, place: { accountId: string; subAccountId: string; userId: string }, scopes: readonly string[], force: boolean): Promise<{ userId: string; token: string } | null>;
  signIn(provider: MailboxProvider, credentials: MailboxCredentials, place?: { accountId: string; subAccountId: string | null; userId?: string | undefined }): Promise<SignInResult>;
  authorizeUrl(provider: 'gmail' | 'outlook', input: { state: string; redirectUri: string }): string | null;
  oauthClientId(provider: 'gmail' | 'outlook'): string | null;
  oauthAppName(provider: 'gmail' | 'outlook'): string | null;
  signingSecret(credentialRef: string): string;
  changes(credentialRef: string, cursor: string | null): Promise<Changes>;
  release(credentialRef: string): Promise<void>;
  backlog(credentialRef: string): number;
  reconcile(): Promise<void>;
  receive(request: Request): Promise<Response>;
  send(request: MailboxSend, options: { mayWrite: () => boolean; timeoutMs: number }): Promise<SendOutcome>;
  lookup(ref: string, options?: { attemptAt: number }): Promise<{ providerId: string } | { unknown: true } | boolean | null>;
  readonly timeoutMs: number;
  readonly retryWithoutReceipt: true;
  stop(): Promise<void>;
}

const sha256 = (text: string) => createHash('sha256').update(text, 'utf8').digest('hex');

export function createMailSync(options: MailSyncOptions): MailSync {
  const { system, db, fetch } = options;
  const name = options.name ?? 'mailbox';
  const now = options.now ?? Date.now;
  const reconcileEveryMs = options.reconcileEveryMs ?? 5 * 60_000;
  const onError = options.onError ?? (() => undefined);
  const imapPolicy: ImapPolicy = options.imap ?? {};
  const providers: Partial<Record<'gmail' | 'outlook' | 'imap', MailProvider>> = {
    ...(options.google ? { gmail: googleProvider(options.google, fetch) } : {}),
    ...(options.microsoft ? { outlook: microsoftProvider(options.microsoft, fetch) } : {}),
  };

  let tokens = new Map<string, { token: string; until: number }>();
  let refreshing = new Map<string, Promise<string>>();
  let queue = new Set<string>();
  let inFlight = new Set<string>();
  let again = new Set<string>();
  let watchRetry = new Map<string, number>();
  let keys: { set: ReturnType<typeof createLocalJWKSet>; at: number } | null = null;
  let sessions = new Map<string, Promise<ImapSession>>();
  let sessionRetry = new Map<string, number>();
  let pumping: Promise<void> | null = null;
  const tasks = new Set<Promise<unknown>>();

  function background(work: Promise<unknown>): void {
    const tracked = work.catch((error: unknown) => onError(error)).finally(() => tasks.delete(tracked));
    tasks.add(tracked);
  }

  const contextOf = (row: Pick<SignInRow, 'account_id' | 'sub_account_id'>): TenantContext => ({ accountId: row.account_id, subAccountId: row.sub_account_id, principal: SYSTEM, permissionVersion: 1 });

  const signingSecret = (ref: string) => createHmac('sha256', options.noticeKey).update(`mailbox-notice:${ref}`).digest('hex');

  async function load(ref: string): Promise<SignInRow | null> {
    const { rows } = await system.query<SignInRow>('SELECT * FROM mail_sync.sign_ins WHERE ref = $1', [ref]);
    return rows[0] ?? null;
  }

  async function markRevoked(ref: string, reason: string | null = null): Promise<void> {
    await system.query("UPDATE mail_sync.sign_ins SET status = 'revoked', status_reason = $2 WHERE ref = $1 AND status = 'live'", [ref, reason === null ? null : reason.slice(0, 1000)]);
    tokens.delete(ref);
    enqueue(ref);
  }

  async function limit(ref: string, waitMs: number): Promise<void> {
    await system.query('UPDATE mail_sync.sign_ins SET limited_until = $2, owed = true WHERE ref = $1', [ref, new Date(now() + waitMs)]);
  }

  async function refreshAccess(row: SignInRow): Promise<string> {
    const provider = providers[row.provider];
    if (!provider) throw new ProviderError('refused', `${row.provider} is not set up on this server`);
    const tokenId = row.refresh_token_id;
    const refreshToken = tokenId === null ? null : await db.withTenantClient(contextOf(row), (client) => secrets.get(client, tokenId, TOKEN_PURPOSE));
    if (refreshToken === null) throw new ProviderError('revoked', 'The sign-in keeps no refresh token.');
    const grant = await provider.refresh(refreshToken, now());
    tokens.set(row.ref, { token: grant.access, until: now() + grant.expiresInSeconds * 1000 });
    if (grant.refresh !== null && grant.refresh !== refreshToken) {
      const fresh = await db.withTenantClient(contextOf(row), (client) => secrets.put(client, { purpose: TOKEN_PURPOSE, value: grant.refresh ?? '' }));
      const { rowCount } = await system.query('UPDATE mail_sync.sign_ins SET refresh_token_id = $2 WHERE ref = $1 AND refresh_token_id IS NOT DISTINCT FROM $3', [row.ref, fresh, tokenId]);
      const drop = rowCount ? tokenId : fresh;
      if (drop !== null) await db.withTenantClient(contextOf(row), (client) => secrets.delete(client, drop));
      if (rowCount) row.refresh_token_id = fresh;
    }
    return grant.access;
  }

  async function access(row: SignInRow, force = false): Promise<string> {
    const cached = tokens.get(row.ref);
    if (!force && cached && cached.until - 60_000 > now()) return cached.token;
    const running = refreshing.get(row.ref);
    if (running) return running;
    const started = refreshAccess(row).finally(() => refreshing.delete(row.ref));
    refreshing.set(row.ref, started);
    return started;
  }

  async function withAccess<T>(row: SignInRow, work: (token: string) => Promise<T>): Promise<T> {
    try {
      return await work(await access(row));
    } catch (error) {
      if (!(error instanceof ProviderError) || error.kind !== 'unauthorized') throw error;
      tokens.delete(row.ref);
      try {
        return await work(await access(row, true));
      } catch (again) {
        if (again instanceof ProviderError && again.kind === 'unauthorized') throw new ProviderError('revoked', again.message, again.status);
        throw again;
      }
    }
  }

  async function imapLogin(row: SignInRow): Promise<ImapLogin> {
    const id = row.login_secret_id;
    const value = id === null ? null : await db.withTenantClient(contextOf(row), (client) => secrets.get(client, id, IMAP_PURPOSE));
    if (value === null) throw new ProviderError('revoked', 'The sign-in keeps no server details.');
    return JSON.parse(value) as ImapLogin;
  }

  function imapSession(row: SignInRow): Promise<ImapSession> {
    const open = sessions.get(row.ref);
    if (open) return open;
    const made: Promise<ImapSession> = imapLogin(row).then((login) =>
      openSession(login, imapPolicy, {
        onExists: () => enqueue(row.ref),
        onClose: () => {
          if (sessions.get(row.ref) === made) sessions.delete(row.ref);
        },
      }),
    );
    sessions.set(row.ref, made);
    made.then(
      () => enqueue(row.ref),
      () => {
        if (sessions.get(row.ref) === made) sessions.delete(row.ref);
      },
    );
    return made;
  }

  async function closeSession(ref: string): Promise<void> {
    const open = sessions.get(ref);
    sessions.delete(ref);
    if (open) await (await open.catch(() => null))?.close();
  }

  async function imapSessions(t: number): Promise<void> {
    if (sessions.size > 0) {
      const { rows: gone } = await system.query<{ ref: string }>(`SELECT ref FROM mail_sync.sign_ins WHERE ref = ANY ($1::text[]) AND NOT tenancy.sub_account_live(account_id, sub_account_id)`, [[...sessions.keys()]]);
      for (const row of gone) await closeSession(row.ref);
    }
    const { rows } = await system.query<SignInRow>(
      `SELECT * FROM mail_sync.sign_ins WHERE provider = 'imap' AND status = 'live' AND (limited_until IS NULL OR limited_until <= $1) AND tenancy.sub_account_live(account_id, sub_account_id)`,
      [new Date(t)],
    );
    for (const row of rows) {
      if (sessions.has(row.ref) || (sessionRetry.get(row.ref) ?? 0) > t) continue;
      background(
        imapSession(row).then(
          () => sessionRetry.delete(row.ref),
          async (error: unknown) => {
            sessionRetry.set(row.ref, t + SESSION_RETRY_MS);
            await failed(row, error);
          },
        ),
      );
    }
  }

  async function pullOf(row: SignInRow, cursor: string | null, t: number): Promise<Pulled> {
    const from = row.created_at.getTime() - BACKFILL_DAYS * DAY_MS;
    if (row.provider === 'imap') return imapPull(await imapSession(row), cursor, t, from);
    const provider = providers[row.provider];
    if (!provider) throw new ProviderError('revoked', `${row.provider} is not set up on this server`);
    return withAccess(row, (token) => provider.pull(token, cursor, t, from));
  }

  function notice(ref: string): string {
    const payload = JSON.stringify({ id: `MN${randomBytes(12).toString('hex')}`, type: 'mailbox.changed' });
    const signature = createHmac('sha256', signingSecret(ref)).update(payload, 'utf8').digest('hex');
    return JSON.stringify({ provider: name, connection: ref, payload, signature });
  }

  function enqueue(ref: string): void {
    queue.add(ref);
    pumping ??= apart(() => pump()).finally(() => {
      pumping = null;
      if (queue.size > 0) enqueue([...queue][0] ?? ref);
    });
  }

  async function pump(): Promise<void> {
    await new Promise((resolve) => setImmediate(resolve));
    while (queue.size > 0) {
      const batch = [...queue].slice(0, 8);
      for (const ref of batch) queue.delete(ref);
      await Promise.all(
        batch.map(async (ref) => {
          inFlight.add(ref);
          try {
            await options.notify(notice(ref));
          } catch (error) {
            onError(error);
          } finally {
            inFlight.delete(ref);
          }
          if (again.delete(ref)) queue.add(ref);
        }),
      );
    }
  }

  const creating = new Map<string, Promise<void>>();

  function setWatch(row: SignInRow): Promise<void> {
    if (row.watch_id !== null) return installWatch(row);
    const running = creating.get(row.ref);
    if (running) return running;
    const work = installWatch(row).finally(() => creating.delete(row.ref));
    creating.set(row.ref, work);
    return work;
  }

  async function installWatch(row: SignInRow): Promise<void> {
    const provider = providers[row.provider];
    if (!provider) return;
    const { token, watch } = await withAccess(row, async (token) => ({
      token,
      watch: await provider.watch(token, { id: row.watch_id, until: row.watch_until?.getTime() ?? null }, now()),
    }));
    // A different worker may have installed or released the subscription.
    const { rowCount } = await system.query(
      `UPDATE mail_sync.sign_ins SET watch_id = $2, watch_until = $3, client_state_sha256 = coalesce($4, client_state_sha256)
       WHERE ref = $1 AND status = 'live' AND watch_id IS NOT DISTINCT FROM $5`,
      [row.ref, watch.id, new Date(watch.until), watch.clientState === null ? null : sha256(watch.clientState), row.watch_id],
    );
    if (rowCount === 0 && row.provider === 'outlook' && watch.id !== null && watch.id !== row.watch_id && (await load(row.ref))?.watch_id !== watch.id) {
      await provider.unwatch(token, watch.id, now());
    }
    watchRetry.delete(row.ref);
  }

  async function googleKeys(force: boolean): Promise<ReturnType<typeof createLocalJWKSet>> {
    if (keys && !force && now() - keys.at < 3_600_000) return keys.set;
    const body = await json(fetch, GOOGLE_CERTS, {}, now(), "reading Google's signing keys");
    keys = { set: createLocalJWKSet(body as unknown as JSONWebKeySet), at: now() };
    return keys.set;
  }

  async function verifiedGooglePush(request: Request): Promise<boolean> {
    const push = options.google?.push;
    const bearer = /^Bearer\s+(.+)$/i.exec(request.headers.get('authorization') ?? '')?.[1]?.trim();
    if (!push || !bearer) return false;
    for (const force of [false, true]) {
      try {
        const { payload } = await jwtVerify(bearer, await googleKeys(force), { issuer: GOOGLE_ISSUERS, audience: push.audience, currentDate: new Date(now()) });
        return payload['email'] === push.serviceAccount && payload['email_verified'] === true;
      } catch (error) {
        if (!force && error instanceof Error && error.name === 'JWKSNoMatchingKey') continue;
        return false;
      }
    }
    return false;
  }

  async function gmailPush(request: Request): Promise<Response> {
    if (!(await verifiedGooglePush(request))) return new Response(null, { status: 401 });
    let address: string | undefined;
    try {
      const data = str(obj(obj(await request.json())['message'])['data']);
      address = str(obj(JSON.parse(Buffer.from(data ?? '', 'base64').toString('utf8')))['emailAddress'])?.toLowerCase();
    } catch {
      return new Response(null, { status: 400 });
    }
    if (address) {
      const { rows } = await system.query<{ ref: string }>(`SELECT ref FROM mail_sync.sign_ins WHERE provider = 'gmail' AND address = $1 AND status = 'live' AND tenancy.sub_account_live(account_id, sub_account_id)`, [address]);
      for (const row of rows) enqueue(row.ref);
    }
    return new Response(null, { status: 204 });
  }

  function clientStateMatches(row: SignInRow, given: unknown): boolean {
    if (typeof given !== 'string' || row.client_state_sha256 === null) return false;
    return timingSafeEqual(Buffer.from(sha256(given), 'hex'), Buffer.from(row.client_state_sha256, 'hex'));
  }

  async function lifecycle(row: SignInRow, event: string): Promise<void> {
    if (event === 'missed') {
      enqueue(row.ref);
      return;
    }
    try {
      await setWatch(row);
      enqueue(row.ref);
    } catch (error) {
      if (error instanceof ProviderError && error.kind === 'revoked') await markRevoked(row.ref, error.message);
      else throw error;
    }
  }

  async function graphPush(request: Request, lifecycleOnly: boolean): Promise<Response> {
    let value: unknown[];
    try {
      value = list(obj(await request.json())['value']);
    } catch {
      return new Response(null, { status: 400 });
    }
    for (const raw of value) {
      const n = obj(raw);
      const subscription = str(n['subscriptionId']);
      if (!subscription) continue;
      const { rows } = await system.query<SignInRow>(`SELECT * FROM mail_sync.sign_ins WHERE watch_id = $1 AND provider = 'outlook' AND status = 'live' AND tenancy.sub_account_live(account_id, sub_account_id)`, [subscription]);
      const row = rows[0];
      if (!row || !clientStateMatches(row, n['clientState'])) continue;
      const event = str(n['lifecycleEvent']);
      if (event !== undefined) background(lifecycle(row, event));
      else if (!lifecycleOnly) enqueue(row.ref);
    }
    return new Response(null, { status: 202 });
  }

  interface CleanupRow {
    id: string;
    ref: string;
    provider: 'gmail' | 'outlook' | 'imap';
    address: string;
    watch_id: string | null;
    sealed_id: string | null;
    sealed_account_id: string | null;
    sealed_sub_account_id: string | null;
    sealed_purpose: string | null;
    sealed: Buffer | null;
    key_id: string | null;
    key_wraps: Record<string, unknown> | null;
    attempts: number;
  }

  async function gmailGate<T>(how: 'shared' | 'alone', work: () => Promise<T>): Promise<T> {
    const key = "hashtext('mail-sync.gmail.sign-in-or-let-go')";
    const [lock, unlock] = how === 'shared' ? ['pg_advisory_lock_shared', 'pg_advisory_unlock_shared'] : ['pg_advisory_lock', 'pg_advisory_unlock'];
    const client = await system.connect();
    let broken = false;
    try {
      await client.query(`SELECT ${lock}(${key})`);
      try {
        return await work();
      } finally {
        await client.query(`SELECT ${unlock}(${key})`).catch(() => {
          broken = true;
        });
      }
    } finally {
      client.release(broken);
    }
  }

  async function letGo(job: CleanupRow): Promise<void> {
    if (job.provider === 'imap') {
      await closeSession(job.ref);
      return;
    }
    if (job.sealed === null || job.sealed_id === null || job.key_id === null || job.key_wraps === null || job.sealed_account_id === null || job.sealed_purpose === null) return;
    const provider = providers[job.provider];
    if (!provider) throw new Error(`${job.provider} is not set up on this server, so its grant cannot be given back`);
    const refresh = await openSealedSecret(
      {
        secretId: job.sealed_id,
        accountId: job.sealed_account_id,
        subAccountId: job.sealed_sub_account_id,
        purpose: job.sealed_purpose,
        sealed: job.sealed,
        dataKey: { id: job.key_id, subAccountId: job.sealed_sub_account_id, wraps: job.key_wraps },
      },
      TOKEN_PURPOSE,
    );
    let grant;
    try {
      grant = await provider.refresh(refresh, now());
    } catch (error) {
      if (error instanceof ProviderError && error.kind === 'revoked') return;
      throw error;
    }
    const access = grant.access;
    const end = async (): Promise<void> => {
      const { rows: others } = await system.query<{ ref: string }>("SELECT ref FROM mail_sync.sign_ins WHERE provider = $1 AND address = $2 AND status = 'live' AND ref <> $3", [
        job.provider,
        job.address,
        job.ref,
      ]);
      if (job.provider === 'gmail' && others.length > 0) return;
      await provider.unwatch(access, job.watch_id, now());
      if (job.provider === 'gmail' && await options.keepGoogleGrant?.(job.ref)) return;
      await provider.revoke(refresh, now());
    };
    await (job.provider === 'gmail' ? gmailGate('shared', end) : end());
  }

  async function cleanUps(t: number, ref?: string): Promise<void> {
    const { rows } = await system.query<CleanupRow>(
      `UPDATE mail_sync.cleanups SET next_try_at = $2, attempts = attempts + 1
       WHERE id IN (SELECT id FROM mail_sync.cleanups WHERE next_try_at <= $1 ${ref === undefined ? '' : 'AND ref = $3'} ORDER BY next_try_at LIMIT ${BATCH} FOR UPDATE SKIP LOCKED)
       RETURNING *`,
      [new Date(t), new Date(t + CLEANUP_LEASE_MS), ...(ref === undefined ? [] : [ref])],
    );
    for (const job of rows) {
      try {
        await letGo(job);
        await system.query('DELETE FROM mail_sync.cleanups WHERE id = $1', [job.id]);
      } catch (error) {
        const wait = Math.min(CLEANUP_MAX_WAIT_MS, CLEANUP_FIRST_WAIT_MS * 2 ** Math.min(job.attempts, 16));
        const retryAfter = error instanceof ProviderError && error.retryAfterMs !== null ? error.retryAfterMs : 0;
        await system.query('UPDATE mail_sync.cleanups SET next_try_at = $2, last_error = $3 WHERE id = $1', [
          job.id,
          new Date(now() + Math.max(wait, retryAfter)),
          (error instanceof Error ? error.message : String(error)).slice(0, 1000),
        ]);
        if (!(error instanceof ProviderError)) onError(error);
      }
    }
  }

  const jitterOf = (ref: string) => (Number.parseInt(sha256(ref).slice(0, 8), 16) / 0xffffffff) * RENEW_JITTER_MS;

  async function renewals(t: number): Promise<void> {
    const { rows } = await system.query<SignInRow>(
      `SELECT * FROM mail_sync.sign_ins WHERE status = 'live' AND provider <> 'imap' AND (limited_until IS NULL OR limited_until <= $1)
         AND (watch_until IS NULL OR watch_until < $2) AND tenancy.sub_account_live(account_id, sub_account_id) ORDER BY watch_until NULLS FIRST LIMIT ${BATCH}`,
      [new Date(t), new Date(t + RENEW_AHEAD_MS + RENEW_JITTER_MS)],
    );
    for (const row of rows) {
      if ((watchRetry.get(row.ref) ?? 0) > t) continue;
      if (row.watch_until !== null && row.watch_until.getTime() - t > RENEW_AHEAD_MS + jitterOf(row.ref)) continue;
      try {
        await setWatch(row);
      } catch (error) {
        watchRetry.set(row.ref, t + WATCH_RETRY_MS);
        await failed(row, error);
      }
    }
  }

  async function failed(row: SignInRow, error: unknown): Promise<void> {
    if (error instanceof ProviderError) {
      if (error.kind === 'revoked') return markRevoked(row.ref, error.message);
      if (error.kind === 'rate-limited') return limit(row.ref, error.retryAfterMs ?? LIMIT_WAIT_MS);
      if (error.kind === 'unavailable') return;
    }
    onError(error);
  }

  async function checks(t: number): Promise<void> {
    const { rows: owed } = await system.query<{ ref: string }>(`SELECT ref FROM mail_sync.sign_ins WHERE status = 'live' AND owed AND (limited_until IS NULL OR limited_until <= $1) AND tenancy.sub_account_live(account_id, sub_account_id) LIMIT 1000`, [
      new Date(t),
    ]);
    for (const row of owed) enqueue(row.ref);
    const { rows } = await system.query<SignInRow>(
      `SELECT * FROM mail_sync.sign_ins WHERE status = 'live' AND (limited_until IS NULL OR limited_until <= $1)
         AND (checked_at IS NULL OR checked_at < $2) AND tenancy.sub_account_live(account_id, sub_account_id) ORDER BY checked_at NULLS FIRST LIMIT ${BATCH}`,
      [new Date(t), new Date(t - reconcileEveryMs)],
    );
    for (const row of rows) {
      if (queue.has(row.ref) || inFlight.has(row.ref)) continue;
      const provider = providers[row.provider];
      if (!provider && row.provider !== 'imap') continue;
      await system.query('UPDATE mail_sync.sign_ins SET checked_at = $2 WHERE ref = $1', [row.ref, new Date(t)]);
      try {
        const changed =
          row.provider === 'imap'
            ?
              await imapProbe(await imapSession(row), row.last_cursor)
            : provider
              ? await withAccess(row, (token) => provider.probe(token, row.last_cursor, now()))
              : false;
        if (changed) enqueue(row.ref);
        else await system.query('UPDATE mail_sync.sign_ins SET synced_at = $2 WHERE ref = $1', [row.ref, new Date(now())]);
      } catch (error) {
        await failed(row, error);
      }
    }
  }

  async function imapSignIn(credentials: MailboxCredentials, place: { accountId: string; subAccountId: string | null; userId?: string | undefined } | undefined): Promise<SignInResult> {
    if (!('host' in credentials)) return { ok: false, reason: 'An IMAP mailbox needs its server, port, username and password.' };
    if (!place?.subAccountId || !place.userId) throw new Error('a mailbox signs in for a User in a Sub-account');
    const login: ImapLogin = {
      host: credentials.host.trim(),
      port: credentials.port,
      username: credentials.username.trim(),
      password: isGoogleMailHost(credentials.host) ? googleAppPassword(credentials.password) : credentials.password,
      smtpHost: (credentials.smtpHost ?? credentials.host).trim(),
      smtpPort: credentials.smtpPort ?? 587,
    };
    const port = (n: number) => Number.isInteger(n) && n > 0 && n < 65536;
    if (!port(login.port) || !port(login.smtpPort)) return { ok: false, reason: 'a port is a whole number from 1 to 65535.' };
    const address = login.username.toLowerCase();
    if (!isEmailShaped(address)) return { ok: false, reason: "give the mailbox's email address as the username." };
    const { rows: ours } = await system.query<{ ref: string }>(
      "SELECT ref FROM mail_sync.sign_ins WHERE provider = 'imap' AND address = $1 AND status = 'live' AND account_id = $2 AND sub_account_id = $3 AND user_id = $4",
      [address, place.accountId, place.subAccountId, place.userId],
    );
    for (const { ref: open } of ours) {
      sessionRetry.set(open, now() + 6 * SESSION_RETRY_MS);
      await closeSession(open);
    }
    try {
      await verifyLogin(login, imapPolicy);
    } catch (error) {
      if (error instanceof ProviderError) return { ok: false, reason: error.message };
      throw error;
    }
    const where = { accountId: place.accountId, subAccountId: place.subAccountId };
    const ref = `cred_ms_${randomBytes(16).toString('hex')}`;
    const loginId = await db.withTenantClient({ ...where, principal: SYSTEM, permissionVersion: 1 }, (client) => secrets.put(client, { purpose: IMAP_PURPOSE, value: JSON.stringify(login) }));
    await system.query(
      `INSERT INTO mail_sync.sign_ins (ref, sub_account_id, account_id, user_id, provider, address, provider_user_id, login_secret_id, created_at)
       VALUES ($1, $2, $3, $4, 'imap', $5, $6, $7, $8)`,
      [ref, where.subAccountId, where.accountId, place.userId, address, `${login.username.toLowerCase()}@${login.host.toLowerCase()}`, loginId, new Date(now())],
    );
    return { ok: true, address, credentialRef: ref };
  }

  const label = (provider: string) => (provider === 'gmail' ? 'Google' : 'Microsoft');

  return {
    name,
    signingSecret,

    async googleWorkspaceAccess(ref, place, scopes, force) {
      const { rows } = await system.query<SignInRow>(
        `SELECT * FROM mail_sync.sign_ins WHERE ref = $1 AND account_id = $2 AND sub_account_id = $3
           AND user_id = $4 AND provider = 'gmail' AND status = 'live' AND granted_scopes @> $5::text[]`,
        [ref, place.accountId, place.subAccountId, place.userId, scopes],
      );
      const row = rows[0];
      return row ? { userId: row.provider_user_id, token: await access(row, force) } : null;
    },
    authorizeUrl(provider, input) {
      return providers[provider]?.authorizeUrl(input) ?? null;
    },
    oauthClientId(provider) {
      return (provider === 'gmail' ? options.google?.clientId : options.microsoft?.clientId) ?? null;
    },
    oauthAppName(provider) {
      return provider === 'gmail' && options.google ? productName(options.google.appName) : null;
    },
    async signIn(provider, credentials, place) {
      if (provider === 'imap') return imapSignIn(credentials, place);
      if (!('code' in credentials)) return { ok: false, reason: `${provider === 'gmail' ? 'Gmail' : 'Outlook'} signs in with the code its own sign-in gives.` };
      const p = providers[provider];
      if (!p) return { ok: false, reason: `${label(provider)} sign-in is not set up on this server.` };
      if (!place?.subAccountId || !place.userId) throw new Error('a mailbox signs in for a User in a Sub-account');
      const where = { accountId: place.accountId, subAccountId: place.subAccountId };
      const userId = place.userId;
      const signed = async (): Promise<SignInResult> => {
        const grant = await p.exchange(credentials.code, now());
        const allowed = p.allows(grant.scopes);
        if (!allowed.read || !allowed.send) {
          if (grant.refresh && !(provider === 'gmail' && options.keepGoogleGrant)) await p.revoke(grant.refresh, now()).catch(() => undefined);
          return { ok: false, reason: `the sign-in must allow us to read and send mail, and it allowed ${allowed.read ? 'reading only' : allowed.send ? 'sending only' : 'neither'}. Sign in again and allow both.` };
        }
        if (grant.refresh === null) return { ok: false, reason: `${label(provider)} gave no lasting access. Sign in again.` };
        const who = await p.identify(grant.access, grant, now());
        const ref = `cred_ms_${randomBytes(16).toString('hex')}`;
        const refresh = grant.refresh;
        const tokenId = await db.withTenantClient({ ...where, principal: SYSTEM, permissionVersion: 1 }, (client) => secrets.put(client, { purpose: TOKEN_PURPOSE, value: refresh }));
        const { rows } = await system.query<SignInRow>(
          `INSERT INTO mail_sync.sign_ins (ref, sub_account_id, account_id, user_id, provider, address, provider_user_id, refresh_token_id, created_at, granted_scopes)
           VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10) RETURNING *`,
          [ref, where.subAccountId, where.accountId, userId, provider, who.address, who.userId, tokenId, new Date(now()), grant.scopes],
        );
        tokens.set(ref, { token: grant.access, until: now() + grant.expiresInSeconds * 1000 });
        const row = rows[0];
        if (row) await setWatch(row).catch((error: unknown) => failed(row, error));
        return { ok: true, address: who.address, credentialRef: ref };
      };
      try {
        return await (provider === 'gmail' ? gmailGate('alone', signed) : signed());
      } catch (error) {
        if (error instanceof ProviderError) return { ok: false, reason: error.kind === 'refused' ? error.message : `${label(provider)} could not be reached (${error.message}). Try again.` };
        throw error;
      }
    },

    async changes(ref, cursor) {
      const row = await load(ref);
      if (!row || row.status !== 'live') return { ok: false, reason: 'revoked', ...(row?.status_reason ? { detail: row.status_reason } : {}) };
      if (row.limited_until !== null && row.limited_until.getTime() > now()) {
        await system.query('UPDATE mail_sync.sign_ins SET owed = true WHERE ref = $1', [ref]);
        return { ok: false, reason: 'rate-limited' };
      }
      try {
        const t = now();
        const pulled = await pullOf(row, cursor, t);
        const matches = [...new Set(pulled.mail.flatMap((m) => m.matches))];
        const ours = new Map<string, string>();
        if (matches.length) {
          const { rows: sends } = await system.query<{ match: string; provider_id: string | null; ref: string }>(
            "SELECT match, provider_id, ref FROM mail_sync.sends WHERE sign_in = $1 AND (match = ANY ($2::text[]) OR 'id:' || provider_id = ANY ($2::text[]))",
            [ref, matches],
          );
          for (const s of sends) {
            ours.set(s.match, s.ref);
            if (s.provider_id !== null) ours.set(`id:${s.provider_id}`, s.ref);
          }
        }
        if (pulled.mail.some((m) => m.folder === 'sent' && !m.matches.some((k) => ours.has(k)))) {
          const { rows: waiting } = await system.query('SELECT 1 FROM mail_sync.sends WHERE sign_in = $1 AND provider_id IS NULL AND created_at > $2 LIMIT 1', [ref, new Date(t - SEND_ANSWER_MS)]);
          if (waiting.length) {
            await system.query('UPDATE mail_sync.sign_ins SET owed = true WHERE ref = $1', [ref]);
            return { ok: false, reason: 'rate-limited' };
          }
        }
        const mail = pulled.mail.map(({ matches: keys, ...m }): SyncedMail => {
          const mine = keys.map((k) => ours.get(k)).find((x) => x !== undefined);
          return mine === undefined ? m : { ...m, ours: mine };
        });
        await system.query('UPDATE mail_sync.sign_ins SET last_cursor = $2, checked_at = $3, synced_at = $3, owed = false, limited_until = NULL WHERE ref = $1', [ref, pulled.cursor, new Date(t)]);
        if (pulled.more) again.add(ref);
        return { ok: true, mail, cursor: pulled.cursor, more: pulled.more, backlog: pulled.backlog };
      } catch (error) {
        if (error instanceof ProviderError) {
          if (error.kind === 'revoked') {
            await system.query("UPDATE mail_sync.sign_ins SET status = 'revoked', status_reason = $2 WHERE ref = $1 AND status = 'live'", [ref, error.message.slice(0, 1000)]);
            tokens.delete(ref);
            return { ok: false, reason: 'revoked', detail: error.message };
          }
          await limit(ref, error.retryAfterMs ?? (error.kind === 'rate-limited' ? LIMIT_WAIT_MS : OUTAGE_WAIT_MS));
          if (error.kind !== 'rate-limited') onError(error);
          return { ok: false, reason: 'rate-limited' };
        }
        throw error;
      }
    },

    async release(ref) {
      const row = await load(ref);
      if (!row || row.status === 'released') return;
      await system.query("UPDATE mail_sync.sign_ins SET status = 'released', released_at = $2 WHERE ref = $1", [ref, new Date(now())]);
      queue.delete(ref);
      tokens.delete(ref);
      await cleanUps(now(), ref);
    },

    backlog: (ref) => (queue.has(ref) || inFlight.has(ref) || again.has(ref) ? 1 : 0),

    async reconcile() {
      const t = now();
      await cleanUps(t);
      await renewals(t);
      await imapSessions(t);
      await checks(t);
    },

    async receive(request) {
      const url = new URL(request.url);
      const validation = url.searchParams.get('validationToken');
      if (validation !== null) return new Response(validation, { status: 200, headers: { 'content-type': 'text/plain; charset=utf-8' } });
      if (request.method.toUpperCase() !== 'POST') return new Response(null, { status: 405 });
      const path = url.pathname.replace(/\/+$/, '');
      if (path.endsWith('/gmail')) return gmailPush(request);
      if (path.endsWith('/graph/lifecycle')) return graphPush(request, true);
      if (path.endsWith('/graph')) return graphPush(request, false);
      return new Response(null, { status: 404 });
    },

    async send(request, sendOptions) {
      const row = request.account === undefined ? null : await load(request.account);
      if (!row || row.status !== 'live') return { status: 'refused', reason: 'The mailbox is not connected: sign in to it again to send through it.' };
      const provider = providers[row.provider];
      if (!provider && row.provider !== 'imap') return { status: 'refused', reason: `${row.provider} is not set up on this server.` };
      if (row.limited_until !== null && row.limited_until.getTime() > now()) return { status: 'throttled', retryAfterSeconds: Math.ceil((row.limited_until.getTime() - now()) / 1000) };
      const record = async (match: string) => {
        await system.query(
          'INSERT INTO mail_sync.sends (sign_in, ref, match, created_at) VALUES ($1, $2, $3, $4) ON CONFLICT (sign_in, ref) DO UPDATE SET match = EXCLUDED.match, provider_id = NULL, created_at = EXCLUDED.created_at',
          [row.ref, request.ref, match, new Date(now())],
        );
      };
      const outgoing = {
        ref: request.ref,
        from: request.from ?? row.address,
        fromName: request.fromName,
        to: request.to,
        cc: request.cc,
        bcc: request.bcc,
        subject: request.subject ?? '',
        text: request.body,
        html: request.html,
        replyTo: request.replyTo,
        headers: request.headers,
        media: request.media,
        answers: request.answers,
      };
      const discard = async (match: string) => {
        await system.query('DELETE FROM mail_sync.sends WHERE sign_in = $1 AND ref = $2 AND match = $3 AND provider_id IS NULL', [row.ref, request.ref, match]);
      };
      const hooks = { record, discard, mayWrite: sendOptions.mayWrite };
      let outcome: SendOutcome;
      try {
        if (row.provider === 'imap') {
          const login = await imapLogin(row);
          const session = await imapSession(row).catch(() => null);
          outcome = await imapSend(login, imapPolicy, session, outgoing, hooks, now());
        } else if (provider) {
          outcome = await withAccess(row, (token) => provider.send(token, outgoing, hooks, now()));
        } else {
          return { status: 'refused', reason: `${row.provider} is not set up on this server.` };
        }
      } catch (error) {
        if (error instanceof ProviderError) {
          if (error.kind === 'revoked') {
            await markRevoked(row.ref, error.message);
            return { status: 'refused', reason: 'The provider withdrew our access to the mailbox: sign in to it again to send through it.' };
          }
          if (error.kind === 'rate-limited') return { status: 'throttled', ...(error.retryAfterMs === null ? {} : { retryAfterSeconds: Math.ceil(error.retryAfterMs / 1000) }) };
          return { status: 'not_written' };
        }
        throw error;
      }
      if (outcome.status === 'sent') await system.query('UPDATE mail_sync.sends SET provider_id = $3 WHERE sign_in = $1 AND ref = $2', [row.ref, request.ref, outcome.providerId]);
      return outcome;
    },

    timeoutMs: MAILBOX_SEND_TIMEOUT_MS,
    retryWithoutReceipt: true,

    async lookup(ref, lookupOptions) {
      let row: { provider_id: string | null; sign_in: string; match: string; created_at: Date } | undefined;
      try {
        ({ rows: [row] } = await system.query<{ provider_id: string | null; sign_in: string; match: string; created_at: Date }>(
          'SELECT provider_id, sign_in, match, created_at FROM mail_sync.sends WHERE ref = $1 ORDER BY created_at DESC LIMIT 1',
          [ref],
        ));
      } catch {
        return null;
      }
      if (!row) return false;
      if (row.provider_id !== null) return { providerId: row.provider_id };
      const signIn = await load(row.sign_in).catch(() => null);
      const provider = signIn ? providers[signIn.provider] : undefined;
      const messageId = row.match.startsWith('mid:') ? row.match.slice(4) : null;
      const limited = signIn?.limited_until !== null && signIn?.limited_until !== undefined && signIn.limited_until.getTime() > now();
      if (signIn && signIn.status === 'live' && !limited && provider?.find && messageId !== null) {
        const found = await withAccess(signIn, (token) => provider.find?.(token, messageId, now()) ?? Promise.resolve(null)).catch(() => null);
        if (found !== null) {
          await system.query('UPDATE mail_sync.sends SET provider_id = $3 WHERE sign_in = $1 AND ref = $2 AND provider_id IS NULL', [row.sign_in, ref, found]).catch(() => undefined);
          return { providerId: found };
        }
      }
      const since = Math.max(row.created_at.getTime(), lookupOptions?.attemptAt ?? 0);
      return now() - since < MAILBOX_LOOKUP_WAIT_MS ? null : { unknown: true };
    },

    async stop() {
      await pumping;
      await Promise.all([...tasks]);
      await Promise.all([...sessions.keys()].map((ref) => closeSession(ref)));
      sessions = new Map();
      sessionRetry = new Map();
      tokens = new Map();
      refreshing = new Map();
      queue = new Set();
      inFlight = new Set();
      again = new Set();
      watchRetry = new Map();
      keys = null;
    },
  };
}
