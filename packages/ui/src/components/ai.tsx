// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { ArrowUp, Check, ChevronDown, LoaderCircle, Mic, MicOff, Square, X, type LucideIcon } from 'lucide-react';
import { useEffect, useLayoutEffect, useRef, useState, type CSSProperties, type ReactNode } from 'react';
import { cn } from '../cn.ts';
import { useDictation, type RecordedAudio } from '../recorder.ts';
import { Icon } from './basics.tsx';
import { Button } from './button.tsx';

const TALLEST = 240;

export interface ComposerChip {
  key: string;
  label: string;
  icon?: LucideIcon;
}

export interface ComposerText {
  placeholder: string;
  send: string;
  stop: string;
  removeChip: (label: string) => string;
  micStart: string;
  micStop: string;
  micCancel: string;
  nothingHeard: string;
  micWorking: string;
  listening: string;
  micBlocked: string;
  micUnavailable: string;
}

export interface AiComposerProps {
  value: string;
  onValueChange: (value: string) => void;
  onSubmit?: () => void;
  text: ComposerText;
  disabled?: boolean;
  busy?: boolean;
  onStop?: () => void;
  chips?: readonly ComposerChip[];
  onRemoveChip?: (key: string) => void;
  transcribe?: (audio: RecordedAudio) => Promise<string>;
  onDictationProblem?: (message: string) => void;
  tools?: ReactNode;
  autoFocus?: boolean;
  maxLength?: number;
  id?: string;
  placeholder?: string;
  className?: string;
  testId?: string;
  inputTestId?: string;
}

export function AiComposer({
  value,
  onValueChange,
  onSubmit,
  text,
  disabled = false,
  busy = false,
  onStop,
  chips = [],
  onRemoveChip,
  transcribe,
  onDictationProblem,
  tools,
  autoFocus = false,
  maxLength,
  id,
  placeholder,
  className,
  testId = 'composer',
  inputTestId,
}: AiComposerProps) {
  const box = useRef<HTMLTextAreaElement>(null);
  const current = useRef(value);
  current.current = value;
  const voice = useDictation({
    read: () => current.current,
    write: (next) => {
      current.current = next;
      onValueChange(next);
    },
    ...(transcribe ? { transcribe } : {}),
    ...(onDictationProblem ? { onProblem: onDictationProblem } : {}),
    field: () => box.current,
  });
  const listening = voice.state === 'listening';
  const transcribing = voice.state === 'writing';


  useLayoutEffect(() => {
    const el = box.current;
    if (!el) return;
    el.style.height = 'auto';
    el.style.height = `${Math.min(el.scrollHeight, TALLEST)}px`;
    el.style.overflowY = el.scrollHeight > TALLEST ? 'auto' : 'hidden';
  }, [value]);
  useEffect(() => {
    if (!autoFocus) return;
    const el = box.current;
    if (!el) return;
    el.focus();
    el.setSelectionRange(el.value.length, el.value.length);
  }, [autoFocus]);

  const canSend = value.trim().length > 0 && !disabled && !busy;
  const submit = () => {
    if (canSend) onSubmit?.();
  };
  const micProblem = voice.state === 'blocked' ? text.micBlocked : voice.state === 'unavailable' ? text.micUnavailable : voice.state === 'nothing-heard' ? text.nothingHeard : null;

  return (
    <div className={cn('flex flex-col gap-1.5', className)}>
      {micProblem ? (
        <p role="status" className="text-small text-warning" data-testid={`${testId}-voice-problem`}>
          {micProblem}
        </p>
      ) : null}
      <div
        className="flex cursor-text flex-col gap-1 rounded-lg border border-border-strong bg-surface px-2 pt-2 pb-1.5 shadow-xs transition-colors focus-within:border-accent focus-within:shadow-focus"
        onClick={(e) => {
          if (e.target === e.currentTarget) box.current?.focus();
        }}
      >
        {chips.length > 0 ? (
          <ul className="flex flex-wrap gap-1 px-1" aria-label={text.placeholder}>
            {chips.map((chip) => (
              <li key={chip.key} className="inline-flex h-6 max-w-full items-center gap-1 rounded-md bg-selected ps-1.5 pe-0.5 text-small text-text" data-testid={`${testId}-chip`}>
                {chip.icon ? <Icon icon={chip.icon} size="xs" className="shrink-0 text-text-accent" /> : null}
                <span className="truncate">{chip.label}</span>
                {onRemoveChip ? (
                  <button
                    type="button"
                    className="tap-area inline-flex size-5 shrink-0 items-center justify-center rounded-sm text-text-muted hover:bg-hover hover:text-text pointer-coarse:relative"
                    aria-label={text.removeChip(chip.label)}
                    onClick={() => onRemoveChip(chip.key)}
                    data-testid={`${testId}-chip-remove`}
                  >
                    <Icon icon={X} size="xs" />
                  </button>
                ) : null}
              </li>
            ))}
          </ul>
        ) : null}
        <textarea
          ref={box}
          rows={1}
          value={value}
          maxLength={maxLength}
          onChange={(e) => onValueChange(e.target.value)}
          onKeyDown={(e) => {
            if (onSubmit && e.key === 'Enter' && !e.shiftKey && !e.nativeEvent.isComposing) {
              e.preventDefault();
              submit();
            }
          }}
          id={id}
          placeholder={listening ? text.listening : transcribing ? text.micWorking : (placeholder ?? text.placeholder)}
          {...(id ? {} : { 'aria-label': text.placeholder })}
          className="min-h-6 w-full resize-none overflow-hidden border-0 bg-transparent px-1 py-0.5 text-body text-text outline-none placeholder:text-text-placeholder pointer-coarse:min-h-control"
          data-testid={inputTestId ?? `${testId}-input`}
        />
        {listening ? (
          <div className="flex items-center gap-2" data-testid={`${testId}-recording`}>
            <Button variant="ghost" size="icon-sm" aria-label={text.micCancel} title={text.micCancel} onClick={voice.cancel} data-testid={`${testId}-voice-cancel`}>
              <Icon icon={X} />
            </Button>
            <span className="flex flex-1 items-center gap-0.5" aria-hidden>
              {[0.6, 1, 0.8, 0.5, 0.9].map((weight, i) => (
                <span key={i} className="block h-4 w-1 origin-center rounded-full bg-accent transition-transform duration-100 scale-y-(--level)" style={{ '--level': String(Math.max(0.15, voice.level * weight)) } as CSSProperties} />
              ))}
            </span>
            <span className="font-mono text-small tabular-nums text-text-muted" data-testid={`${testId}-voice-time`}>
              {Math.floor(voice.elapsed / 60)}:{String(voice.elapsed % 60).padStart(2, '0')}
            </span>
            <Button variant="primary" size="icon-sm" aria-label={text.micStop} title={text.micStop} onClick={voice.stop} data-testid={`${testId}-voice`}>
              <Icon icon={Check} />
            </Button>
          </div>
        ) : (
        <div className="flex items-center gap-1">
          <div className="flex min-w-0 flex-1 items-center gap-1">{tools}</div>
          {transcribe ? (
            <Button
              variant="ghost"
              size="icon-sm"
              aria-label={text.micStart}
              title={text.micStart}
              disabled={disabled || busy || transcribing}
              onClick={() => void voice.start()}
              data-testid={`${testId}-voice`}
            >
              <Icon icon={transcribing ? LoaderCircle : voice.state === 'blocked' ? MicOff : Mic} className={cn(transcribing && 'animate-spin')} />
            </Button>
          ) : null}
          {busy && onStop ? (
            <Button variant="secondary" size="icon-sm" aria-label={text.stop} title={text.stop} onClick={onStop} data-testid={`${testId}-stop`}>
              <Icon icon={Square} />
            </Button>
          ) : onSubmit ? (
            <Button type="button" variant="primary" size="icon-sm" aria-label={text.send} title={text.send} disabled={!canSend} onClick={submit} data-testid={`${testId}-send`}>
              <Icon icon={busy ? LoaderCircle : ArrowUp} className={cn(busy && 'animate-spin')} />
            </Button>
          ) : null}
        </div>
        )}
      </div>
    </div>
  );
}

