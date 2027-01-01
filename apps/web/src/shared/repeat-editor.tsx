// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Checkbox, cn, Input, Label, Mono, Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from '@mados/ui';
import type { ReactNode } from 'react';
import { useApp } from '../app-context.tsx';
import type { MessageKey } from '../i18n/translator.ts';
import { ZonePicker, zoneCity } from './zone-picker.tsx';

export interface Repeat {
  rule: string;
  timeZone: string;
  startsOn: string;
  startsAt?: string;
}

const FREQUENCIES = ['none', 'DAILY', 'WEEKLY', 'MONTHLY', 'custom'] as const;
type Frequency = (typeof FREQUENCIES)[number];
export const LAST_DAY = -1;
const MONTH_DAYS = Array.from({ length: 31 }, (_, i) => i + 1);
const isLast = (day: number) => day === LAST_DAY || day === 31;
const RULE_DAYS = ['MO', 'TU', 'WE', 'TH', 'FR', 'SA', 'SU'] as const;
const DAY_WORD = { MO: 'mon', TU: 'tue', WE: 'wed', TH: 'thu', FR: 'fri', SA: 'sat', SU: 'sun' } as const;

export function readRule(rule: string): { frequency: Frequency; days: string[]; monthDay: number } {
  const parts = Object.fromEntries(rule.split(';').map((p) => p.split('=') as [string, string]));
  const keys = Object.keys(parts);
  if (parts['FREQ'] === 'DAILY' && keys.length === 1) return { frequency: 'DAILY', days: [], monthDay: 1 };
  if (parts['FREQ'] === 'WEEKLY' && keys.every((k) => k === 'FREQ' || k === 'BYDAY')) return { frequency: 'WEEKLY', days: parts['BYDAY']?.split(',') ?? [], monthDay: 1 };
  if (parts['FREQ'] === 'MONTHLY' && keys.every((k) => k === 'FREQ' || k === 'BYMONTHDAY')) return { frequency: 'MONTHLY', days: [], monthDay: Number(parts['BYMONTHDAY'] ?? 1) || 1 };
  return { frequency: 'custom', days: [], monthDay: 1 };
}

function writeRule(frequency: Frequency, days: readonly string[], monthDay: number, custom: string): string {
  if (frequency === 'DAILY') return 'FREQ=DAILY';
  if (frequency === 'WEEKLY') return days.length ? `FREQ=WEEKLY;BYDAY=${RULE_DAYS.filter((d) => days.includes(d)).join(',')}` : 'FREQ=WEEKLY';
  if (frequency === 'MONTHLY') return `FREQ=MONTHLY;BYMONTHDAY=${monthDay}`;
  return custom;
}

function Part({ label, htmlFor, hint, error, children }: { label: ReactNode; htmlFor?: string; hint?: ReactNode; error?: string | null; children: ReactNode }) {
  return (
    <div className="flex min-w-0 flex-col gap-1">
      {htmlFor ? (
        <Label htmlFor={htmlFor} className="text-small-medium text-text-secondary">
          {label}
        </Label>
      ) : (
        <span className="text-small-medium text-text-secondary">{label}</span>
      )}
      {children}
      {hint ? <p className="text-small text-text-muted">{hint}</p> : null}
      {error ? (
        <p role="alert" className="text-small text-danger">
          {error}
        </p>
      ) : null}
    </div>
  );
}

export function newRepeat(timeZone: string, today: string, at = '09:00'): Repeat {
  return { rule: 'FREQ=WEEKLY;BYDAY=MO', timeZone, startsOn: today, startsAt: at };
}

