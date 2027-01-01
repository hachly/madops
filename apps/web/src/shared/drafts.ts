// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { sameValue } from '@mados/shared';
import { useParams } from '@tanstack/react-router';
import { useRef, useState } from 'react';
import { useSession } from '../api/api-context.tsx';

const kept = new Map<string, unknown>();
let owner: string | null = null;

export function draftsBelongTo(userId: string | null): void {
  if (userId === owner) return;
  kept.clear();
  owner = userId;
}

const isRecord = (x: unknown): x is Record<string, unknown> => typeof x === 'object' && x !== null && !Array.isArray(x);

export function withServer<T>(draft: T, was: T, now: T): T {
  if (sameValue(draft, was)) return now;
  if (!isRecord(draft) || !isRecord(now)) return draft;
  const before: Record<string, unknown> = isRecord(was) ? was : {};
  const keys = new Set([...Object.keys(now), ...Object.keys(draft)]);
  return Object.fromEntries([...keys].map((key) => [key, withServer(draft[key], before[key], now[key])]).filter(([, value]) => value !== undefined)) as T;
}

export function useFormKey(id: string): { key: number; becomes: (id: string) => void } {
  const [form, setForm] = useState<{ id: string; key: number; next?: string }>({ id, key: 0 });
  if (form.id !== id) setForm({ id, key: form.next === id ? form.key : form.key + 1 });
  return { key: form.key, becomes: (next) => setForm((now) => ({ ...now, next })) };
}

export interface Draft<T> {
  start: T | undefined;
  keep: (now: T) => void;
  clear: () => void;
}

export function useDraft<T>(form: string): Draft<T> {
  const { subAccountId } = useParams({ strict: false });
  const userId = useSession().session?.userId ?? null;
  draftsBelongTo(userId);
  const key = `${userId ?? ''}:${subAccountId ?? ''}:${form}`;
  const [start] = useState(() => kept.get(key) as T | undefined);
  const sent = useRef(false);
  return {
    start,
    keep: (now) => {
      if (!sent.current && userId !== null && owner === userId) kept.set(key, now);
    },
    clear: () => {
      sent.current = true;
      kept.delete(key);
    },
  };
}