export interface ModelOption {
  key: string;
  name: string;
  description?: string | undefined;
}

export interface ModelPickerProps {
  options: readonly ModelOption[];
  value: string;
  onValueChange: (key: string) => void;
  label: string;
  disabled?: boolean;
  testId?: string;
}

export function ModelPicker({ options, value, onValueChange, label, disabled = false, testId = 'model-picker' }: ModelPickerProps) {
  const [open, setOpen] = useState(false);
  const here = useRef<HTMLDivElement>(null);
  const current = options.find((o) => o.key === value) ?? options[0];
  useEffect(() => {
    if (!open) return;
    const away = (e: PointerEvent) => {
      if (!here.current?.contains(e.target as Node)) setOpen(false);
    };
    const key = (e: KeyboardEvent) => {
      if (e.key === 'Escape') {
        e.stopPropagation();
        setOpen(false);
      }
    };
    document.addEventListener('pointerdown', away);
    document.addEventListener('keydown', key, true);
    return () => {
      document.removeEventListener('pointerdown', away);
      document.removeEventListener('keydown', key, true);
    };
  }, [open]);
  if (!current) return null;
  return (
    <div ref={here} className="relative">
      <Button
        variant="ghost"
        size="sm"
        className="gap-0.5 px-1.5 text-small text-text-secondary"
        aria-haspopup="listbox"
        aria-expanded={open}
        aria-label={`${label}: ${current.name}`}
        disabled={disabled}
        onClick={() => setOpen((v) => !v)}
        data-testid={testId}
      >
        {current.name}
        <Icon icon={ChevronDown} size="xs" />
      </Button>
      {open ? (
        <ul role="listbox" aria-label={label} className="absolute bottom-full start-0 z-10 mb-1 w-64 rounded-lg border border-border bg-surface p-1 shadow-menu" data-testid={`${testId}-menu`}>
          {options.map((option) => (
            <li key={option.key} role="option" aria-selected={option.key === current.key}>
              <button
                type="button"
                className="flex w-full items-start gap-2 rounded-md px-2 py-1.5 text-start hover:bg-hover focus-visible:bg-hover focus-visible:outline-none"
                onClick={() => {
                  onValueChange(option.key);
                  setOpen(false);
                }}
                data-testid={`${testId}-${option.key}`}
              >
                <span className="flex min-w-0 flex-1 flex-col">
                  <span className="text-body text-text">{option.name}</span>
                  {option.description ? <span className="text-small text-text-muted">{option.description}</span> : null}
                </span>
                {option.key === current.key ? <Icon icon={Check} size="sm" className="mt-0.5 text-text-accent" /> : null}
              </button>
            </li>
          ))}
        </ul>
      ) : null}
    </div>
  );
}
