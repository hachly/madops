// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { useCallback, useMemo } from 'react';
import { useApi, useCachedToolRead, useToolQuery } from '../api/api-context.tsx';
import type { ToolOutput } from '../api/tools.generated.ts';
import { useReadsContacts } from '../records/list/linked-fields.ts';

export type ListedContact = Partial<ToolOutput<'contacts.list'>['contacts'][number]> & { id: string };

export function useContactPage(ids: readonly string[]) {
  const asked = [...new Set(ids)].sort();
  const { call } = useApi();
  const tool = useReadsContacts() ? 'contacts.list' : 'contacts.names';
  const read = useCallback(async (input: { ids: string[] }): Promise<{ contacts: ListedContact[] }> => {
    const page = (some: string[]): Promise<{ contacts: ListedContact[] }> => (tool === 'contacts.list' ? call(tool, { ids: some, count: false }) : call(tool, { ids: some }));
    const batch = 100;
    if (input.ids.length <= batch) return page(input.ids);
    const contacts: ListedContact[] = [];
    const parallel = 4;
    for (let start = 0; start < input.ids.length; start += batch * parallel) {
      const reads = [];
      for (let i = start; i < Math.min(start + batch * parallel, input.ids.length); i += batch) reads.push(page(input.ids.slice(i, i + batch)));
      for (const read of await Promise.allSettled(reads)) {
        if (read.status === 'rejected') throw read.reason;
        for (const contact of read.value.contacts) contacts.push(contact);
      }
    }
    return { contacts };
  }, [call, tool]);
  const list = useCachedToolRead(tool, asked.length ? { ids: asked, count: false } : null, read);
  const rows = useMemo(() => new Map((list.data?.contacts ?? []).map(c => [c.id, c])), [list.data]);
  return { rows, loading: list.loading };
}

export function useShownContact(id: string | null): { data: ListedContact | undefined; loading: boolean; error: ReturnType<typeof useToolQuery>['error'] } {
  const reads = useReadsContacts();
  const whole = useToolQuery('contacts.get', id && reads ? { id } : null);
  const names = useToolQuery('contacts.names', id && !reads ? { ids: [id] } : null);
  return reads ? whole : { data: names.data?.contacts[0], loading: names.loading, error: names.error };
}
