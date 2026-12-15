// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { sameValue } from '@mados/shared';
import { useCallback, useRef, useState } from 'react';
import type { Block } from './email-document.ts';

export interface Working {
  name: string;
  subject: string;
  blocks: Block[];
}

const MOST_STEPS = 200;
const TYPING_MS = 1_000;

interface Stacks {
  past: Working[];
  now: Working;
  future: Working[];
  key: string | null;
  at: number;
}

export interface History {
  now: Working;
  set: (next: Working, key?: string) => void;
  undo: () => Working | null;
  redo: () => Working | null;
  canUndo: boolean;
  canRedo: boolean;
  reset: (start: Working) => void;
}

export function useHistory(start: Working): History {
  const [stacks, setStacks] = useState<Stacks>({ past: [], now: start, future: [], key: null, at: 0 });
  const current = useRef(stacks);
  current.current = stacks;
  const apply = (next: Stacks) => {
    current.current = next;
    setStacks(next);
  };
  const set = useCallback((next: Working, key?: string) => {
    const s = current.current;
    if (sameValue(next, s.now)) return;
    const at = Date.now();
    const joins = key !== undefined && key === s.key && at - s.at < TYPING_MS;
    apply({ past: joins ? s.past : [...s.past, s.now].slice(-MOST_STEPS), now: next, future: [], key: key ?? null, at });
  }, []);
  const undo = useCallback(() => {
    const s = current.current;
    const back = s.past.at(-1);
    if (!back) return null;
    apply({ past: s.past.slice(0, -1), now: back, future: [s.now, ...s.future], key: null, at: 0 });
    return back;
  }, []);
  const redo = useCallback(() => {
    const s = current.current;
    const forward = s.future[0];
    if (!forward) return null;
    apply({ past: [...s.past, s.now], now: forward, future: s.future.slice(1), key: null, at: 0 });
    return forward;
  }, []);
  const reset = useCallback((next: Working) => apply({ past: [], now: next, future: [], key: null, at: 0 }), []);
  return { now: stacks.now, set, undo, redo, canUndo: stacks.past.length > 0, canRedo: stacks.future.length > 0, reset };
}

export interface KeptChanges extends Working {
  version: number;
  at: string;
}

const keyOf = (subAccountId: string, templateId: string) => `madops.email-builder.${subAccountId}.${templateId}`;

function isWorking(value: unknown): value is KeptChanges {
  if (value === null || typeof value !== 'object') return false;
  const v = value as Record<string, unknown>;
  return typeof v['name'] === 'string' && typeof v['subject'] === 'string' && Array.isArray(v['blocks']) && typeof v['version'] === 'number' && typeof v['at'] === 'string';
}

export function readKept(subAccountId: string, templateId: string): KeptChanges | null {
  try {
    const raw = window.localStorage.getItem(keyOf(subAccountId, templateId));
    const value: unknown = raw ? JSON.parse(raw) : null;
    return isWorking(value) ? value : null;
  } catch {
    return null;
  }
}

export function keep(subAccountId: string, templateId: string, working: Working, version: number): boolean {
  try {
    const kept: KeptChanges = { ...working, version, at: new Date().toISOString() };
    window.localStorage.setItem(keyOf(subAccountId, templateId), JSON.stringify(kept));
    return true;
  } catch {
    return false;
  }
}

export function forget(subAccountId: string, templateId: string): void {
  try {
    window.localStorage.removeItem(keyOf(subAccountId, templateId));
  } catch {
  }
}
