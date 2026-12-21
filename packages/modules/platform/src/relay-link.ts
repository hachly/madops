// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { openSealedSecret } from '@mados/db';
import { FILES_SEAM, INSTALL_SEAM, RelayRefusal, relayConnector, relaySignIn, type RelayFilesPort, type RelayInstallPort, type RelaySignInPort, type RelayStanding, type TakenEvents } from '@mados/relay';
import type { Pool } from 'pg';
export const RELAY_CONNECTION = 'relay-connection';
export const RELAY_KEY_PURPOSE = 'platform.relay-key';
export const RELAY_OWN_PAYMENTS = 'relay-own-payments';

export async function readOwnPayments(migrator: Pool): Promise<string | null> {
  const { rows } = await migrator.query<{ id: string | null }>(
    "SELECT data->>'providerAccountId' AS id FROM platform_objects WHERE kind = $1 AND sub_account_id IS NULL AND deleted_at IS NULL AND account_id = tenancy.install_account_id() ORDER BY id DESC LIMIT 1",
    [RELAY_OWN_PAYMENTS],
  );
  return rows[0]?.id ?? null;
}

export const RELAY_PROVIDERS = ['ai', 'phone', 'email', 'networks'] as const;
export type RelayProvider = (typeof RELAY_PROVIDERS)[number];

export interface RelayConnectionData {
  status: 'connected' | 'disconnected' | 'new';
  url: string;
  keyId: string | null;
  secretId: string | null;
  installId: string | null;
  level: string | null;
  providers: Partial<Record<RelayProvider, boolean>>;
  by: string;
  at: string | null;
  pending: { nonce: string; until: string; relay?: string; returnsTo?: string }[];
}

export interface RelayLinkState {
  source: 'settings' | 'connect';
  url: string;
  key: { id: string; secret: string };
  installId: string | null;
  level: string | null;
  providers: Partial<Record<RelayProvider, boolean>>;
  accountId: string | null;
  at: string | null;
}

export interface RelayLinkOptions {
  migrator: Pool;
  fixed?: { url: string; key: { id: string; secret: string } } | null;
  defaultUrl?: string | null;
  fetch: (request: Request) => Promise<Response>;
  key: string | Buffer;
  firstAccount: () => Promise<string | null>;
  own?: Partial<Record<RelayProvider, boolean>>;
  hookBase?: string;
  now?: () => number;
  onError?: (error: unknown) => void;
}

export interface RelayLink {
  readonly options: RelayLinkOptions;
  current(): RelayLinkState | null;
  uses(provider: RelayProvider): boolean;
  serves(provider: RelayProvider, seam: string): boolean;
  refresh(): Promise<void>;
  standing(): Promise<RelayStanding | null>;
  standingNow(): RelayStanding | null;
  problem(): 'key' | 'suspended' | 'balance' | null;
  files(): RelayFilesPort | null;
  signIn(): RelaySignInPort | null;
  install(): RelayInstallPort | null;
  changed(): void;
  start(everyMs?: number): { stop(): void };
}

interface Row {
  account_id: string;
  data: RelayConnectionData;
  updated_at: Date;
  secret_id: string | null;
  sub_account_id: string | null;
  purpose: string | null;
  sealed: Buffer | null;
  key_id: string | null;
  key_sub_account_id: string | null;
  wraps: Record<string, unknown> | null;
}

const KEPT = `
  SELECT o.account_id::text, o.data, o.updated_at, s.id::text AS secret_id, s.sub_account_id::text, s.purpose, s.sealed,
         k.id::text AS key_id, k.sub_account_id::text AS key_sub_account_id, k.wraps
    FROM platform_objects o
    LEFT JOIN secrets.secrets s ON s.account_id = o.account_id AND s.id::text = o.data->>'secretId'
    LEFT JOIN secrets.data_keys k ON k.account_id = s.account_id AND k.id = s.data_key_id
   WHERE o.kind = $1 AND o.sub_account_id IS NULL AND o.deleted_at IS NULL AND o.account_id = tenancy.install_account_id()
   ORDER BY o.id DESC
   LIMIT 1`;

export async function readConnection(options: Pick<RelayLinkOptions, 'migrator'>): Promise<RelayLinkState | null> {
  const { rows } = await options.migrator.query<Row>(KEPT, [RELAY_CONNECTION]);
  const row = rows[0];
  if (!row || row.data.status !== 'connected' || row.data.keyId === null) return null;
  if (row.secret_id === null || row.sealed === null || row.purpose === null || row.key_id === null || row.wraps === null) return null;
  const secret = await openSealedSecret(
    { secretId: row.secret_id, accountId: row.account_id, subAccountId: row.sub_account_id, purpose: row.purpose, sealed: row.sealed, dataKey: { id: row.key_id, subAccountId: row.key_sub_account_id, wraps: row.wraps } },
    RELAY_KEY_PURPOSE,
  );
  return {
    source: 'connect',
    url: row.data.url,
    key: { id: row.data.keyId, secret },
    installId: row.data.installId,
    level: row.data.level,
    providers: row.data.providers,
    accountId: row.account_id,
    at: row.data.at,
  };
}

const STANDING_MS = 5 * 60_000;

