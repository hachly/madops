// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { useCallback, useEffect, useMemo, useRef, useState, type RefObject } from 'react';
import { ReadCache, useApi, useCachedToolRead, type Api } from '../api/api-context.tsx';
import type { ToolInput, ToolOutput } from '../api/tools.generated.ts';
import { ToolCallError, transportError } from '../api/tools.ts';
import { threadInput } from './types.ts';

type Backwards = 'conversations.messages.list' | 'records.timeline.list';
type Page<R> = { rows: readonly R[]; cursor: string | null };

type Message = ToolOutput<'conversations.messages.list'>['messages'][number];
type Activity = ToolOutput<'records.timeline.list'>['entries'][number];

const MESSAGES = {
  name: 'conversations.messages.list',
  page: (data: ToolOutput<'conversations.messages.list'>): Page<Message> => ({ rows: data.messages, cursor: data.cursor }),
  data: ({ rows, cursor }: Page<Message>) => ({ messages: [...rows], cursor }),
} as const;

const ACTIVITY = {
  name: 'records.timeline.list',
  page: (data: ToolOutput<'records.timeline.list'>): Page<Activity> => ({ rows: data.entries, cursor: data.cursor }),
  data: ({ rows, cursor }: Page<Activity>) => ({ entries: [...rows], cursor }),
} as const;

interface Paged<N extends Backwards, R> {
  name: N;
  page: (data: ToolOutput<N>) => Page<R>;
  data: (page: Page<R>) => ToolOutput<N>;
}

function withOlder<R extends { id: string }>(newest: Page<R>, held: Page<R> | undefined): Page<R> {
  if (!held || newest.cursor === null) return newest;
  const places = new Map(held.rows.map((m, i) => [m.id, i]));
  const meets = newest.rows.findLast((m) => places.has(m.id));
  if (!meets) return newest;
  const ids = new Set(newest.rows.map((m) => m.id));
  const older = held.rows.slice((places.get(meets.id) ?? 0) + 1).filter((m) => !ids.has(m.id));
  return older.length ? { rows: [...newest.rows, ...older], cursor: held.cursor } : newest;
}

export function placeMessage(api: Api, message: { id: string; deletedAt: string | null }): void {
  api.cache.update<ToolOutput<'conversations.messages.list'>>(MESSAGES.name, (data) => ({
    ...data,
    messages: data.messages.flatMap((m) => {
      if (m.id !== message.id) return [m];
      if (message.deletedAt !== null) return [];
      const kept = { ...m };
      delete kept.reactionRefused;
      return [{ ...kept, ...message }];
    }),
  }));
}

function useBackwards<N extends Backwards, R extends { id: string }>(list: Paged<N, R>, asks: ToolInput<N> | null) {
  const api = useApi();
  const key = ReadCache.key(list.name, asks ?? {});
  const input = useMemo(() => asks, [key]);
  const held = useCallback(() => {
    const data = api.cache.get<ToolOutput<N>>(key)?.data;
    return data && list.page(data);
  }, [api, key, list]);
  const read = useCallback(async (asked: ToolInput<N>) => list.data(withOlder(list.page(await api.call(list.name, asked)), held())), [api, held, list]);
  const { data, error, loading } = useCachedToolRead(list.name, input, read);
  const rows = useMemo<readonly R[]>(() => (data ? [...list.page(data).rows].reverse() : []), [data, list]);
  const cursor = data?.cursor ?? null;
  const older = useCallback(async () => {
    const page = list.page(await api.call(list.name, { ...(input as ToolInput<N>), cursor: cursor ?? undefined }));
    const now = held();
    if (now?.cursor !== cursor) return;
    const ids = new Set(now.rows.map((m) => m.id));
    api.cache.set(key, list.data({ rows: [...now.rows, ...page.rows.filter((m) => !ids.has(m.id))], cursor: page.cursor }));
  }, [api, key, input, cursor, held, list]);
  return { rows, cursor, loaded: data !== undefined, error, loading, older };
}

export const useThread = (conversationId: string, imported = false) => useBackwards(MESSAGES, { ...threadInput(conversationId), ...(imported && { history: true }) });

export const useImported = (contactId: string) => useBackwards(MESSAGES, { contactId, limit: 200 });

export const useActivity = (contactId: string | null, types: string[]) => useBackwards(ACTIVITY, contactId === null ? null : { recordId: contactId, types, limit: 100 });

export function useOlderOnScroll({ cursor, older }: { cursor: string | null; older: () => Promise<void> }, box: RefObject<HTMLElement | null>, atOnce: boolean) {
  const edge = useRef<HTMLDivElement>(null);
  const [error, setError] = useState<ToolCallError | null>(null);
  useEffect(() => {
    if (!edge.current || cursor === null || error) return;
    const load = () => void older().catch((caught: unknown) => setError(caught instanceof ToolCallError ? caught : transportError(true, caught)));
    if (atOnce) return load();
    const observer = new IntersectionObserver(([entry]) => {
      if (!entry?.isIntersecting) return;
      observer.disconnect();
      load();
    }, { root: box.current, rootMargin: '800px 0px 0px' });
    observer.observe(edge.current);
    return () => observer.disconnect();
  }, [cursor, error, older, box, atOnce]);
  return { edge, error, retry: () => setError(null) };
}
