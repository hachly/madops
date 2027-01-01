// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { LucideIcon } from 'lucide-react';
import { ArrowDownRight, ArrowUpRight, Upload } from 'lucide-react';
import { type DragEvent, type ReactNode, useId, useRef, useState } from 'react';
import { cn } from '../cn.ts';
import { Icon } from './basics.tsx';

export interface StatProps {
  label: string;
  value: string;
  change?: { text: string; direction: 'up' | 'down'; tone: 'good' | 'bad' | 'neutral' };
  hint?: string;
  icon?: LucideIcon;
  loading?: boolean;
  interactive?: boolean;
  className?: string;
}

export function Stat({ label, value, change, hint, icon, loading = false, interactive = false, className }: StatProps) {
  return (
    <div data-slot="stat" className={cn('@container flex min-w-0 flex-col gap-1 rounded-lg border border-border bg-surface p-4', interactive && 'transition-colors hover:bg-hover', className)}>
      <div className="flex items-center gap-1.5 text-small text-text-muted">
        {icon ? <Icon icon={icon} size="sm" /> : null}
        <span className="truncate">{label}</span>
      </div>
      {loading ? (
        <span aria-busy className="h-control w-24 animate-pulse rounded-sm bg-chip" />
      ) : (
        <span className="text-title-md wrap-anywhere text-text tabular-nums @[11rem]:text-figure">{value}</span>
      )}
      {change || hint ? (
        <div className="flex items-center gap-2 text-small">
          {change ? (
            <span
              className={cn(
                'inline-flex items-center gap-0.5 font-mono text-mono-small',
                change.tone === 'good' && 'text-success',
                change.tone === 'bad' && 'text-danger',
                change.tone === 'neutral' && 'text-text-muted',
              )}
            >
              <Icon icon={change.direction === 'up' ? ArrowUpRight : ArrowDownRight} size="xs" />
              {change.text}
            </span>
          ) : null}
          {hint ? <span className="min-w-0 text-text-muted">{hint}</span> : null}
        </div>
      ) : null}
    </div>
  );
}

export interface FileDropProps {
  onFiles: (files: File[]) => void;
  accept?: string;
  multiple?: boolean;
  disabled?: boolean;
  text: { choose: string; hint?: string };
  children?: ReactNode;
  className?: string;
}

export function FileDrop({ onFiles, accept, multiple = false, disabled = false, text, children, className }: FileDropProps) {
  const input = useRef<HTMLInputElement>(null);
  const hintId = useId();
  const [over, setOver] = useState(false);
  const take = (list: FileList | null) => {
    const files = list ? Array.from(list) : [];
    if (files.length > 0) onFiles(multiple ? files : files.slice(0, 1));
  };
  const onDrop = (event: DragEvent<HTMLButtonElement>) => {
    event.preventDefault();
    setOver(false);
    if (!disabled) take(event.dataTransfer.files);
  };
  return (
    <div data-slot="file-drop" className={cn('flex flex-col gap-2', className)}>
      <button
        type="button"
        disabled={disabled}
        aria-describedby={text.hint ? hintId : undefined}
        onClick={() => input.current?.click()}
        onDragOver={(e) => {
          e.preventDefault();
          setOver(true);
        }}
        onDragLeave={() => setOver(false)}
        onDrop={onDrop}
        className={cn(
          'flex min-h-28 w-full flex-col items-center justify-center gap-1.5 rounded-md border border-dashed border-border-strong bg-surface-subtle px-4 py-5 text-center transition-colors hover:border-border-control disabled:cursor-not-allowed disabled:opacity-50',
          over && 'border-accent bg-accent-soft',
        )}
      >
        <Icon icon={Upload} className="text-text-muted" />
        <span className="text-body-medium text-text">{text.choose}</span>
        {text.hint ? (
          <span id={hintId} className="text-small text-text-muted">
            {text.hint}
          </span>
        ) : null}
      </button>
      <input
        ref={input}
        type="file"
        tabIndex={-1}
        aria-hidden
        className="sr-only"
        accept={accept}
        multiple={multiple}
        onChange={(e) => {
          take(e.target.files);
          e.target.value = '';
        }}
      />
      {children}
    </div>
  );
}
