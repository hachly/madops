// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { LiveNotice } from './live.ts';
import { sameSessionUser, type Session } from './session.ts';
import { ToolCallError } from './tools.ts';
import type { ToolName } from './tools.generated.ts';

export const FRESH_MS = 2_000;
const MAX_INACTIVE_READS = 200;

type Listener = () => void;
type Reader = (invalidated: boolean) => void;
type NoticeListener = (notice: LiveNotice | null) => void;
interface Entry {
  data: unknown;
  at: number;
  speculative?: boolean;
  source?: string;
}

const DENIED = new Set(['unauthenticated', 'forbidden', 'closed_to_surface', 'not_found']);
const toolOf = (key: string) => key.slice(0, key.indexOf(' '));
const expiredPrefetch = (entry: Entry | undefined) => entry?.speculative === true && Date.now() - entry.at > FRESH_MS;

const isPlain = (x: unknown): x is Record<string, unknown> => typeof x === 'object' && x !== null && Object.getPrototypeOf(x) === Object.prototype;

function indexRows(prev: readonly unknown[], next: readonly unknown[]): Map<string, unknown> | null {
  const rows = new Map<string, unknown>();
  const seen = new Set<string>();
  for (const item of prev) {
    if (!isPlain(item) || typeof item['id'] !== 'string' || rows.has(item['id'])) return null;
    rows.set(item['id'], item);
  }
  for (const item of next) {
    if (!isPlain(item) || typeof item['id'] !== 'string' || seen.has(item['id'])) return null;
    seen.add(item['id']);
  }
  return rows;
}

function keepEqual(prev: unknown, next: unknown): unknown {
  if (prev === next) return prev;
  if (Array.isArray(prev) && Array.isArray(next)) {
    let rows: Map<string, unknown> | null | undefined;
    const out = next.map((item: unknown, i) => {
      const at: unknown = prev[i];
      if (at === item) return item;
      if (isPlain(item) && typeof item['id'] === 'string') {
        if (rows === undefined && isPlain(at) && at['id'] !== item['id']) rows = indexRows(prev, next);
        if (rows) return keepEqual(rows.get(item['id']), item);
      }
      return keepEqual(at, item);
    });
    return out.length === prev.length && out.every((item, i) => item === prev[i]) ? prev : out;
  }
  if (isPlain(prev) && isPlain(next)) {
    const keys = Object.keys(next);
    let same = keys.length === Object.keys(prev).length;
    const out: Record<string, unknown> = { ...next };
    for (const k of keys) {
      out[k] = keepEqual(prev[k], next[k]);
      if (!Object.hasOwn(prev, k) || out[k] !== prev[k]) same = false;
    }
    return same ? prev : out;
  }
  return next;
}

const HELD_BY: Readonly<Record<string, readonly string[]>> = {
  'metrics.query': ['metrics.query-many'],
  'clients.list': ['session.boot', 'clients.trash.names'],
  'session.get': ['session.boot'],
  'brands.theme.get': ['session.boot'],
  'brands.menu.get': ['session.boot'],
};

const ASKS_OUTSIDE = new Set<string>(['sentry.projects.list', 'linear.connections.places', 'notion.connections.places', 'notion.databases.list', 'notion.databases.get'] satisfies ToolName[]);

const INDEPENDENT_OF_INBOX = new Set<string>([
  'session.boot', 'session.get', 'menu.layout.get', 'menu.pins.get', 'users.preferences.get',
  'users.list', 'auth.email-confirmation.get', 'handovers.offered', 'scripts.list', 'conversations.team-chats.list',
  'contacts.layout.get', 'custom-fields.list', 'merge-fields.list', 'own-providers.list', 'channels.list',
  'records.link-labels.list', 'links.list', 'payments.links.list',
] satisfies ToolName[]);

export const BAR_READS = ['notifications.list', 'needs-attention.list'] as const satisfies readonly ToolName[];

export type LiveChangeScope = 'all' | 'workflow' | 'email-and-message' | 'inbox';

export class ReadCache {
  readonly #entries = new Map<string, Entry>();
  readonly #listeners = new Map<string, Map<Reader, boolean>>();
  readonly #live = new Set<Listener>();
  readonly #notices = new Set<NoticeListener>();
  readonly #inflight = new Map<string, Promise<unknown>>();
  readonly #loads = new Map<string, Promise<boolean>>();
  readonly #recent = new Set<string>();

  static key(name: string, input: object): string {
    return `${name} ${JSON.stringify(input)}`;
  }

