// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { addressText } from '@mados/shared';
import { displayPhone } from '@mados/shared/phone';
import type { Formatters } from '../i18n/format.ts';
import type { Translate } from '../i18n/translator.ts';
import { calendarDate } from './values.tsx';

export interface AnswerFile {
  id: string;
  name: string;
}

export function filesOf(value: unknown): AnswerFile[] {
  return Array.isArray(value) ? (value as unknown[]).filter((v): v is AnswerFile => typeof v === 'object' && v !== null && 'id' in v && typeof v.id === 'string' && 'name' in v && typeof v.name === 'string') : [];
}

export function answerText(value: unknown, type: string | null | undefined, t: Translate, format: Formatters): string {
  const files = filesOf(value);
  if (files.length > 0) return files.map((f) => f.name).join(', ');
  if (typeof value === 'string') {
    if (type === 'phone') return displayPhone(value);
    const day = type === 'date' ? calendarDate(value) : null;
    return day ? format.calendarDate(day) : value;
  }
  if (typeof value === 'number') return String(value);
  if (typeof value === 'boolean') return t(value ? 'records.value.yes' : 'records.value.no');
  if (Array.isArray(value) && value.every((v) => typeof v === 'string')) return value.join(', ');
  if (Array.isArray(value) && type === 'payment') return value.flatMap((v: { name?: string }) => v.name ?? []).join(', ') || t('records.value.yes');
  if (value && typeof value === 'object' && 'amountMicros' in value && 'currency' in value) {
    const m = value;
    if (typeof m.amountMicros === 'number' && typeof m.currency === 'string') return format.micros(m.amountMicros, m.currency);
  }
  return addressText(value) ?? JSON.stringify(value);
}
