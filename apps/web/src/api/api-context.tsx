// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { createContext, useCallback, useContext, useEffect, useMemo, useRef, useState, type ReactNode } from 'react';
import { mayUndo } from '../records/undo.ts';
import { draftsBelongTo } from '../shared/drafts.ts';
import { cacheFor, clearCaches, FRESH_MS, ReadCache } from './read-cache.ts';
import { endSession, renewSession, type SessionStore } from './oidc.ts';
import { readSession, sameSessionUser, SESSION_KEY, writeSession, type Session } from './session.ts';
import type { ToolInput, ToolName, ToolOutput } from './tools.generated.ts';
import { createToolClient, errorOf, type ToolCallError, type CallOptions, type ChangeResult, type ToolClient, type ToolClientOptions } from './tools.ts';

export { ReadCache, forgetUnobservedEverywhere } from './read-cache.ts';

interface SessionValue {
  session: Session | null;
  setSession: (session: Session | null) => void;
  isCurrent: () => boolean;
}

const SessionContext = createContext<SessionValue | null>(null);

export function SessionProvider({ children }: { children: ReactNode }) {
  const [session, setState] = useState<Session | null>(() => readSession());
  const active = useRef(session);
  const generation = useRef(0);
  const update = useCallback((next: Session | null) => {
    if (active.current && !sameSessionUser(next, active.current)) {
      generation.current++;
      clearCaches();
    }
    active.current = next;
    setState(next);
  }, []);
  const setSession = useCallback((next: Session | null) => {
    if (next === null) {
      const ending = readSession();
      if (ending !== null) endSession(ending);
    }
    update(writeSession(next));
  }, [update]);
  useEffect(() => {
    const follow = (event: StorageEvent) => {
      if (event.key === SESSION_KEY || event.key === null) update(readSession());
    };
    window.addEventListener('storage', follow);
    return () => window.removeEventListener('storage', follow);
  }, [update]);
  const userId = session?.userId ?? null;
  useEffect(() => draftsBelongTo(userId), [userId]);
  const value = useMemo(() => {
    const id = generation.current;
    return { session, setSession, isCurrent: () => generation.current === id };
  }, [session, setSession]);
  return <SessionContext.Provider value={value}>{children}</SessionContext.Provider>;
}

export function useSession(): SessionValue {
  const value = useContext(SessionContext);
  if (!value) throw new Error('useSession needs a SessionProvider above it');
  return value;
}

export interface Api {
  session: Session;
  subAccountId: string;
  accountScope: boolean;
  tools: ToolClient;
  cache: ReadCache;
  call: <N extends ToolName>(name: N, input: ToolInput<N>, options?: CallOptions) => Promise<ToolOutput<N>>;
  change: <N extends ToolName>(name: N, input: ToolInput<N>, options?: CallOptions) => Promise<ChangeResult<ToolOutput<N>>>;
  callNamed: <T>(name: string, input: object, options?: CallOptions) => Promise<T>;
  changeNamed: <T>(name: string, input: object, options?: CallOptions) => Promise<ChangeResult<T>>;
}

const ApiContext = createContext<Api | null>(null);

export interface MemberStore extends SessionStore {
  end: () => void;
}

export function useScopedApi(session: Session, subAccountId: string | null, member?: MemberStore): Api {
  const { setSession, isCurrent } = useSession();
  const own = useRef(member);
  own.current = member;
  const current = useRef(session);
  current.current = session;
  return useMemo<Api>(() => {
    const cache = cacheFor(session, subAccountId);
    const options: ToolClientOptions = {
      baseUrl: `${window.location.origin}/api`,
      session: () => own.current || isCurrent() ? current.current : null,
      subAccountId,
      renew: async () => {
        const previous = current.current;
        const store = own.current;
        const renewed = await renewSession(previous, store);
        if ((!store && !isCurrent()) || !sameSessionUser(current.current, session)) return null;
        if (renewed) current.current = renewed;
        else if (store) {
          if ((store.read() ?? previous).token === previous.token) store.end();
        } else if (readSession()?.token === previous.token) setSession(null);
        return renewed;
      },
      ended: () => {
        endSession(current.current);
        if (own.current) return own.current.end();
        writeSession(null);
        setSession(null);
      },
      mayUndo: (tool) => mayUndo(cache, tool),
      waits: true,
    };
    const tools = createToolClient(options);
    return {
      session,
      subAccountId: subAccountId ?? '',
      accountScope: subAccountId === null,
      tools,
      cache,
      call: (name, input, options) => tools.call(name, input, options),
      change: (name, input, options) => tools.change(name, input, options),
      callNamed: (name, input, options) => tools.callNamed(name, input, options),
      changeNamed: (name, input, options) => tools.changeNamed(name, input, options),
    };
  }, [session.userId, session.host, session.via, session.operator, subAccountId, setSession]);
}

