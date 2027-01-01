// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { LucideIcon } from 'lucide-react';
import { Check, ChevronDown, Search } from 'lucide-react';
import { Popover as PopoverPrimitive } from 'radix-ui';
import { Fragment, type KeyboardEvent, type ReactElement, type ReactNode, useId, useMemo, useState } from 'react';
import { cn } from '../cn.ts';
import { Icon } from './basics.tsx';
import { rankCommands } from './command-filter.ts';

export interface ComboboxOption {
  id: string;
  label: string;
  hint?: string;
  keywords?: readonly string[];
  icon?: LucideIcon;
  lead?: ReactNode;
  section?: string;
}

export interface ComboboxProps {
  options: readonly ComboboxOption[];
  value: string | null;
  onValueChange: (id: string | null) => void;
  text: { label: string; placeholder: string; search: string; empty: string; loading?: string; clear?: string };
  onQueryChange?: (query: string) => void;
  onOpen?: () => void;
  onClose?: () => void;
  loading?: boolean;
  valueLabel?: string;
  footer?: ReactNode;
  trigger?: ReactElement;
  disabled?: boolean;
  className?: string;
  id?: string;
  testId?: string;
}

export function Combobox({ options, value, onValueChange, text, onQueryChange, onOpen, onClose, loading = false, valueLabel, footer, trigger, disabled, className, id, testId }: ComboboxProps) {
  const [open, setOpen] = useState(false);
  const [query, setQuery] = useState('');
  const [active, setActive] = useState(0);
  const listId = useId();
  const results = useMemo(() => {
    if (!onQueryChange) return rankCommands(options, query).sort((a, b) => Number(Boolean(a.section)) - Number(Boolean(b.section)));
    return loading ? [] : options;
  }, [options, query, onQueryChange, loading]);
  const current = results[Math.min(active, results.length - 1)];
  const chosen = options.find((o) => o.id === value);
  const shown = chosen?.label ?? (value ? valueLabel : undefined);

  const show = () => {
    onOpen?.();
    setOpen(true);
  };
  const close = () => {
    onClose?.();
    setOpen(false);
    setQuery('');
    setActive(0);
    onQueryChange?.('');
  };
  const choose = (option: ComboboxOption | undefined) => {
    if (!option) return;
    onValueChange(option.id);
    close();
  };
  const onKeyDown = (event: KeyboardEvent<HTMLInputElement>) => {
    if (event.key === 'ArrowDown' || event.key === 'ArrowUp') {
      event.preventDefault();
      const step = event.key === 'ArrowDown' ? 1 : -1;
      setActive((i) => (results.length ? (Math.min(i, results.length - 1) + step + results.length) % results.length : 0));
    } else if (event.key === 'Enter') {
      event.preventDefault();
      choose(current);
    }
  };

  return (
    <PopoverPrimitive.Root open={open} onOpenChange={(next) => (next ? show() : close())}>
      {trigger ? (
        <PopoverPrimitive.Trigger asChild disabled={disabled}>
          {trigger}
        </PopoverPrimitive.Trigger>
      ) : (
        <PopoverPrimitive.Trigger
          id={id}
          data-testid={testId}
          disabled={disabled}
          role="combobox"
          aria-haspopup="dialog"
          aria-label={shown ? `${text.label}: ${shown}` : text.label}
          onKeyDown={(event) => {
            if (event.key !== 'ArrowDown' && event.key !== 'ArrowUp') return;
            event.preventDefault();
            show();
          }}
          data-slot="combobox-trigger"
          className={cn(
            'inline-flex h-control w-full min-w-0 items-center justify-between gap-2 rounded-md border border-border-strong bg-surface px-3 text-body text-text shadow-xs transition-colors focus-visible:border-accent focus-visible:shadow-focus focus-visible:outline-none disabled:cursor-not-allowed disabled:opacity-50',
            className,
          )}
        >
          <span className={cn('truncate', !shown && 'text-text-placeholder')}>{shown ?? text.placeholder}</span>
          <Icon icon={ChevronDown} size="sm" className="text-text-muted" />
        </PopoverPrimitive.Trigger>
      )}
      <PopoverPrimitive.Portal>
        <PopoverPrimitive.Content
          align="start"
          sideOffset={4}
          data-slot="combobox-content"
          {...(trigger ? { onCloseAutoFocus: (event: Event) => event.preventDefault() } : {})}
          className={cn('z-50 flex flex-col overflow-hidden glass rounded-lg border border-border text-text', trigger ? 'w-80 max-w-(--radix-popover-content-available-width)' : 'w-(--radix-popover-trigger-width) min-w-60')}
        >
          <div className="flex h-control items-center gap-2 border-b border-border px-2.5">
            <Icon icon={Search} size="sm" className="text-text-muted" />
            <input
              autoFocus
              role="combobox"
              aria-expanded
              aria-controls={listId}
              aria-autocomplete="list"
              aria-activedescendant={current ? `${listId}-${current.id}` : undefined}
              data-testid={testId ? `${testId}-search` : undefined}
              aria-label={text.search}
              placeholder={text.search}
              value={query}
              onChange={(e) => {
                setQuery(e.target.value);
                setActive(0);
                onQueryChange?.(e.target.value);
              }}
              onKeyDown={onKeyDown}
              className="h-full min-w-0 flex-1 bg-transparent text-body text-text outline-none"
            />
          </div>
          <ul id={listId} role="listbox" aria-label={text.label} aria-busy={loading} className="max-h-72 overflow-y-auto p-1">
            {results.length === 0 ? <li className="px-3 py-4 text-center text-body text-text-muted">{loading ? (text.loading ?? text.empty) : text.empty}</li> : null}
            {results.map((option, i) => {
              const highlighted = option === current;
              const heading = option.section && option.section !== results[i - 1]?.section ? option.section : null;
              return (
                <Fragment key={option.id}>
                  {heading ? (
                    <li role="presentation" className="px-2 pt-2 pb-1 text-caption-medium text-text-muted">
                      {heading}
                    </li>
                  ) : null}
                  <li
                    id={`${listId}-${option.id}`}
                    role="option"
                    data-testid={testId ? `${testId}-option` : undefined}
                    aria-selected={option.id === value}
                    aria-description={option.section}
                    onMouseMove={() => setActive(results.indexOf(option))}
                    onClick={() => choose(option)}
                    className={cn('flex min-h-control cursor-default items-center gap-2 rounded-mark px-2 py-1 text-body', highlighted && 'bg-hover')}
                  >
                    {option.lead ?? (option.icon ? <Icon icon={option.icon} className="text-text-muted" /> : null)}
                    <span className="flex min-w-0 flex-1 flex-col">
                      <span className="truncate">{option.label}</span>
                      {option.hint ? <span className="truncate text-small text-text-muted">{option.hint}</span> : null}
                    </span>
                    {option.id === value ? <Icon icon={Check} size="sm" className="text-text-accent" /> : null}
                  </li>
                </Fragment>
              );
            })}
          </ul>
          {footer}
          {value && text.clear ? (
            <button
              type="button"
              onClick={() => {
                onValueChange(null);
                close();
              }}
              className="h-control border-t border-border px-3 text-start text-body text-text-muted hover:bg-hover"
            >
              {text.clear}
            </button>
          ) : null}
        </PopoverPrimitive.Content>
      </PopoverPrimitive.Portal>
    </PopoverPrimitive.Root>
  );
}
