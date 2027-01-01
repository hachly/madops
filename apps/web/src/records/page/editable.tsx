// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Checkbox, Combobox, Input, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Tag, Textarea } from '@mados/ui';
import { useEffect, useRef, useState, type KeyboardEvent } from 'react';
import { DateTimeInput } from '../../shared/date-input.tsx';
import { useOwnCurrency } from '../../api/boot.ts';
import { useApp } from '../../app-context.tsx';
import { MarkdownText } from '../../shared/markdown.tsx';
import { MoneyInput } from '../../shared/money-input.tsx';
import { PeoplePicker } from '../../shared/people.tsx';
import { microsToDecimal, readMicros, typedMicros } from '../../i18n/format.ts';
import { FileEditor } from '../field-files.tsx';
import type { CustomField, RecordRow } from '../types.ts';
import { choiceText, isEmpty, isMoney, OptionImage, unitMicros, Value, valueOf, type FieldRef } from '../values.tsx';

export interface EditableProps {
  of: FieldRef;
  row: RecordRow;
  id: string;
  label: string;
  onSave: (value: unknown) => void;
  invalid: boolean;
  form?: boolean;
  autoFocus?: boolean;
  readOnly?: boolean;
}

type Control = 'text' | 'number' | 'money' | 'date' | 'datetime' | 'long' | 'rich' | 'choice' | 'choices' | 'checkbox' | 'users' | 'file' | 'readonly';

const CLEAR = '\u0000clear';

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
      case 'assignees':
        return 'users';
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
    case 'multiple-choice':
      return 'choices';
    case 'checkbox':
      return 'checkbox';
    case 'file':
      return 'file';
    case 'calculated':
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
  if (ref.field.type === 'number') {
    const n = Number(trimmed.replace(/,/g, ''));
    return Number.isNaN(n) ? trimmed : n;
  }
  return trimmed;
}

function typedAmount(ref: FieldRef, text: string, currency: string | undefined): number | null | undefined {
  const reading = readMicros(text, currency);
  if (reading === null) return null;
  return 'micros' in reading && (reading.micros >= 0 || ref.source === 'custom') ? reading.micros : undefined;
}

function microsIn(value: unknown): number | null {
  const amount = typeof value === 'object' && value !== null ? (value as { amountMicros?: unknown }).amountMicros : undefined;
  if (typeof amount === 'number') return amount;
  return typeof value === 'number' && Number.isFinite(value) ? unitMicros(value) : null;
}

function initialText(control: Control, value: unknown, locale: string): string {
  if (control === 'money') {
    const micros = microsIn(value);
    return micros === null ? '' : typedMicros(micros, locale);
  }
  return asText(value);
}

function OptionLabel({ field, option }: { field: CustomField | undefined; option: { value: string; label: string } }) {
  const image = field?.optionImages?.[option.value];
  return image ? (
    <span className="inline-flex items-center gap-1.5">
      <OptionImage url={image.url} />
      {option.label}
    </span>
  ) : (
    option.label
  );
}

function ChoicesEditor({ id, label, field, value, onSave }: { id: string; label: string; field: CustomField; value: unknown; onSave: (value: string[] | null) => void }) {
  const { t } = useApp();
  const chosen = Array.isArray(value) ? value.map(String) : [];
  const put = (next: string[]) => onSave(next.length ? next : null);
  return (
    <div className="flex flex-col gap-1">
      {chosen.length ? (
        <ul className="flex flex-wrap gap-1" aria-label={label}>
          {chosen.map((option) => (
            <li key={option}>
              <Tag removeLabel={t('records.field.removeChoice', { choice: option })} onRemove={() => put(chosen.filter((o) => o !== option))}>
                <OptionLabel field={field} option={{ value: option, label: option }} />
              </Tag>
            </li>
          ))}
        </ul>
      ) : null}
      <Combobox
        id={id}
        options={field.options.filter((o) => !chosen.includes(o)).map((o) => ({ id: o, label: o, ...(field.optionImages?.[o] ? { lead: <OptionImage url={field.optionImages[o].url} /> } : {}) }))}
        value={null}
        onValueChange={(next) => (next === null ? undefined : put([...chosen, next]))}
        text={{ label, placeholder: t('records.field.choose'), search: t('records.field.searchChoices'), empty: t('records.field.noChoice') }}
      />
    </div>
  );
}