export function createRelayLink(options: RelayLinkOptions): RelayLink {
  const fixed: RelayLinkState | null = options.fixed ? { source: 'settings', url: options.fixed.url, key: options.fixed.key, installId: null, level: null, providers: {}, accountId: null, at: null } : null;
  let state: RelayLinkState | null = fixed;
  let reading: Promise<void> | null = null;
  const clock = options.now === undefined ? {} : { now: options.now };
  const install = (now: RelayLinkState) => relayConnector({ url: now.url, key: now.key, fetch: options.fetch, ...clock }).seam(INSTALL_SEAM);
  let heard: { key: string; standing: RelayStanding; at: number } | null = null;
  let keyRefused: string | null = null;
  const standing = async (): Promise<RelayStanding | null> => {
    const now = state;
    if (!now) return null;
    try {
      const found = await install(now).status();
      heard = { key: now.key.id, standing: found, at: performance.now() };
      keyRefused = null;
      return found;
    } catch (error) {
      if (error instanceof RelayRefusal && error.status === 401) keyRefused = now.key.id;
      else options.onError?.(error);
      return null;
    }
  };
  let told: string | null = null;
  const tell = async (): Promise<void> => {
    const now = state;
    if (!now || options.hookBase === undefined) return;
    const mark = `${now.url}\n${now.key.id}\n${options.hookBase}`;
    if (told === mark) {
      if (heard === null || heard.key !== now.key.id || performance.now() - heard.at > STANDING_MS) await standing();
      return;
    }
    await install(now).hooks({ base: options.hookBase });
    told = mark;
    await standing();
  };
  const refresh = (): Promise<void> => {
    if (fixed) return tell().catch((error: unknown) => options.onError?.(error));
    reading ??= readConnection(options)
      .then((found) => {
        state = found;
        if (found === null) heard = null;
        return tell().catch((error: unknown) => options.onError?.(error));
      })
      .finally(() => {
        reading = null;
      });
    return reading;
  };
  const quietly = () => void refresh().catch((error: unknown) => options.onError?.(error));
  return {
    options,
    current: () => state,
    uses: (provider) => state !== null && state.providers[provider] !== false,
    serves: (provider, seam) => state !== null && state.providers[provider] !== false && heard?.key === state.key.id && heard.standing.seams.includes(seam),
    refresh,
    standing,
    standingNow: () => (state !== null && heard?.key === state.key.id ? heard.standing : null),
    files: () => (state === null ? null : relayConnector({ url: state.url, key: state.key, fetch: options.fetch, ...clock }).seam(FILES_SEAM)),
    signIn: () => (state === null ? null : relaySignIn(relayConnector({ url: state.url, key: state.key, fetch: options.fetch, ...clock }))),
    install: () => (state === null ? null : install(state)),
    problem() {
      if (state === null) return null;
      if (keyRefused === state.key.id) return 'key';
      const now = heard?.key === state.key.id ? heard.standing : null;
      if (now === null) return null;
      return now.suspended !== null ? 'suspended' : now.balanceMicros <= 0 ? 'balance' : null;
    },
    changed() {
      for (const ms of [200, 2_000]) setTimeout(quietly, ms).unref();
    },
    start(everyMs = 15_000) {
      quietly();
      const timer = setInterval(quietly, everyMs);
      timer.unref();
      return { stop: () => clearInterval(timer) };
    },
  };
}

export function either<T extends object>(link: Pick<RelayLink, 'uses'>, provider: RelayProvider, relayed: T, own: T): T {
  const now = () => (link.uses(provider) ? relayed : own);
  return new Proxy(own, { get: (_target, name) => Reflect.get(now(), name) as unknown, has: (_target, name) => Reflect.has(now(), name) });
}

const TAKEN_DAYS = 8;
const TAKING_SECONDS = 30;

export function takenRelayEvents(migrator: Pool): TakenEvents {
  let swept = 0;
  return {
    async begin(id, digest) {
      if (performance.now() - swept > 3_600_000 || swept === 0) {
        swept = performance.now();
        await migrator.query(`DELETE FROM platform_relay_events WHERE taken_at < now() - make_interval(days => $1)`, [TAKEN_DAYS]);
      }
      const made = await migrator.query('INSERT INTO platform_relay_events (id, digest) VALUES ($1, $2) ON CONFLICT (id) DO NOTHING RETURNING id', [id, digest]);
      if (made.rowCount === 1) return 'run';
      const { rows } = await migrator.query<{ digest: string; status: number | null; body: string | null }>('SELECT digest, status, body FROM platform_relay_events WHERE id = $1', [id]);
      const earlier = rows[0];
      if (!earlier) return 'running';
      if (earlier.digest !== digest) return 'different';
      if (earlier.status !== null) return { status: earlier.status, body: earlier.body ?? '' };
      const over = await migrator.query(`UPDATE platform_relay_events SET taken_at = now() WHERE id = $1 AND status IS NULL AND taken_at < now() - make_interval(secs => $2) RETURNING id`, [id, TAKING_SECONDS]);
      return over.rowCount === 1 ? 'run' : 'running';
    },
    async finish(id, answer) {
      if (answer === null) await migrator.query('DELETE FROM platform_relay_events WHERE id = $1 AND status IS NULL', [id]);
      else await migrator.query('UPDATE platform_relay_events SET status = $2, body = $3 WHERE id = $1', [id, answer.status, answer.body]);
    },
  };
}
