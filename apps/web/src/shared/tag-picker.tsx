// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { cn, Combobox, Input, Tag } from '@mados/ui';
import { useId, useMemo, useState } from 'react';
import { useApi, useToolQuery } from '../api/api-context.tsx';
import { useAllowed } from '../api/boot.ts';
import { ToolCallError } from '../api/tools.ts';
import { useApp } from '../app-context.tsx';

const NEW = '\u0000new:';
const CREATE = 'tags.create';
const CREATE_TOOLS = [CREATE] as const;

export interface TagPickerText {
  label: string;
  placeholder?: string;
  search?: string;
  empty?: string;
  clear?: string;
}

interface Common {
  by?: 'name' | 'id';
  creatable?: boolean;
  disabled?: boolean;
  id?: string;
  className?: string;
  onError?: (message: string) => void;
}

function useTags(by: 'name' | 'id', hasSelection: boolean, creatable: boolean, onError?: (message: string) => void) {
  const { t } = useApp();
  const api = useApi();
  const [opened, setOpened] = useState(false);
  const query = useToolQuery('tags.list', hasSelection || opened ? {} : null);
  const tags = useMemo(() => [...(query.data?.tags ?? [])].sort((a, b) => a.name.localeCompare(b.name)), [query.data]);
  const [typed, setTyped] = useState('');
  const may = useAllowed(opened && creatable ? CREATE_TOOLS : null);
  const canCreate = opened && creatable && !query.loading && (may.failed || (may.allowed?.has(CREATE) ?? false));
  const [refusal, setRefusal] = useState<string | null>(null);
  const keyOf = (tag: { id: string; name: string }) => (by === 'id' ? tag.id : tag.name);
  const options = useMemo(() => {
    const q = typed.trim().toLocaleLowerCase();
    const found = tags.filter((tag) => q === '' || tag.name.toLocaleLowerCase().includes(q)).map((tag) => ({ id: keyOf(tag), label: tag.name, ...(tag.category ? { hint: tag.category } : {}) }));
    const exact = tags.some((tag) => tag.name.toLocaleLowerCase() === q);
    return canCreate && q !== '' && !exact ? [...found, { id: `${NEW}${typed.trim()}`, label: t('shared.tags.add', { name: typed.trim() }) }] : found;
  }, [tags, typed, canCreate, t, by]);
  const resolve = async (picked: string): Promise<string | null> => {
    setRefusal(null);
    if (!picked.startsWith(NEW)) return picked;
    const name = picked.slice(NEW.length);
    try {
      const made = (await api.change(CREATE, { name })).data;
      api.cache.invalidate('tags.list');
      return by === 'id' ? made.id : made.name;
    } catch (caught) {
      const message = caught instanceof ToolCallError ? caught.message : String(caught);
      if (onError) onError(message);
      else setRefusal(message);
      return null;
    }
  };
  const labelOf = (value: string) => tags.find((tag) => keyOf(tag) === value)?.name ?? null;
  return { onOpen: () => setOpened(true), options, setTyped, resolve, labelOf, canCreate, refusal, loading: query.loading, ready: query.data !== undefined };
}

function Refusal({ message }: { message: string | null }) {
  return message === null ? null : (
    <p role="alert" className="text-caption text-danger" data-testid="tag-picker-refusal">
      {message}
    </p>
  );
}

export function TagPicker({ value, onChange, text, by = 'name', creatable = false, clearable = false, disabled, id, className, onError }: Common & { value: string | null; onChange: (value: string | null) => void; text: TagPickerText; clearable?: boolean }) {
  const { t } = useApp();
  const { onOpen, options, setTyped, resolve, labelOf, canCreate, refusal, loading, ready } = useTags(by, value !== null, creatable, onError);
  const known = value === null ? null : labelOf(value);
  return (
    <>
      <Combobox
        {...(id ? { id } : {})}
        {...(className ? { className } : {})}
        options={options}
        value={value}
        {...(value !== null && known === null ? { valueLabel: ready ? t('shared.tags.kept', { name: value }) : value } : {})}
        loading={loading}
        {...(disabled ? { disabled } : {})}
        onOpen={onOpen}
        onQueryChange={setTyped}
        onValueChange={(picked) => {
          if (picked === null) return onChange(null);
          void resolve(picked).then((v) => (v === null ? undefined : onChange(v)));
        }}
        text={{ label: text.label, placeholder: text.placeholder ?? t('shared.tags.pick'), search: text.search ?? t('shared.tags.search'), empty: text.empty ?? (canCreate ? t('shared.tags.typeToAdd') : t('shared.tags.none')), ...(clearable ? { clear: text.clear ?? t('shared.tags.clear') } : {}) }}
      />
      <Refusal message={refusal} />
    </>
  );
}

