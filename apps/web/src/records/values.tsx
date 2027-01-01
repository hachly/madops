// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { displayPhone } from '@mados/shared/phone';
import { Mono, Tag } from '@mados/ui';
import type { ReactNode } from 'react';
import { useApi } from '../api/api-context.tsx';
import { useOwnCurrency } from '../api/boot.ts';
import { useApp } from '../app-context.tsx';
import type { Translate } from '../i18n/translator.ts';
import type { ChoiceLabel, CustomField, RecordKindConfig, RecordRow, StandardField, TagRef } from './types.ts';
import { MarkdownText, plainMarkdown } from '../shared/markdown.tsx';
import { PersonName } from '../shared/people.tsx';
import { FileValue } from './field-files.tsx';

export function choiceText(t: Translate, label: ChoiceLabel): string {
  return typeof label === 'string' ? t(label) : label.text;
}

export interface Money {
  amountMicros: number;
  currency: string;
}

export function isMoney(value: unknown): value is Money {
  return typeof value === 'object' && value !== null && typeof (value as Money).amountMicros === 'number' && typeof (value as Money).currency === 'string';
}

export function MoneyValue({ value, className }: { value: Money; className?: string }) {
  const { format } = useApp();
  return (
    <Mono className={className} dir="ltr">
      {format.micros(value.amountMicros, value.currency)}
    </Mono>
  );
}

export const unitMicros = (units: number): number => Math.round(units * 1_000_000);

export function OwnMoney({ micros }: { micros: number }) {
  const { format } = useApp();
  const currency = useOwnCurrency();
  return currency ? <MoneyValue value={{ amountMicros: micros, currency }} /> : <Mono>{format.number(micros / 1_000_000)}</Mono>;
}

export function DueValue({ at, overdue }: { at: string; overdue: boolean }) {
  const { format } = useApp();
  return <Mono className={overdue ? 'text-danger' : undefined}>{format.dateTime(new Date(at))}</Mono>;
}

export function UserIdsValue({ ids }: { ids: readonly string[] }) {
  const { format } = useApp();
  const { session } = useApi();
  const first = ids.includes(session.userId) ? session.userId : ids[0];
  if (first === undefined) return <Empty />;
  return (
    <span className="whitespace-nowrap">
      <PersonName userId={first} />
      {ids.length > 1 ? ` +${format.number(ids.length - 1)}` : null}
    </span>
  );
}

export type FieldRef = { source: 'standard'; field: StandardField } | { source: 'custom'; field: CustomField };

export function fieldKey(ref: FieldRef): string {
  return ref.field.key;
}

export function allFields(kind: RecordKindConfig, custom: readonly CustomField[]): FieldRef[] {
  return [...kind.standardFields.map((field) => ({ source: 'standard' as const, field })), ...custom.map((field) => ({ source: 'custom' as const, field }))];
}

export function valueOf(row: RecordRow, ref: FieldRef): unknown {
  return ref.source === 'standard' ? (row[ref.field.key] ?? (ref.field.asked ? row.fields[ref.field.key] : undefined)) : row.fields[ref.field.key];
}

export function isEmpty(value: unknown): boolean {
  return value === null || value === undefined || value === '' || (Array.isArray(value) && value.length === 0);
}

export function calendarDate(value: string): Date | null {
  const match = /^(\d{4})-(\d{2})-(\d{2})$/.exec(value);
  if (!match) return null;
  return new Date(Date.UTC(Number(match[1]), Number(match[2]) - 1, Number(match[3]), 12));
}

function Empty() {
  return (
    <span className="text-text-placeholder" aria-hidden>
      –
    </span>
  );
}

export function TagList({ tags }: { tags: readonly TagRef[] }) {
  return (
    <span className="flex min-w-0 flex-wrap gap-1">
      {tags.map((tag) => (
        <Tag key={tag.id} colour={tag.color}>
          {tag.name}
        </Tag>
      ))}
    </span>
  );
}

export function OptionImage({ url, size = 'sm' }: { url: string; size?: 'sm' | 'lg' }) {
  return <img src={url} alt="" className={`${size === 'lg' ? 'size-avatar-32' : 'size-avatar-18'} shrink-0 rounded-sm border border-border object-cover`} />;
}

function OptionValue({ field, option }: { field: CustomField; option: string }) {
  const image = field.optionImages?.[option];
  if (!image) return <span>{option}</span>;
  return (
    <span className="inline-flex min-w-0 items-center gap-1.5">
      <OptionImage url={image.url} />
      <span className="truncate">{option}</span>
    </span>
  );
}

