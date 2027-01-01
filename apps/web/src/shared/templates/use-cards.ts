// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { TemplateCard, TemplateType } from '@mados/shared/templates';
import { useEffect, useState } from 'react';
import { useApi, useToolQuery } from '../../api/api-context.tsx';
import type { ToolOutput } from '../../api/tools.generated.ts';
import { errorOf, type ToolCallError } from '../../api/tools.ts';

export interface CardsRead {
  cards: TemplateCard[] | undefined;
  error: ToolCallError | null;
  refresh: () => Promise<void>;
}

export function useTemplateCards(type: TemplateType, options: { enabled: boolean; category?: string | undefined; subAccountId?: string | undefined }): CardsRead {
  const api = useApi();
  const input = options.enabled ? { type, ...(options.category ? { category: options.category } : {}), ...(options.subAccountId ? { subAccountId: options.subAccountId } : {}) } : null;
  const first = useToolQuery('templates.list', input);
  const [rest, setRest] = useState<{ after: string; cards: TemplateCard[]; error: ToolCallError | null } | null>(null);
  const firstPage = first.data;
  useEffect(() => {
    const cursor = firstPage?.nextCursor ?? null;
    if (input === null || cursor === null) return;
    let live = true;
    void (async () => {
      const more: TemplateCard[] = [];
      let next: string | null = cursor;
      try {
        while (next !== null) {
          const page: ToolOutput<'templates.list'> = await api.call('templates.list', { ...input, cursor: next });
          for (const card of page.cards) more.push(card);
          next = page.nextCursor;
        }
        if (live) setRest({ after: cursor, cards: more, error: null });
      } catch (caught) {
        if (live) setRest({ after: cursor, cards: more, error: errorOf(caught) });
      }
    })();
    return () => {
      live = false;
    };
  }, [firstPage, api]);
  if (!firstPage) return { cards: undefined, error: first.error, refresh: first.refresh };
  const cursor = firstPage.nextCursor;
  if (cursor === null) return { cards: firstPage.cards, error: null, refresh: first.refresh };
  if (rest?.after !== cursor) return { cards: undefined, error: null, refresh: first.refresh };
  return { cards: [...firstPage.cards, ...rest.cards], error: rest.error, refresh: first.refresh };
}
