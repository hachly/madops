// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button } from '@mados/ui';
import { useRef, type PointerEvent as ReactPointerEvent } from 'react';

// eslint-disable-next-line design/no-raw-styles -- the signature image's ink, part of the picture the signer makes, not a UI colour
const INK = '#1f2328';
const PAD_WIDTH = 600;
const PAD_HEIGHT = 180;

type Stroke = { x: number; y: number }[];

function paint(c: CanvasRenderingContext2D, strokes: readonly Stroke[], colour: string) {
  c.strokeStyle = colour;
  c.lineWidth = 3;
  c.lineCap = 'round';
  c.lineJoin = 'round';
  for (const stroke of strokes) {
    const [first, ...rest] = stroke;
    if (!first) continue;
    c.beginPath();
    c.moveTo(first.x, first.y);
    if (rest.length === 0) c.lineTo(first.x + 0.5, first.y + 0.5);
    for (const p of rest) c.lineTo(p.x, p.y);
    c.stroke();
  }
}

export function SignaturePad({ label, clearLabel, disabled, onChange }: { label: string; clearLabel: string; disabled: boolean; onChange: (png: string | null) => void }) {
  const canvas = useRef<HTMLCanvasElement>(null);
  const strokes = useRef<Stroke[]>([]);
  const drawing = useRef(false);

  const redraw = () => {
    const el = canvas.current;
    const c = el?.getContext('2d');
    if (!el || !c) return;
    c.clearRect(0, 0, el.width, el.height);
    paint(c, strokes.current, getComputedStyle(el).color);
  };
  const at = (e: ReactPointerEvent<HTMLCanvasElement>) => {
    const el = e.currentTarget;
    const box = el.getBoundingClientRect();
    return { x: ((e.clientX - box.left) / box.width) * el.width, y: ((e.clientY - box.top) / box.height) * el.height };
  };
  const finish = () => {
    if (!drawing.current) return;
    drawing.current = false;
    const out = document.createElement('canvas');
    out.width = PAD_WIDTH;
    out.height = PAD_HEIGHT;
    const c = out.getContext('2d');
    if (!c) return;
    paint(c, strokes.current, INK);
    onChange(out.toDataURL('image/png'));
  };
  const clear = () => {
    strokes.current = [];
    redraw();
    onChange(null);
  };

  return (
    <div className="flex flex-col gap-1">
      <canvas
        ref={canvas}
        width={PAD_WIDTH}
        height={PAD_HEIGHT}
        role="img"
        aria-label={label}
        className="h-auto w-full cursor-crosshair touch-none rounded-md border border-border-strong bg-surface text-text"
        data-testid="signature-pad"
        onPointerDown={(e) => {
          if (disabled) return;
          e.currentTarget.setPointerCapture(e.pointerId);
          drawing.current = true;
          strokes.current.push([at(e)]);
          redraw();
        }}
        onPointerMove={(e) => {
          if (!drawing.current) return;
          strokes.current.at(-1)?.push(at(e));
          redraw();
        }}
        onPointerUp={finish}
        onPointerCancel={finish}
      />
      <div className="flex items-center justify-end gap-2">
        <Button variant="ghost" size="sm" onClick={clear} disabled={disabled}>
          {clearLabel}
        </Button>
      </div>
    </div>
  );
}