  get<T>(key: string): { data: T; at: number } | undefined {
    return this.#entry(key) as { data: T; at: number } | undefined;
  }

  #entry(key: string): Entry | undefined {
    const entry = this.#entries.get(key);
    if (expiredPrefetch(entry) && !this.observed(key)) {
      this.#forget(key);
      return;
    }
    return entry;
  }

  set(key: string, data: unknown, options?: { supersedeRead: true }): void {
    if (options?.supersedeRead && this.#loads.delete(key)) this.#inflight.delete(key);
    this.#publish(key, { data, at: Date.now() });
  }

  #publish(key: string, entry: Entry): void {
    this.#entries.set(key, { ...entry, data: keepEqual(this.#entries.get(key)?.data, entry.data) });
    this.#listeners.get(key)?.forEach((_, listener) => listener(false));
  }

  #forget(key: string): void {
    this.#entries.delete(key);
    this.#recent.delete(key);
  }

  #invalidate(key: string, entry: Entry): void {
    if ((entry.speculative || entry.source) && !this.observed(key)) return this.#forget(key);
    const expired = expiredPrefetch(entry);
    entry.at = 0;
    this.#listeners.get(key)?.forEach((_, listener) => listener(true));
    if (!expired || this.#loads.has(key) || (entry.source && this.#loads.has(entry.source))) return;
    if (this.#entries.get(key) === entry) this.#forget(key);
  }

  #deny(key: string, derived = false): void {
    this.#forget(key);
    this.#listeners.get(key)?.forEach((_, listener) => listener(derived));
    for (const [child, entry] of this.#entries) {
      if (entry.source === key) this.#deny(child, true);
    }
  }

  update<T>(name: string, change: (data: T, input: Readonly<Record<string, unknown>>) => T): void {
    for (const [key, entry] of this.#entries) {
      if (!key.startsWith(`${name} `)) continue;
      const input: unknown = JSON.parse(key.slice(name.length + 1));
      const data = change(entry.data as T, typeof input === 'object' && input !== null ? (input as Record<string, unknown>) : {});
      this.#publish(key, { ...entry, data, at: entry.speculative || entry.source ? entry.at : Date.now() });
    }
  }

  share<T>(key: string, start: () => Promise<T>): Promise<T> {
    const running = this.#inflight.get(key);
    if (running) return running as Promise<T>;
    const read = start().finally(() => {
      if (this.#inflight.get(key) === read) this.#inflight.delete(key);
    });
    this.#inflight.set(key, read);
    return read;
  }

  prepare(key: string, start: () => Promise<unknown>): void {
    const saved = this.get(key);
    if (this.observed(key) || (saved && Date.now() - saved.at <= FRESH_MS)) return;
    void this.load(key, start, true).catch(() => undefined);
  }

  load(key: string, start: () => Promise<unknown>, speculative = false): Promise<boolean> {
    const pending = this.#loads.get(key);
    if (pending) return pending;
    const published = this.share(key, start).then(
      (data) => {
        if (this.#loads.get(key) !== published) return false;
        this.#loads.delete(key);
        this.seed(key, data, speculative);
        return true;
      },
      (error: unknown) => {
        if (this.#loads.get(key) !== published) return false;
        this.#loads.delete(key);
        if (error instanceof ToolCallError && DENIED.has(error.code)) this.#deny(key);
        if (speculative) return false;
        throw error;
      },
    );
    this.#loads.set(key, published);
    return published;
  }

  async takePrepared<T>(key: string): Promise<T | undefined> {
    const pending = this.#loads.get(key);
    if (pending && !await pending) return;
    const entry = this.get<T>(key);
    if (!entry?.at || this.observed(key)) return;
    this.#forget(key);
    return Date.now() - entry.at <= FRESH_MS ? entry.data : undefined;
  }

  seed(key: string, data: unknown, speculative = false): void {
    this.#publish(key, { data, at: Date.now(), speculative });
    this.#remember(key);
  }

  seedFrom(source: string, key: string, data: unknown): void {
    const previous = this.#entry(source);
    if (!previous?.at || this.get(key)) return;
    this.#publish(key, { ...previous, data, source });
    this.#remember(key);
  }

  #remember(key: string): void {
    this.#recent.delete(key);
    this.#recent.add(key);
    this.#trim();
  }

  extend(from: string, to: string): void {
    const previous = this.get(from);
    if (!previous?.at || this.#entries.has(to)) return;
    this.#entries.set(to, { data: previous.data, at: 0, source: from });
    this.#remember(to);
  }

  #trim(): void {
    if (this.#recent.size <= MAX_INACTIVE_READS) return;
    for (const candidate of this.#recent) {
      if (this.observed(candidate) || this.#inflight.has(candidate)) continue;
      this.#forget(candidate);
      if (this.#recent.size <= MAX_INACTIVE_READS) break;
    }
  }

  forgetUnobserved(name: string): void {
    for (const key of [...this.#entries.keys()]) {
      if (key.startsWith(`${name} `) && !this.observed(key)) this.#forget(key);
    }
  }

  invalidate(...asked: string[]): void {
    const names = [...new Set(asked.flatMap((name) => [name, ...(HELD_BY[name] ?? [])]))];
    for (const key of new Set([...this.#inflight.keys(), ...this.#loads.keys()])) {
      if (names.some((name) => key.startsWith(`${name} `))) {
        this.#loads.delete(key);
        this.#inflight.delete(key);
      }
    }
    for (const [key, entry] of this.#entries) {
      if (names.some((name) => key.startsWith(`${name} `) || entry.source?.startsWith(`${name} `))) this.#invalidate(key, entry);
    }
  }

  refreshLiveReads(names: ReadonlySet<string>): ReadonlySet<string> {
    const refreshed = new Set<string>();
    for (const [key, entry] of this.#entries) {
      if (!names.has(toolOf(key)) && !(entry.source && names.has(toolOf(entry.source)))) continue;
      if (this.#inflight.has(key) || this.#loads.has(key)) continue;
      refreshed.add(key);
      this.#invalidate(key, entry);
    }
    return refreshed;
  }

  changedLive(scope: LiveChangeScope = 'all', refreshed?: ReadonlySet<string>, later: readonly ToolName[] = []): void {
    const unaffected = (key: string): boolean => {
      if (ASKS_OUTSIDE.has(toolOf(key)) || later.some((name) => key.startsWith(`${name} `))) return true;
      if (refreshed?.has(key) && (this.#loads.has(key) || this.#entries.get(key)?.at)) return true;
      if ((scope === 'inbox' || scope === 'email-and-message') && INDEPENDENT_OF_INBOX.has(toolOf(key))) return true;
      if (scope === 'workflow' && key.startsWith('calendars.list ')) return true;
      const readers = this.#listeners.get(key);
      return Boolean(scope === 'email-and-message' && readers?.size && [...readers.values()].every(Boolean));
    };
    for (const key of new Set([...this.#inflight.keys(), ...this.#loads.keys()])) {
      if (unaffected(key)) continue;
      this.#loads.delete(key);
      this.#inflight.delete(key);
    }
    for (const [key, entry] of this.#entries) {
      if (unaffected(key)) continue;
      this.#invalidate(key, entry);
    }
    this.#live.forEach((listener) => listener());
  }

  onLive(listener: Listener): () => void {
    this.#live.add(listener);
    return () => this.#live.delete(listener);
  }

  noticed(notice: LiveNotice | null): void {
    this.#notices.forEach((listener) => listener(notice));
  }

  onNotice(listener: NoticeListener): () => void {
    this.#notices.add(listener);
    return () => this.#notices.delete(listener);
  }

  observed(key: string): boolean {
    return (this.#listeners.get(key)?.size ?? 0) > 0;
  }

  subscribe(key: string, listener: Reader, options?: { independentOfEmailDelivery: true }): () => void {
    let readers = this.#listeners.get(key);
    if (!readers) this.#listeners.set(key, (readers = new Map<Reader, boolean>()));
    readers.set(listener, options?.independentOfEmailDelivery === true);
    return () => {
      readers.delete(listener);
      if (readers.size === 0 && this.#listeners.get(key) === readers) {
        this.#listeners.delete(key);
        this.#trim();
      }
    };
  }
}

const caches = new Map<string | null, ReadCache>();
let owner: Session | null = null;

export function clearCaches(): void {
  owner = null;
  caches.clear();
}

export function forgetUnobservedEverywhere(name: string): void {
  for (const cache of caches.values()) cache.forgetUnobserved(name);
}

export function cacheFor(session: Session, subAccountId: string | null): ReadCache {
  if (!sameSessionUser(owner, session)) clearCaches();
  owner = session;
  let cache = caches.get(subAccountId);
  if (!cache) caches.set(subAccountId, (cache = new ReadCache()));
  return cache;
}