export function TagsPicker({ value, onChange, text, by = 'name', creatable = false, disabled, id, className, onError }: Common & { value: readonly string[]; onChange: (value: string[]) => void; text: TagPickerText }) {
  const { t } = useApp();
  const { onOpen, options, setTyped, resolve, labelOf, canCreate, refusal, loading, ready } = useTags(by, value.length > 0, creatable, onError);
  const left = options.filter((o) => !value.includes(o.id));
  return (
    <div className={cn('flex flex-col gap-2', className)} data-testid="tags-picker">
      {value.length ? (
        <div className="flex flex-wrap gap-1" aria-label={text.label}>
          {value.map((v) => {
            const name = labelOf(v);
            return (
              <Tag key={v} {...(disabled ? {} : { onRemove: () => onChange(value.filter((x) => x !== v)), removeLabel: t('shared.tags.remove', { name: name ?? v }) })} data-testid="tags-picker-chip">
                {name ?? (ready ? t('shared.tags.kept', { name: v }) : v)}
              </Tag>
            );
          })}
        </div>
      ) : null}
      <Combobox
        {...(id ? { id } : {})}
        options={left}
        value={null}
        loading={loading}
        {...(disabled ? { disabled } : {})}
        onOpen={onOpen}
        onQueryChange={setTyped}
        onValueChange={(picked) => {
          if (picked === null) return;
          void resolve(picked).then((v) => (v === null || value.includes(v) ? undefined : onChange([...value, v])));
        }}
        text={{ label: text.label, placeholder: text.placeholder ?? t('shared.tags.addOne'), search: text.search ?? t('shared.tags.search'), empty: text.empty ?? (canCreate ? t('shared.tags.typeToAdd') : t('shared.tags.none')) }}
      />
      <Refusal message={refusal} />
    </div>
  );
}

export function TagAdder({ have, onAdd, onDone, label, placeholder, testId }: { have: readonly string[]; onAdd: (name: string) => void; onDone: () => void; label: string; placeholder: string; testId: string }) {
  const { t } = useApp();
  const query = useToolQuery('tags.list', {});
  const [typed, setTyped] = useState('');
  const [active, setActive] = useState(0);
  const listId = useId();
  const q = typed.trim();
  const lower = q.toLocaleLowerCase();
  const taken = useMemo(() => new Set(have.map((h) => h.toLocaleLowerCase())), [have]);
  const options = useMemo(() => {
    if (lower === '') return [];
    if (query.data === undefined) return query.error ? [{ id: q, label: t('shared.tags.addNew', { name: q }), made: false }] : [];
    const all = (query.data?.tags ?? []).filter((tag) => !taken.has(tag.name.toLocaleLowerCase()));
    const found = all
      .filter((tag) => tag.name.toLocaleLowerCase().includes(lower))
      .sort((a, b) => Number(!a.name.toLocaleLowerCase().startsWith(lower)) - Number(!b.name.toLocaleLowerCase().startsWith(lower)) || a.name.localeCompare(b.name))
      .slice(0, 8)
      .map((tag) => ({ id: tag.name, label: tag.name, made: true }));
    const exact = (query.data?.tags ?? []).some((tag) => tag.name.toLocaleLowerCase() === lower) || taken.has(lower);
    return exact ? found : [...found, { id: q, label: t('shared.tags.addNew', { name: q }), made: false }];
  }, [query.data, query.error, taken, lower, q, t]);
  const current = options[Math.min(active, options.length - 1)];
  const pick = (name: string) => {
    setTyped('');
    setActive(0);
    onAdd(name);
  };
  return (
    <div className="relative">
      <Input
        autoFocus
        role="combobox"
        aria-expanded={options.length > 0}
        aria-controls={listId}
        aria-autocomplete="list"
        aria-activedescendant={current ? `${listId}-${options.indexOf(current)}` : undefined}
        aria-label={label}
        placeholder={placeholder}
        value={typed}
        onChange={(e) => {
          setTyped(e.target.value);
          setActive(0);
        }}
        onKeyDown={(e) => {
          if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
            e.preventDefault();
            const step = e.key === 'ArrowDown' ? 1 : -1;
            setActive((i) => (options.length ? (Math.min(i, options.length - 1) + step + options.length) % options.length : 0));
          } else if (e.key === 'Enter') {
            e.preventDefault();
            if (current) pick(current.id);
          } else if (e.key === 'Escape') {
            setTyped('');
            onDone();
          }
        }}
        data-testid={testId}
      />
      {options.length > 0 ? (
        <ul id={listId} role="listbox" aria-label={label} className="absolute inset-x-0 top-full z-20 mt-1 max-h-60 overflow-y-auto rounded-md border border-border bg-surface p-1 shadow-md" data-testid={`${testId}-options`}>
          {options.map((option, i) => (
            <li
              key={`${option.made ? 'tag' : 'new'}:${option.id}`}
              id={`${listId}-${i}`}
              role="option"
              aria-selected={option === current}
              onMouseDown={(e) => e.preventDefault()}
              onClick={() => pick(option.id)}
              onMouseEnter={() => setActive(i)}
              className={cn('flex min-h-control cursor-pointer items-center rounded-sm px-2 text-body', option === current ? 'bg-hover text-text' : 'text-text-secondary', !option.made && 'text-text-accent')}
            >
              {option.label}
            </li>
          ))}
        </ul>
      ) : null}
    </div>
  );
}
