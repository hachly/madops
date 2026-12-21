// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { useCallback, useMemo } from 'react';
import { useApi, useCachedToolRead } from '../api/api-context.tsx';
import type { ToolOutput } from '../api/tools.generated.ts';

export type ListedContact = ToolOutput<'contacts.list'>['contacts'][number];

export function useContactPage(ids: readonly string[]) {
  const asked = [...new Set(ids)].sort();
  const { call } = useApi();
  const read = useCallback(async (input: { ids: string[]; count: false }) => {
    const batch = 100;
    if (input.ids.length <= batch) return call('contacts.list', input);
    const contacts: ListedContact[] = [];
    const parallel = 4;
    for (let start = 0; start < input.ids.length; start += batch * parallel) {
      const reads = [];
      for (let i = start; i < Math.min(start + batch * parallel, input.ids.length); i += batch) {
        reads.push(call('contacts.list', { ids: input.ids.slice(i, i + batch), count: false }));
      }
      for (const page of await Promise.allSettled(reads)) {
        if (page.status === 'rejected') throw page.reason;
        for (const contact of page.value.contacts) contacts.push(contact);
      }
    }
    return { contacts, count: contacts.length, cursor: null, broken: [] };
  }, [call]);
  const list = useCachedToolRead('contacts.list', asked.length ? { ids: asked, count: false } : null, read);
  const rows = useMemo(() => new Map((list.data?.contacts ?? []).map(c => [c.id, c])), [list.data]);
  return { rows, loading: list.loading };
}
