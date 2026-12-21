// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { useCallback, useEffect, useRef, useState, type MouseEvent as ReactMouseEvent, type PointerEvent as ReactPointerEvent } from 'react';

const MOUSE_FROM = 5;
const HOLD_MS = 400;
const HOLD_SLOP = 6;

export interface Dragging<O> {
  key: string;
  origin: O;
  dx: number;
  dy: number;
  x: number;
  y: number;
}

interface Press<O> {
  key: string;
  origin: O;
  pointerId: number;
  touch: boolean;
  x: number;
  y: number;
  el: HTMLElement;
  active: boolean;
  timer: number | null;
}

export interface DragOptions<O> {
  onMove: (drag: Dragging<O>) => void;
  onDrop: (drag: Dragging<O>) => void;
  onCancel: () => void;
}

export interface DragHandlers {
  onPointerDown: (event: ReactPointerEvent<HTMLElement>) => void;
  onPointerMove: (event: ReactPointerEvent<HTMLElement>) => void;
  onPointerUp: (event: ReactPointerEvent<HTMLElement>) => void;
  onPointerCancel: () => void;
  onContextMenu: (event: ReactMouseEvent<HTMLElement>) => void;
}

export function useBookingDrag<O>({ onMove, onDrop, onCancel }: DragOptions<O>) {
  const press = useRef<Press<O> | null>(null);
  const afterDrag = useRef<string | null>(null);
  const [touching, setTouching] = useState<string | null>(null);
  const callbacks = useRef({ onMove, onDrop, onCancel });
  callbacks.current = { onMove, onDrop, onCancel };

  useEffect(() => {
    const hold = (event: TouchEvent) => {
      if (press.current?.active && press.current.touch) event.preventDefault();
    };
    document.addEventListener('touchmove', hold, { passive: false });
    return () => document.removeEventListener('touchmove', hold);
  }, []);

  const clear = useCallback(() => {
    const p = press.current;
    if (p && p.timer !== null) window.clearTimeout(p.timer);
    press.current = null;
    setTouching(null);
    return p;
  }, []);

  const start = useCallback((p: Press<O>) => {
    p.active = true;
    afterDrag.current = p.key;
    try {
      p.el.setPointerCapture(p.pointerId);
    } catch {
    }
    if (p.touch) setTouching(p.key);
    callbacks.current.onMove({ key: p.key, origin: p.origin, dx: 0, dy: 0, x: p.x, y: p.y });
  }, []);

  const handlers = useCallback((key: string, origin: O): DragHandlers => ({
    onPointerDown: (event: ReactPointerEvent<HTMLElement>) => {
      afterDrag.current = null;
      const touch = event.pointerType === 'touch';
      if (!touch && event.button !== 0) return;
      clear();
      const p: Press<O> = { key, origin, pointerId: event.pointerId, touch, x: event.clientX, y: event.clientY, el: event.currentTarget, active: false, timer: null };
      press.current = p;
      if (touch) {
        p.timer = window.setTimeout(() => {
          p.timer = null;
          if (press.current === p) start(p);
        }, HOLD_MS);
      } else {
        event.currentTarget.setPointerCapture(event.pointerId);
      }
    },
    onPointerMove: (event: ReactPointerEvent<HTMLElement>) => {
      const p = press.current;
      if (!p || event.pointerId !== p.pointerId) return;
      const dx = event.clientX - p.x;
      const dy = event.clientY - p.y;
      if (!p.active) {
        const far = Math.hypot(dx, dy);
        if (p.touch) {
          if (far > HOLD_SLOP) clear();
          return;
        }
        if (far < MOUSE_FROM) return;
        start(p);
      }
      event.preventDefault();
      callbacks.current.onMove({ key: p.key, origin: p.origin, dx, dy, x: event.clientX, y: event.clientY });
    },
    onPointerUp: (event: ReactPointerEvent<HTMLElement>) => {
      const p = press.current;
      if (!p || event.pointerId !== p.pointerId) return;
      clear();
      if (p.active) callbacks.current.onDrop({ key: p.key, origin: p.origin, dx: event.clientX - p.x, dy: event.clientY - p.y, x: event.clientX, y: event.clientY });
    },
    onPointerCancel: () => {
      const p = clear();
      if (p?.active) callbacks.current.onCancel();
    },
    onContextMenu: (event: ReactMouseEvent<HTMLElement>) => {
      if (press.current?.touch) event.preventDefault();
    },
  }), [clear, start]);

  const clickEndsDrag = useCallback((key: string) => {
    if (afterDrag.current !== key) return false;
    afterDrag.current = null;
    return true;
  }, []);

  return { handlers, clickEndsDrag, touching };
}