export function OwnerName({ ownerId }: { ownerId: string | null }) {
  if (ownerId === null) return <Empty />;
  return <PersonName userId={ownerId} />;
}

export function Value({ of: ref, row, full = false }: { of: FieldRef; row: RecordRow; full?: boolean }): ReactNode {
  const { t, format } = useApp();
  const value = valueOf(row, ref);
  if (ref.source === 'standard') {
    const field = ref.field;
    switch (field.type) {
      case 'tags':
        return isEmpty(value) ? <Empty /> : <TagList tags={value as TagRef[]} />;
      case 'owner':
        return <OwnerName ownerId={(value as string | null) ?? null} />;
      case 'followers':
        return isEmpty(value) ? <Empty /> : <Mono>{format.number((value as string[]).length)}</Mono>;
      case 'created':
        return typeof value === 'string' ? <Mono>{format.date(new Date(value))}</Mono> : <Empty />;
      case 'date': {
        const date = typeof value === 'string' ? calendarDate(value) : null;
        return date ? <Mono>{format.calendarDate(date)}</Mono> : <Empty />;
      }
      case 'phone':
        return typeof value === 'string' && value ? <Mono dir="ltr">{displayPhone(value)}</Mono> : <Empty />;
      case 'choice': {
        const option = field.options?.find((o) => o.value === value);
        return option ? <span>{choiceText(t, option.label)}</span> : <Empty />;
      }
      case 'money':
        return isMoney(value) ? <MoneyValue value={value} /> : <Empty />;
      case 'number':
        return typeof value === 'number' ? <Mono>{format.number(value)}</Mono> : <Empty />;
      case 'datetime':
        return typeof value === 'string' ? <DueValue at={value} overdue={row['overdue'] === true} /> : <Empty />;
      case 'boolean':
        return typeof value === 'boolean' ? <span>{value ? t('records.value.yes') : t('records.value.no')}</span> : <Empty />;
      case 'records': {
        const names = ((row['about'] as { name: string }[] | undefined) ?? []).map((r) => r.name || t('records.unnamed'));
        return names.length ? <span>{names.join(', ')}</span> : <Empty />;
      }
      case 'assignees':
        return <UserIdsValue ids={Array.isArray(value) ? (value as string[]) : []} />;
      default:
        return typeof value === 'string' && value ? <span>{value}</span> : <Empty />;
    }
  }
  if (isEmpty(value)) return <Empty />;
  switch (ref.field.type) {
    case 'money':
      return typeof value === 'number' ? <OwnMoney micros={unitMicros(value)} /> : <span>{String(value)}</span>;
    case 'file':
      return <FileValue file={value} recordId={row.id} full={full} />;
    case 'number':
    case 'calculated':
      return typeof value === 'number' ? <Mono>{format.number(value)}</Mono> : <span>{String(value)}</span>;
    case 'date': {
      const date = typeof value === 'string' ? calendarDate(value) : null;
      return date ? <Mono>{format.calendarDate(date)}</Mono> : <span>{String(value)}</span>;
    }
    case 'checkbox':
      return <span>{value === true ? t('records.value.yes') : t('records.value.no')}</span>;
    case 'datetime':
      return typeof value === 'string' ? <Mono>{format.dateTime(new Date(value))}</Mono> : <span>{String(value)}</span>;
    case 'users':
      return <UserIdsValue ids={Array.isArray(value) ? value.filter((v): v is string => typeof v === 'string') : []} />;
    case 'single-choice':
      return <OptionValue field={ref.field} option={String(value)} />;
    case 'multiple-choice': {
      const field = ref.field;
      if (!Array.isArray(value)) return <span>{String(value)}</span>;
      if (!value.some((v) => field.optionImages?.[String(v)])) return <TagList tags={value.map((v) => ({ id: String(v), name: String(v), color: null, category: null }))} />;
      return (
        <span className="flex min-w-0 flex-wrap gap-2">
          {value.map((v) => (
            <OptionValue key={String(v)} field={field} option={String(v)} />
          ))}
        </span>
      );
    }
    case 'rich-text':
      if (typeof value !== 'string') return <span>{String(value)}</span>;
      return full ? <MarkdownText text={value} className="text-body" /> : <span className="truncate">{plainMarkdown(value)}</span>;
    case 'phone':
      return <Mono dir="ltr">{displayPhone(String(value))}</Mono>;
    case 'link':
      return (
        <a href={String(value)} target="_blank" rel="noreferrer noopener" className="text-text-accent hover:underline">
          {String(value)}
        </a>
      );
    default:
      return <span>{typeof value === 'string' || typeof value === 'number' || typeof value === 'boolean' ? String(value) : JSON.stringify(value)}</span>;
  }
}
