// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Icon } from '@mados/ui';
import { ChevronLeft, ChevronRight } from 'lucide-react';
import { useCallback, useEffect, useMemo, useState, type ReactNode } from 'react';
import { ReadCache, useApi, useCachedToolRead, useToolQuery, type Query } from '../api/api-context.tsx';
import type { ToolInput, ToolName, ToolOutput } from '../api/tools.generated.ts';
import { useApp } from '../app-context.tsx';

export type PagedTool = { [N in ToolName]: ToolOutput<N> extends { cursor: string | null } ? (ToolInput<N> extends { cursor?: string | undefined } ? N : never) : never }[ToolName];
export type RowsKey<N extends ToolName> = { [K in keyof ToolOutput<N>]: ToolOutput<N>[K] extends readonly object[] ? K : never }[keyof ToolOutput<N>] & string;
export type RowOf<N extends ToolName, K extends RowsKey<N>> = ToolOutput<N>[K] extends readonly (infer R)[] ? R : never;

export function useCursorPages(reset: string): { cursor: string | undefined; page: number; next: (cursor: string) => void; previous: () => void } {
  const [state, setState] = useState<{ key: string; stack: string[] }>({ key: reset, stack: [] });
  const stack = state.key === reset ? state.stack : [];
  return {
    cursor: stack[stack.length - 1],
    page: stack.length + 1,
    next: (cursor) => setState({ key: reset, stack: [...stack, cursor] }),
    previous: () => setState({ key: reset, stack: stack.slice(0, -1) }),
  };
}

export function Pager({ page, nextCursor, onNext, onPrevious, testId }: { page: number; nextCursor: string | null | undefined; onNext: (cursor: string) => void; onPrevious: () => void; testId?: string }) {
  const { t, format } = useApp();
  if (page === 1 && !nextCursor) return null;
  return (
    <nav className="flex items-center justify-end gap-2 p-3" aria-label={t('shared.pages.label')} data-testid={testId}>
      <span className="text-small text-text-muted">{t('shared.pages.page', { page: format.number(page) })}</span>
      <Button size="sm" disabled={page === 1} onClick={onPrevious} data-testid={testId ? `${testId}-previous` : undefined}>
        <Icon icon={ChevronLeft} size="sm" className="rtl:-scale-x-100" />
        {t('shared.pages.previous')}
      </Button>
      <Button size="sm" disabled={!nextCursor} onClick={() => nextCursor && onNext(nextCursor)} data-testid={testId ? `${testId}-next` : undefined}>
        {t('shared.pages.next')}
        <Icon icon={ChevronRight} size="sm" className="rtl:-scale-x-100" />
      </Button>
    </nav>
  );
}

export function usePagedList<N extends PagedTool>(name: N, input: ToolInput<N> | null, testId = 'list-pages'): Query<ToolOutput<N>> & { pager: ReactNode; page: number } {
  const pages = useCursorPages(JSON.stringify([name, input]));
  const list = useToolQuery(name, input === null || pages.cursor === undefined ? input : { ...input, cursor: pages.cursor });
  const emptied = pages.page > 1 && list.data !== undefined && Object.values(list.data).every((value) => !Array.isArray(value) || value.length === 0);
  useEffect(() => {
    if (emptied) pages.previous();
  }, [emptied]);
  return { ...list, page: pages.page, pager: <Pager page={pages.page} nextCursor={list.data?.cursor} onNext={pages.next} onPrevious={pages.previous} testId={testId} /> };
}

export interface Sought<R> {
  ids: readonly string[];
  idsOf: (row: R) => readonly string[];
}

export function useWholeList<N extends PagedTool, K extends RowsKey<N>>(name: N, key: K, input: Omit<ToolInput<N>, 'cursor' | 'limit'> | null, sought?: Sought<RowOf<N, K>>): Query<ToolOutput<N>> & { rows: readonly RowOf<N, K>[]; complete: boolean } {
  type Row = RowOf<N, K>;
  const { cache, call } = useApi();
  const first = useToolQuery(name, input === null ? null : { limit: 200, ...input });
  const firstRows = first.data?.[key] as readonly Row[] | undefined;
  const missing = sought ? new Set(sought.ids) : null;
  if (missing && sought) for (const row of firstRows ?? []) for (const id of sought.idsOf(row)) missing.delete(id);
  const cursor = first.data?.cursor;
  const readRest = useCallback(
    async (asked: { input: object | null; after: string; missing: string[] | null }) => {
      const rows: Row[] = [];
      const seen = new Set<string>();
      const wanted = asked.missing ? new Set(asked.missing) : null;
      const watch = ReadCache.key(name, asked);
      let next: string | null = asked.after;
      while (next !== null && !seen.has(next) && wanted?.size !== 0) {
        if (!cache.observed(watch)) throw new DOMException('The list is no longer open.', 'AbortError');
        seen.add(next);
        const ask = { limit: 200, ...asked.input, cursor: next } as unknown as ToolInput<N>;
        const page: ToolOutput<N> = await cache.share(ReadCache.key(name, ask), () => call(name, ask));
        for (const row of page[key] as readonly Row[]) {
          rows.push(row);
          if (wanted && sought) for (const id of sought.idsOf(row)) wanted.delete(id);
        }
        next = (page as { cursor: string | null }).cursor;
      }
      return { rows, complete: next === null };
    },
    [cache, call, name, key],
  );
  const rest = useCachedToolRead(name, cursor && missing?.size !== 0 ? { input, after: cursor, missing: missing ? [...missing].sort() : null } : null, readRest);
  const restRows = rest.data?.rows;
  const rows = useMemo(() => (restRows ? [...(firstRows ?? []), ...restRows] : (firstRows ?? [])), [firstRows, restRows]);
  const complete = first.data !== undefined && (!cursor || rest.data?.complete === true);
  const settled = complete || (sought !== undefined && first.data !== undefined && (missing?.size === 0 || rest.data !== undefined));
  const data = useMemo(() => (settled && first.data ? { ...first.data, [key]: rows, cursor: null } : undefined), [settled, first.data, rows, key]);
  const error = first.error ?? rest.error;
  return { data, rows, complete, error, loading: input !== null && data === undefined && error === null, refreshing: first.refreshing || rest.refreshing, refresh: async () => void (await Promise.all([first.refresh(), rest.refresh()])) };
}