export function RepeatEditor({ value, onChange, fallback, error, optional = false, fromToday = false, skipsShortMonths = false, idPrefix = 'repeat' }: {
  value: Repeat | null;
  onChange: (next: Repeat | null) => void;
  fallback: Repeat;
  error?: string | null;
  optional?: boolean;
  fromToday?: boolean;
  skipsShortMonths?: boolean;
  idPrefix?: string;
}) {
  const { t } = useApp();
  const read = value ? readRule(value.rule) : { frequency: 'none' as Frequency, days: [] as string[], monthDay: 1 };
  const base: Repeat = value ?? fallback;
  const set = (frequency: Frequency, days: readonly string[], monthDay: number) => onChange(frequency === 'none' ? null : { ...base, rule: writeRule(frequency, days, monthDay, base.rule) });
  const choices = optional ? FREQUENCIES : FREQUENCIES.filter((f) => f !== 'none');
  return (
    <div className="flex flex-col gap-3">
      <Part label={t('shared.repeat.repeat')} htmlFor={`${idPrefix}-frequency`} error={error ?? null}>
        <Select value={read.frequency} onValueChange={(next) => set(next as Frequency, next === 'WEEKLY' ? ['MO'] : read.days, read.monthDay)}>
          <SelectTrigger id={`${idPrefix}-frequency`} className="sm:w-64" data-testid={`${idPrefix}-frequency`}>
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            {choices.map((f) => (
              <SelectItem key={f} value={f} data-testid={`${idPrefix}-frequency-${f}`}>
                {t(`shared.repeat.${f}` as MessageKey)}
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
      </Part>
      {value && read.frequency === 'WEEKLY' ? (
        <Part label={t('shared.repeat.days')}>
          <div className="flex flex-wrap gap-3">
            {RULE_DAYS.map((d) => (
              <label key={d} className="flex items-center gap-1.5 text-body text-text">
                <Checkbox checked={read.days.includes(d)} onCheckedChange={(on) => set('WEEKLY', on === true ? [...read.days, d] : read.days.filter((x) => x !== d), read.monthDay)} data-testid={`${idPrefix}-day-${d}`} />
                {t(`shared.day.${DAY_WORD[d]}` as MessageKey)}
              </label>
            ))}
          </div>
        </Part>
      ) : null}
      {value && read.frequency === 'MONTHLY' ? (
        <Part label={t('shared.repeat.monthDay')} htmlFor={`${idPrefix}-month-day`}>
          <Select value={String(!skipsShortMonths && isLast(read.monthDay) ? 31 : read.monthDay)} onValueChange={(day) => set('MONTHLY', [], Number(day))}>
            <SelectTrigger id={`${idPrefix}-month-day`} className="sm:w-64" data-testid={`${idPrefix}-month-day`}>
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              {(skipsShortMonths ? [...MONTH_DAYS, LAST_DAY] : MONTH_DAYS).map((day) => (
                <SelectItem key={day} value={String(day)}>
                  {day === LAST_DAY || (day === 31 && !skipsShortMonths) ? t('shared.repeat.lastDay') : day}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        </Part>
      ) : null}
      {value && read.frequency === 'custom' ? (
        <Part label={t('shared.repeat.rule')} htmlFor={`${idPrefix}-rule`} hint={t('shared.repeat.ruleHint')}>
          <Input id={`${idPrefix}-rule`} className="font-mono text-mono" value={value.rule} onChange={(e) => onChange({ ...value, rule: e.target.value })} />
        </Part>
      ) : null}
      {value ? (
        <div className={cn('grid gap-3', fromToday ? 'sm:grid-cols-2' : 'sm:grid-cols-3')}>
          <Part label={t('shared.repeat.at')} htmlFor={`${idPrefix}-at`}>
            <Input id={`${idPrefix}-at`} type="time" className="font-mono text-mono" value={value.startsAt ?? '09:00'} onChange={(e) => onChange({ ...value, startsAt: e.target.value })} data-testid={`${idPrefix}-at`} />
          </Part>
          {fromToday ? null : (
            <Part label={t('shared.repeat.from')} htmlFor={`${idPrefix}-from`}>
              <Input id={`${idPrefix}-from`} type="date" className="font-mono text-mono" value={value.startsOn} onChange={(e) => onChange({ ...value, startsOn: e.target.value })} />
            </Part>
          )}
          <Part label={t('shared.repeat.zone')} htmlFor={`${idPrefix}-zone`}>
            <ZonePicker id={`${idPrefix}-zone`} value={value.timeZone} onChange={(timeZone) => onChange({ ...value, timeZone })} label={t('shared.repeat.zone')} testId={`${idPrefix}-zone`} />
          </Part>
        </div>
      ) : null}
    </div>
  );
}

export function useRepeatText(): (repeat: Repeat) => ReactNode {
  const { t } = useApp();
  return (repeat) => {
    const read = readRule(repeat.rule);
    const at = repeat.startsAt ?? '09:00';
    if (read.frequency === 'custom') return <Mono className="text-mono-meta">{repeat.rule}</Mono>;
    const days = read.days
      .filter((d): d is (typeof RULE_DAYS)[number] => (RULE_DAYS as readonly string[]).includes(d))
      .map((d) => t(`shared.day.${DAY_WORD[d]}` as MessageKey))
      .join(', ');
    const when =
      read.frequency === 'WEEKLY' && days
        ? t('shared.repeat.weeklyOn', { days })
        : read.frequency === 'MONTHLY'
          ? isLast(read.monthDay)
            ? t('shared.repeat.monthlyLast')
            : t('shared.repeat.monthlyOn', { day: read.monthDay })
          : t(`shared.repeat.${read.frequency}` as MessageKey);
    return t('shared.repeat.text', { when, at, zone: zoneCity(repeat.timeZone) });
  };
}
