// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Checkbox, Input, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Textarea } from '@mados/ui';
import { useEffect, useRef, useState, type KeyboardEvent } from 'react';
import { useApp } from '../../app-context.tsx';
import { MarkdownText } from '../../shared/markdown.tsx';
import { PeoplePicker } from '../../shared/people.tsx';
import { fromZonedInput, microsToDecimal, readMicros, toZonedInput, typedMicros } from '../../i18n/format.ts';
import type { RecordRow } from '../types.ts';
import { choiceText, isEmpty, isMoney, OptionImage, Value, valueOf, type FieldRef } from '../values.tsx';

export interface EditableProps {
  of: FieldRef;
  row: RecordRow;
  id: string;
  label: string;
  onSave: (value: unknown) => void;
  invalid: boolean;
  form?: boolean;
  readOnly?: boolean;
}

type Control = 'text' | 'number' | 'money' | 'date' | 'datetime' | 'long' | 'rich' | 'choice' | 'checkbox' | 'users' | 'readonly';

function controlOf(ref: FieldRef): Control {
  if (ref.source === 'standard') {
    if (!ref.field.editable) return 'readonly';
    switch (ref.field.type) {
      case 'choice':
        return 'choice';
      case 'date':
        return 'date';
      case 'datetime':
        return 'datetime';
      case 'money':
        return 'money';
      case 'number':
        return 'number';
      case 'long-text':
        return 'long';
      default:
        return 'text';
    }
  }
  switch (ref.field.type) {
    case 'number':
      return 'number';
    case 'money':
      return 'money';
    case 'date':
      return 'date';
    case 'datetime':
      return 'datetime';
    case 'users':
      return 'users';
    case 'long-text':
      return 'long';
    case 'rich-text':
      return 'rich';
    case 'single-choice':
      return 'choice';
    case 'checkbox':
      return 'checkbox';
    case 'calculated':
    case 'file':
      return 'readonly';
    default:
      return 'text';
  }
}

function asText(value: unknown): string {
  if (isEmpty(value)) return '';
  if (Array.isArray(value)) return value.map((v) => (typeof v === 'string' ? v : JSON.stringify(v))).join(', ');
  return typeof value === 'string' || typeof value === 'number' || typeof value === 'boolean' ? String(value) : JSON.stringify(value);
}

function parse(ref: FieldRef, text: string): unknown {
  const trimmed = text.trim();
  if (trimmed === '') return null;
  if (ref.source === 'standard' && ref.field.type === 'number') {
    const n = Number(trimmed.replace(/,/g, ''));
    return Number.isNaN(n) ? trimmed : n;
  }
  if (ref.source === 'custom') {
    if (ref.field.type === 'number') {
      const n = Number(trimmed.replace(/,/g, ''));
      return Number.isNaN(n) ? trimmed : n;
    }
    if (ref.field.type === 'multiple-choice') {
      return trimmed
        .split(',')
        .map((v) => v.trim())
        .filter(Boolean);
    }
  }
  return trimmed;
}

function typedAmount(ref: FieldRef, text: string, currency: string | undefined): number | null | undefined {
  const reading = readMicros(text, currency);
  if (reading === null) return null;
  return 'micros' in reading && (reading.micros >= 0 || ref.source === 'custom') ? reading.micros : undefined;
}

function initialText(control: Control, value: unknown, locale: string, timeZone: string): string {
  if (control === 'money') {
    const amount = typeof value === 'object' && value !== null ? (value as { amountMicros?: unknown }).amountMicros : undefined;
    if (typeof amount === 'number') return typedMicros(amount, locale);
    return typeof value === 'number' && Number.isFinite(value) ? typedMicros(Math.round(value * 1_000_000), locale) : '';
  }
  if (control === 'datetime') return typeof value === 'string' ? toZonedInput(value, timeZone) : '';
  return asText(value);
}