export function Editable({ of: ref, row, id, label, onSave, invalid, form = false, autoFocus = false, readOnly = false }: EditableProps) {
  const { t, prefs, format } = useApp();
  const ownCurrency = useOwnCurrency();
  const control = controlOf(ref);
  const value = valueOf(row, ref);
  const [editing, setEditing] = useState(form);
  const [text, setText] = useState(() => (form ? initialText(control, value, prefs.locale) : ''));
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
    return <PeoplePicker id={id} label={label} value={Array.isArray(value) ? value.filter((v): v is string => typeof v === 'string') : []} onChange={(ids) => onSave(ids.length || ref.source === 'standard' ? ids : null)} />;
  }

  if (control === 'file') {
    return <FileEditor id={id} label={label} value={value} row={row} form={form} ofContact={ref.source === 'custom' && ref.field.kind === 'contact'} invalid={invalid} clearable={ref.source === 'custom' && !ref.field.required} className={form ? '' : 'ps-2.75'} onSave={onSave} />;
  }

  if (control === 'choices' && ref.source === 'custom') {
    return <ChoicesEditor id={id} label={label} field={ref.field} value={value} onSave={onSave} />;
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
      <Select value={typeof value === 'string' ? value : ''} onValueChange={(next) => (next !== value ? onSave(next === CLEAR ? null : next) : undefined)}>
        <SelectTrigger id={id} aria-label={label} aria-invalid={invalid || undefined} {...(form ? {} : { className: 'border-transparent bg-transparent hover:border-border-strong' })}>
          <SelectValue placeholder={t('records.field.choose')} />
        </SelectTrigger>
        <SelectContent>
          {options.map((o) => (
            <SelectItem key={o.value} value={o.value}>
              <OptionLabel field={ref.source === 'custom' ? ref.field : undefined} option={o} />
            </SelectItem>
          ))}
          {ref.source === 'custom' && !ref.field.required && !isEmpty(value) ? <SelectItem value={CLEAR}>{t('records.field.clear')}</SelectItem> : null}
        </SelectContent>
      </Select>
    );
  }

  const currency = isMoney(value) ? value.currency : ownCurrency;

  if (control === 'money' && form) {
    const custom = ref.source === 'custom';
    return (
      <MoneyInput
        id={id}
        label={label}
        signed={custom}
        {...(currency ? { currency } : {})}
        value={microsIn(value)}
        onChange={(micros) => onSave(micros === null ? null : custom ? Number(microsToDecimal(micros)) : { amountMicros: micros })}
      />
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
          setText(initialText(control, value, prefs.locale));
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

  const typedValue = (typed: string): unknown => {
    if (control === 'datetime') return typed || null;
    return parse(ref, typed);
  };
  const type = (typed: string) => {
    setText(typed);
    setNote(null);
    if (form) onSave(typedValue(typed));
  };
  const commit = () => {
    if (form) return;
    setEditing(false);
    if (control === 'datetime' && text === '' && inputRef.current?.value) return;
    if (control === 'money') {
      const amount = typedAmount(ref, text, currency);
      if (amount === undefined) {
        const kept = initialText(control, value, prefs.locale);
        const typed = text.trim();
        setText(kept);
        const micros = microsIn(value);
        setNote(micros === null ? t('shared.money.keptEmpty', { typed }) : t('shared.money.kept', { typed, amount: currency ? format.micros(micros, currency) : kept }));
        return;
      }
      setNote(null);
      if (ref.source === 'custom') {
        const next = amount === null ? null : Number(microsToDecimal(amount));
        if (next !== (typeof value === 'number' ? value : null)) onSave(next);
        return;
      }
      const micros = amount ?? 0;
      if (!isMoney(value) || value.amountMicros !== micros) onSave({ amountMicros: micros });
      return;
    }
    if (control === 'long' && ref.source === 'standard') {
      if (text.trim() !== (typeof value === 'string' ? value : '')) onSave(text.trim());
      return;
    }
    const next = typedValue(text);
    const before = isEmpty(value) ? null : value;
    if (JSON.stringify(next) !== JSON.stringify(before)) onSave(next);
  };
  const keys = (event: KeyboardEvent) => {
    if (form) return;
    if (event.key === 'Escape') {
      event.preventDefault();
      setEditing(false);
    } else if (event.key === 'Enter' && control !== 'long' && control !== 'rich') {
      event.preventDefault();
      commit();
    }
  };

  const boxProps = {
    id,
    'aria-label': label,
    'aria-invalid': invalid || undefined,
    autoFocus,
    onKeyDown: keys,
    onBlur: commit,
    'data-field': ref.field.key,
    ...(note !== null ? { 'aria-describedby': `${id}-note` } : {}),
  };
  const box =
    control === 'datetime' ? (
      <DateTimeInput {...boxProps} ref={inputRef} zone={prefs.timeZone} value={text || null} onChange={(at) => type(at ?? '')} />
    ) : (
      <Input
        {...boxProps}
        ref={inputRef}
        type={control === 'date' ? 'date' : ref.field.type === 'email' ? 'email' : ref.field.type === 'phone' ? 'tel' : 'text'}
        inputMode={control === 'number' || control === 'money' ? 'decimal' : undefined}
        value={text}
        onChange={(e) => type(e.target.value)}
      />
    );
  const preview = control === 'rich' && text.trim() !== '' ? <MarkdownText text={text} className="rounded-md border border-border p-2 text-body text-text" /> : null;
  return control === 'long' || control === 'rich' ? (
    form ? (
      <div className="flex flex-col gap-1">
        <Textarea ref={inputRef} id={id} aria-label={label} aria-invalid={invalid || undefined} value={text} onChange={(e) => type(e.target.value)} data-field={ref.field.key} />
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
