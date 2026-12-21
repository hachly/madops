// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { useCallback } from 'react';
import { ReadCache, useApi, useCachedToolRead, type Query } from '../../api/api-context.tsx';
import type { ToolInput, ToolOutput } from '../../api/tools.generated.ts';
import { PAGE } from './initial-range.ts';
import { appointmentKey } from './occurrence.ts';

type ListInput = ToolInput<'calendars.bookings.list'>;
type ListOutput = ToolOutput<'calendars.bookings.list'>;

const MOST_PAGES = 50;

const RANGE_OPTIONS = { independentOfEmailDelivery: true } as const;

export function useRangeBookings(input: ListInput | null): Query<ListOutput> {
  const api = useApi();
  const read = useCallback(async (input: ListInput & { pages?: 'all' }): Promise<ListOutput> => {
    const asked = { ...input };
    delete asked.pages;
    const bookings = new Map<string, ListOutput['bookings'][number]>();
    const busy = new Map<string, ListOutput['busy'][number]>();
    let cursor: string | null = null;
    let pages = 0;
    do {
      const request: ListInput = { ...asked, limit: PAGE, ...(cursor ? { cursor } : {}) };
      const first = cursor ? undefined : await api.cache.takePrepared<ListOutput>(ReadCache.key('calendars.bookings.list', request));
      const page: ListOutput = first ?? await api.call('calendars.bookings.list', request);
      for (const b of page.bookings) bookings.set(appointmentKey(b), b);
      for (const b of page.busy) busy.set(`${b.userId} ${b.start} ${b.end}`, b);
      cursor = page.cursor;
      pages += 1;
    } while (cursor !== null && pages < MOST_PAGES);
    return { bookings: [...bookings.values()], cursor, busy: [...busy.values()] };
  }, [api]);

  return useCachedToolRead('calendars.bookings.list', input === null ? null : { ...input, pages: 'all' as const }, read, true, RANGE_OPTIONS);
}
