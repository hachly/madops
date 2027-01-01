// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { useCallback } from 'react';
import { useApi, type ReadCache } from '../../api/api-context.tsx';

export interface DialAsk {
  contactId?: string;
  fromChatId?: string;
  number?: string;
  at: number;
}

type DialListener = (ask: DialAsk) => void;

const listeners = new WeakMap<ReadCache, Set<DialListener>>();
const waiting = new WeakMap<ReadCache, DialAsk>();

export function onDial(cache: ReadCache, listener: DialListener): () => void {
  let heard = listeners.get(cache);
  if (!heard) listeners.set(cache, (heard = new Set()));
  heard.add(listener);
  const asked = waiting.get(cache);
  if (asked) {
    waiting.delete(cache);
    listener(asked);
  }
  return () => {
    heard.delete(listener);
  };
}

export function useDial(): (ask: Omit<DialAsk, 'at'>) => void {
  const api = useApi();
  return useCallback(
    (ask) => {
      const made: DialAsk = { ...ask, at: Date.now() };
      const heard = listeners.get(api.cache);
      if (heard && heard.size > 0) heard.forEach((listener) => listener(made));
      else waiting.set(api.cache, made);
    },
    [api.cache],
  );
}
