// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { createElement, lazy, useEffect, useRef, useState, type ComponentType } from 'react';
import { deferred, type Deferred } from './deferred.ts';

export function preloadable<Props extends object>(load: (() => Promise<ComponentType<Props>>) | Deferred<ComponentType<Props>>) {
  const { read, prepare, current } = typeof load === 'function' ? deferred(load) : load;
  const Lazy = lazy(async () => ({ default: await read() }));
  function View(props: Props) {
    // Keep the same component for the life of the editor, including its selection.
    const [Component] = useState(() => current() ?? Lazy);
    return createElement<Props>(Component, props);
  }
  return { View, prepare };
}

export function savingData(): boolean {
  return (navigator as Navigator & { connection?: { saveData?: boolean } }).connection?.saveData === true;
}

export function useIdleScreen(ready: boolean, load: (() => void | Promise<unknown>) | undefined): void {
  useEffect(() => {
    if (!ready || !load || savingData()) return;
    const prepare = () => void load()?.catch(() => undefined);
    let idle: number | undefined;
    const timer = window.setTimeout(() => {
      if (window.requestIdleCallback) idle = window.requestIdleCallback(prepare);
      else prepare();
    }, 150);
    return () => {
      window.clearTimeout(timer);
      if (idle !== undefined) window.cancelIdleCallback(idle);
    };
  }, [ready, load]);
}

export function usePrepareOnIntent(prepare: (() => void) | null, delay = 80) {
  const timer = useRef<number>(undefined);
  const hovering = useRef(false);
  const cancel = () => {
    hovering.current = false;
    window.clearTimeout(timer.current);
  };
  useEffect(() => cancel, [prepare]);
  const now = () => {
    window.clearTimeout(timer.current);
    prepare?.();
  };
  const wait = () => {
    cancel();
    if (prepare && !savingData()) timer.current = window.setTimeout(now, delay);
  };
  const move = () => {
    if (hovering.current) return;
    wait();
    hovering.current = true;
  };
  return { onPointerMove: move, onPointerLeave: cancel, onFocus: wait, onBlur: cancel, onPointerDown: now };
}