export function Editable({ of: ref, row, id, label, onSave, invalid, form = false, readOnly = false }: EditableProps) {
  const { t, prefs, format } = useApp();
  const control = controlOf(ref);
  const value = valueOf(row, ref);
  const [editing, setEditing] = useState(form);
  const [text, setText] = useState(() => (form ? initialText(control, value, prefs.locale, prefs.timeZone) : ''));
  const inputRef = useRef<HTMLInputElement & HTMLTextAreaElement>(null);
  const [note, setNote] = useState<string | null>(null);

  useEffect(() => {
    if (editing && !form) inputRef.current?.focus();
  }, [editing, form]);

  if (readOnly || control === 'readonly') {
    return (
      <div id={id} className="flex min-h-control items-center px-3 text-body wrap-anywhere text-text">
        <Value of={ref} row={row} full />
      </div>
    );
  }

  if (control === 'users') {
    return <PeoplePicker id={id} label={label} value={Array.isArray(value) ? value.filter((v): v is string => typeof v === 'string') : []} onChange={(ids) => onSave(ids.length ? ids : null)} />;
  }

  if (control === 'checkbox') {
    return (
      <div className="flex min-h-control items-center">
        <Checkbox id={id} checked={value === true} aria-invalid={invalid || undefined} onCheckedChange={(next) => onSave(next === true)} />
      </div>
    );
  }

  if (control === 'choice') {
    const options =
      ref.source === 'standard' ? (ref.field.options ?? []).map((o) => ({ value: o.value, label: choiceText(t, o.label) })) : ref.field.options.map((o) => ({ value: o, label: o }));
    return (
      <Select value={typeof value === 'string' ? value : ''} onValueChange={(next) => (next !== value ? onSave(next) : undefined)}>
        <SelectTrigger id={id} aria-label={label} aria-invalid={invalid || undefined} {...(form ? {} : { className: 'border-transparent bg-transparent hover:border-border-strong' })}>
          <SelectValue placeholder={t('records.field.choose')} />
        </SelectTrigger>
        <SelectContent>
          {options.map((o) => {
            const image = ref.source === 'custom' ? ref.field.optionImages?.[o.value] : undefined;
            return (
              <SelectItem key={o.value} value={o.value}>
                {image ? (
                  <span className="inline-flex items-center gap-1.5">
                    <OptionImage url={image.url} />
                    {o.label}
                  </span>
                ) : (
                  o.label
                )}
              </SelectItem>
            );
          })}
        </SelectContent>
      </Select>
    );
  }

  const noteLine =
    note !== null ? (
      <span id={`${id}-note`} role="status" className="text-small text-text-muted" data-testid="money-input-note">
        {note}
      </span>
    ) : null;

  if (!editing) {
    const shown = (
      <button
        type="button"
        id={id}
        aria-label={t('records.field.edit', { field: label })}
        aria-invalid={invalid || undefined}
        onClick={() => {
          setText(initialText(control, value, prefs.locale, prefs.timeZone));
          setNote(null);
          setEditing(true);
        }}
        className="flex min-h-control w-full min-w-0 items-center rounded-md border border-transparent px-2.5 text-start text-body text-text hover:border-border-strong aria-invalid:border-danger"
        data-field={ref.field.key}
      >
        <span className={control === 'rich' ? 'min-w-0' : 'min-w-0 truncate'}>
          <Value of={ref} row={row} full={control === 'rich'} />
        </span>
      </button>
    );
    return noteLine ? (
      <div className="flex min-w-0 flex-col gap-1">
        {shown}
        {noteLine}
      </div>
    ) : (
      shown
    );
  }

  const commit = () => {
    if (control === 'money') {
      if (!form) setEditing(false);
      const amount = typedAmount(ref, text, isMoney(value) ? value.currency : undefined);
      if (amount === undefined) {
        const kept = initialText(control, value, prefs.locale, prefs.timeZone);
        const typed = text.trim();
        setText(kept);
        setNote(kept === '' ? t('shared.money.keptEmpty', { typed }) : t('shared.money.kept', { typed, amount: isMoney(value) ? format.micros(value.amountMicros, value.currency) : kept }));
        return;
      }
      setNote(null);
      if (form) setText(amount === null ? '' : typedMicros(amount, prefs.locale));
      if (ref.source === 'custom') {
        const next = amount === null ? null : Number(microsToDecimal(amount));
        if (next !== (typeof value === 'number' ? value : null)) onSave(next);
        return;
      }
      const micros = amount ?? 0;
      if (!isMoney(value) || value.amountMicros !== micros) onSave({ amountMicros: micros });
      return;
    }
    if (!form) setEditing(false);
    if (control === 'datetime') {
      const next = text.trim() === '' ? null : (fromZonedInput(text, prefs.timeZone) ?? text);
      if (next !== (typeof value === 'string' ? value : null)) onSave(next);
      return;
    }
    if (control === 'long' && ref.source === 'standard') {
      if (text.trim() !== (typeof value === 'string' ? value : '')) onSave(text.trim());
      return;
    }
    const next = parse(ref, text);
    const before = isEmpty(value) ? null : value;
    if (JSON.stringify(next) !== JSON.stringify(before)) onSave(next);
  };
  const keys = (event: KeyboardEvent) => {
    if (event.key === 'Escape' && !form) {
      event.preventDefault();
      setEditing(false);
    } else if (event.key === 'Enter' && control !== 'long' && control !== 'rich') {
      event.preventDefault();
      commit();
    }
  };

  const box = (
    <Input
      ref={inputRef}
      id={id}
      aria-label={label}
      type={control === 'date' ? 'date' : control === 'datetime' ? 'datetime-local' : 'text'}
      inputMode={control === 'number' || control === 'money' ? 'decimal' : undefined}
      value={text}
      onChange={(e) => {
        setText(e.target.value);
        setNote(null);
      }}
      onKeyDown={keys}
      onBlur={commit}
      data-field={ref.field.key}
      {...(note !== null ? { 'aria-describedby': `${id}-note` } : {})}
    />
  );
  const preview = control === 'rich' && text.trim() !== '' ? <MarkdownText text={text} className="rounded-md border border-border p-2 text-body text-text" /> : null;
  return control === 'long' || control === 'rich' ? (
    form ? (
      <div className="flex flex-col gap-1">
        <Textarea ref={inputRef} id={id} aria-label={label} aria-invalid={invalid || undefined} value={text} onChange={(e) => setText(e.target.value)} onBlur={commit} data-field={ref.field.key} />
        {preview}
      </div>
    ) : (
      <div className="flex flex-col gap-1">
        <Textarea ref={inputRef} id={id} aria-label={label} value={text} onChange={(e) => setText(e.target.value)} onKeyDown={keys} />
        {preview}
        <div className="flex justify-end">
          <Button size="sm" variant="primary" onClick={commit}>
            {t('records.save')}
          </Button>
        </div>
      </div>
    )
  ) : control === 'money' ? (
    <div className="flex min-w-0 flex-col gap-1">
      {box}
      {noteLine}
    </div>
  ) : (
    box
  );
}
