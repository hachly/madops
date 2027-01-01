// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { LucideIcon } from 'lucide-react';
import { Search } from 'lucide-react';
import { Dialog as DialogPrimitive } from 'radix-ui';
import { Fragment, type KeyboardEvent, useId, useMemo, useState } from 'react';
import { cn } from '../cn.ts';
import { Icon, Kbd } from './basics.tsx';
import { rankCommands } from './command-filter.ts';

export interface CommandItem {
  id: string;
  label: string;
  keywords?: readonly string[];
  detail?: string;
  hint?: string;
  icon?: LucideIcon;
  section?: string;
}

export interface CommandMenuProps<T extends CommandItem> {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  items: readonly T[];
  onSelect: (item: T) => void;
  text: { title: string; placeholder: string; empty: string; searching?: string; keys?: { move: string; open: string; close: string; escape: string; tab?: string }; all?: string };
  extra?: (query: string) => readonly T[];
  onQueryChange?: (query: string) => void;
  found?: readonly T[];
  searching?: boolean;
}

export function CommandMenu<T extends CommandItem>({ open, onOpenChange, items, onSelect, text, onQueryChange, found, searching = false, extra }: CommandMenuProps<T>) {
  const [query, setQueryState] = useState('');
  const [active, setActive] = useState(0);
  const [only, setOnly] = useState<string | null>(null);
  const setQuery = (next: string) => {
    setQueryState(next);
    onQueryChange?.(next);
  };
  const grouped = useMemo(() => {
    const ranked = [...rankCommands(items, query), ...(query.trim() ? (found ?? []) : [])];
    const order = [...new Set(ranked.map((item) => item.section ?? ''))];
    return order.flatMap((section) => ranked.filter((item) => (item.section ?? '') === section));
  }, [items, query, found]);
  const extras = useMemo(() => (query.trim() && extra ? extra(query.trim()) : []), [query, extra]);
  const chips = useMemo(() => (text.all && query.trim() ? [...new Set(grouped.flatMap((item) => (item.section ? [item.section] : [])))] : []), [grouped, text.all, query]);
  const shownResults = [...(only && chips.includes(only) ? grouped.filter((item) => item.section === only) : grouped), ...extras];
  const listId = useId();
  const current = shownResults[Math.min(active, shownResults.length - 1)];

  const choose = (item: T | undefined) => {
    if (!item) return;
    onOpenChange(false);
    setQuery('');
    setOnly(null);
    onSelect(item);
  };

  const onKeyDown = (event: KeyboardEvent<HTMLInputElement>) => {
    if (event.key === 'ArrowDown' || event.key === 'ArrowUp') {
      event.preventDefault();
      const step = event.key === 'ArrowDown' ? 1 : -1;
      setActive((i) => (shownResults.length ? (Math.min(i, shownResults.length - 1) + step + shownResults.length) % shownResults.length : 0));
    } else if (event.key === 'Tab' && chips.length > 1) {
      event.preventDefault();
      const all: (string | null)[] = [null, ...chips];
      const at = all.indexOf(only && chips.includes(only) ? only : null);
      setOnly(all[(at + (event.shiftKey ? all.length - 1 : 1)) % all.length] ?? null);
      setActive(0);
    } else if (event.key === 'Enter') {
      event.preventDefault();
      choose(current);
    }
  };

  return (
    <DialogPrimitive.Root
      open={open}
      onOpenChange={(next) => {
        onOpenChange(next);
        if (!next) {
          setQuery('');
          setOnly(null);
        }
      }}
    >
      <DialogPrimitive.Portal>
        <DialogPrimitive.Overlay className="fixed inset-0 z-50 bg-text-secondary/60 backdrop-blur-lg" />
        <DialogPrimitive.Content
          data-slot="command-menu"
          aria-describedby={undefined}
          className="fixed inset-x-0 top-24 z-50 mx-auto flex max-w-140 flex-col docked:end-90 overflow-hidden glass rounded-xl border border-border text-text"
        >
          <DialogPrimitive.Title className="sr-only">{text.title}</DialogPrimitive.Title>
          <div className="flex h-section-header items-center gap-2 border-b border-border px-3">
            <Icon icon={Search} className="text-text-muted" />
            <input
              autoFocus
              role="combobox"
              aria-expanded
              aria-controls={listId}
              aria-activedescendant={current ? `${listId}-${current.id}` : undefined}
              aria-label={text.placeholder}
              placeholder={text.placeholder}
              value={query}
              onChange={(e) => {
                setQuery(e.target.value);
                setActive(0);
              }}
              onKeyDown={onKeyDown}
              className="h-full min-w-0 flex-1 bg-transparent text-body text-text outline-none"
            />
          </div>
          {chips.length > 1 && text.all ? (
            <div role="toolbar" aria-label={text.title} className="flex flex-wrap gap-1.5 border-b border-border px-3 py-2">
              {[null, ...chips].map((chip) => {
                const on = (only && chips.includes(only) ? only : null) === chip;
                return (
                  <button
                    key={chip ?? ''}
                    type="button"
                    aria-pressed={on}
                    onClick={() => {
                      setOnly(chip);
                      setActive(0);
                    }}
                    className={cn('h-6 rounded-mark border px-2 text-small transition-colors pointer-coarse:h-control-sm', on ? 'border-border-strong bg-chip text-text' : 'border-transparent text-text-secondary hover:bg-hover hover:text-text')}
                    data-command-chip={chip ?? 'all'}
                  >
                    {chip ?? text.all}
                  </button>
                );
              })}
            </div>
          ) : null}
          <ul id={listId} role="listbox" aria-label={text.title} className="max-h-90 overflow-y-auto p-1">
            {shownResults.length === 0 ? <li className="px-3 py-6 text-center text-body text-text-muted">{searching && text.searching ? text.searching : text.empty}</li> : null}
            {shownResults.map((item, i) => {
              const selected = item === current;
              const heading = item.section && item.section !== shownResults[i - 1]?.section ? item.section : null;
              return (
                <Fragment key={item.id}>
                {heading ? (
                  <li role="presentation" className="px-2 pt-2 pb-1 text-caption-medium text-text-muted">
                    {heading}
                  </li>
                ) : null}
                <li
                  id={`${listId}-${item.id}`}
                  role="option"
                  aria-selected={selected}
                  onMouseMove={() => setActive(shownResults.indexOf(item))}
                  onClick={() => choose(item)}
                  className={cn('flex h-9 cursor-default items-center gap-2 rounded-mark px-2 text-body pointer-coarse:h-control', i >= 10 && 'content-visibility-auto', selected && 'bg-hover')}
                >
                  {item.icon ? <Icon icon={item.icon} className="text-text-muted" /> : null}
                  <span className="min-w-0 flex-1 truncate">
                    {item.label}
                    {item.detail ? <span className="ms-2 text-small text-text-muted">{item.detail}</span> : null}
                  </span>
                  {item.hint ? <span className="text-small text-text-muted">{item.hint}</span> : null}
                </li>
                </Fragment>
              );
            })}
          </ul>
          {text.keys ? (
            <div className="flex items-center gap-3 border-t border-border px-3 py-2 text-caption text-text-muted">
              <span className="inline-flex items-center gap-1">
                <Kbd>↑</Kbd>
                <Kbd>↓</Kbd>
                {text.keys.move}
              </span>
              {text.keys.tab && chips.length > 1 ? (
                <span className="inline-flex items-center gap-1">
                  <Kbd>⇥</Kbd>
                  {text.keys.tab}
                </span>
              ) : null}
              <span className="inline-flex items-center gap-1">
                <Kbd>↵</Kbd>
                {text.keys.open}
              </span>
              <span className="inline-flex items-center gap-1">
                <Kbd>{text.keys.escape}</Kbd>
                {text.keys.close}
              </span>
            </div>
          ) : null}
        </DialogPrimitive.Content>
      </DialogPrimitive.Portal>
    </DialogPrimitive.Root>
  );
}