export function ApiProvider({ session, subAccountId, children, member }: { session: Session; subAccountId: string | null; children: ReactNode; member?: MemberStore }) {
  const value = useScopedApi(session, subAccountId, member);
  return <ApiContext.Provider key={JSON.stringify([session.userId, session.host, session.via, session.operator])} value={value}>{children}</ApiContext.Provider>;
}

export function useOptionalApi(): Api | null {
  return useContext(ApiContext);
}

export function useApi(): Api {
  const value = useContext(ApiContext);
  if (!value) throw new Error('useApi needs an ApiProvider above it');
  return value;
}

export interface Query<T> {
  data: T | undefined;
  error: ToolCallError | null;
  loading: boolean;
  refreshing: boolean;
  refresh: () => Promise<void>;
}

const FRESH_ON_OPEN: ReadonlySet<string> = new Set(['client-plans.change.preview', 'conversations.get', 'knowledge-bases.sources.get', 'memberships.lessons.get', 'memberships.pages.open', 'memberships.portal.home', 'memberships.visits.refund-check', 'payments.payments.get', 'sentry.projects.list', 'sites.chat-widgets.get']);

export function useToolQuery<N extends ToolName>(name: N, input: ToolInput<N> | null, refreshOnJoin = true): Query<ToolOutput<N>> {
  return useNamedToolQuery<ToolOutput<N>>(name, input, refreshOnJoin);
}

export function useNamedToolQuery<T>(name: string, input: object | null, refreshOnJoin = true): Query<T> {
  const { callNamed } = useApi();
  const read = useCallback((asked: object) => callNamed<T>(name, asked), [callNamed, name]);
  return useCachedToolRead(name, input, read, refreshOnJoin);
}

export function useCachedToolRead<I extends object, T>(name: string, input: I | null, read: (asked: I) => Promise<T>, refreshOnJoin = true, options?: { independentOfEmailDelivery: true }): Query<T> {
  const { cache } = useApi();
  const key = input === null ? null : ReadCache.key(name, input);
  const [, rerender] = useState(0);
  const [error, setError] = useState<ToolCallError | null>(null);
  const [refreshing, setRefreshing] = useState(false);
  const inputRef = useRef(input);
  inputRef.current = input;
  const request = useMemo(() => ({ cache, key, openedAt: Date.now(), answered: false, active: true, generation: 0 }), [cache, key]);
  const current = useRef(request);
  current.current = request;
  const kept = key === null ? undefined : cache.get<T>(key);
  const needsOpen = FRESH_ON_OPEN.has(name) && !request.answered && kept !== undefined && kept.at < request.openedAt;
  const entry = needsOpen ? undefined : kept;

  const refresh = useCallback(async () => {
    if (key === null || inputRef.current === null || !request.active || request !== current.current) return;
    const generation = ++request.generation;
    const latest = () => request.active && request === current.current && request.generation === generation;
    const asked = inputRef.current;
    if (generation > 1 || cache.get(key)) setRefreshing(true);
    try {
      while (latest()) {
        if (await cache.load(key, () => read(asked))) {
          request.answered = true;
          if (latest()) setError(null);
          return;
        }
      }
    } catch (caught) {
      if (latest()) setError(errorOf(caught));
    } finally {
      if (latest()) setRefreshing(false);
    }
  }, [cache, key, read, request]);

  useEffect(() => {
    setError(null);
    setRefreshing(false);
    if (key === null) return;
    request.active = true;
    const recheck = refreshOnJoin || !cache.observed(key);
    const unsubscribe = cache.subscribe(key, (invalidated) => {
      rerender((n) => n + 1);
      if (invalidated) void refresh();
    }, options);
    const latest = cache.get(key);
    if (latest !== kept) rerender((n) => n + 1);
    if (!latest || latest.at === 0 || needsOpen || (recheck && Date.now() - latest.at > FRESH_MS)) void refresh();
    return () => {
      request.active = false;
      unsubscribe();
    };
  }, [cache, key, refresh, refreshOnJoin, options, request]);

  const loading = entry === undefined && error === null;
  return { data: entry?.data, error, loading, refreshing: refreshing || (key !== null && loading), refresh };
}

export function useLiveChange(refresh: () => void): void {
  const api = useOptionalApi();
  const latest = useRef(refresh);
  latest.current = refresh;
  useEffect(() => api?.cache.onLive(() => latest.current()), [api]);
}

export function useEvery(running: boolean, refresh: () => Promise<void> | void, ms = 2_000): void {
  useEffect(() => {
    if (!running) return;
    const every = window.setInterval(() => void refresh(), ms);
    return () => window.clearInterval(every);
  }, [running, refresh, ms]);
}
