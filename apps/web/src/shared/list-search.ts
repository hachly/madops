// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { startTransition, useEffect, useRef, useState, type ChangeEvent, type CompositionEvent } from 'react';
import type { Filter, RecordKindConfig } from '../records/types.ts';

export function searchFilter(kind: RecordKindConfig, search: string): Filter | null {
  const words = [...new Set(search.trim().split(/\s+/u).filter(Boolean))];
  if (words.length === 0) return null;
  const each = words.map((word): Filter => ({ any: kind.searchFields.map((field) => ({ field, op: 'contains' as const, value: word })) }));
  return each.length === 1 && each[0] ? each[0] : { all: each };
}

export function useSearchQuery() {
  const [query, setQuery] = useState('');
  const timer = useRef<number | undefined>(undefined);
  const last = useRef('');
  useEffect(() => () => window.clearTimeout(timer.current), []);

  function update(text: string, complete = false) {
    window.clearTimeout(timer.current);
    const changed = Math.abs(text.length - last.current.length);
    last.current = text;
    const commit = () => startTransition(() => setQuery(text));
    if (!text || complete || changed > 1) commit();
    else timer.current = window.setTimeout(commit, text.length === 1 ? 200 : 130);
  }

  return { query, update, cancel: () => window.clearTimeout(timer.current) };
}

export function useListSearch() {
  const { query, update, cancel } = useSearchQuery();
  const ref = useRef<HTMLInputElement>(null);
  const composing = useRef(false);

  function clear() {
    if (ref.current) ref.current.value = '';
    update('');
  }

  const input = {
    ref,
    defaultValue: query,
    onCompositionStart() {
      cancel();
      composing.current = true;
    },
    onCompositionEnd(event: CompositionEvent<HTMLInputElement>) {
      composing.current = false;
      update(event.currentTarget.value, true);
    },
    onChange(event: ChangeEvent<HTMLInputElement>) {
      if (composing.current) return;
      const eventData = event.nativeEvent;
      update(event.currentTarget.value, eventData instanceof InputEvent && eventData.inputType === 'insertFromPaste');
    },
  };
  return { query, input, clear };
}
