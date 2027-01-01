// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { isLocalDate, offsetAt } from '@mados/shared/local-time';
import { cn, Input } from '@mados/ui';
import { useEffect, useState, type ComponentProps } from 'react';
import { useApp } from '../app-context.tsx';
import { dayEnd, dayStart, deviceTimeZone, fromZonedInput, toZonedInput } from '../i18n/format.ts';
import { zoneCity } from './zone-picker.tsx';

export function saneDate(value: string): string | null {
  const year = Number(value.slice(0, 4));
  return isLocalDate(value) && year >= 1900 && year <= 2199 ? value : null;
}

const SETTLE_MS = 300;

export function useSettledDate(date: string): string | null {
  const [settled, setSettled] = useState(date);
  useEffect(() => {
    const timer = window.setTimeout(() => setSettled(date), SETTLE_MS);
    return () => window.clearTimeout(timer);
  }, [date]);
  return settled === date ? saneDate(date) : null;
}

type InputProps = Omit<ComponentProps<typeof Input>, 'type' | 'value' | 'onChange'>;

export function DateInput({ value, onDate, ...props }: { value: string; onDate: (date: string) => void } & InputProps) {
  const [text, setText] = useState(value);
  useEffect(() => setText((shown) => ((saneDate(shown) ?? '') === value ? shown : value)), [value]);
  return (
    <Input
      {...props}
      type="date"
      value={text}
      onChange={(e) => {
        setText(e.target.value);
        onDate(saneDate(e.target.value) ?? '');
      }}
    />
  );
}

export function ZoneNote({ zone, at, className }: { zone: string; at?: string | null | undefined; className?: string }) {
  const { t } = useApp();
  const moment = at ? Date.parse(at) : Date.now();
  if (offsetAt(moment, zone) === offsetAt(moment, deviceTimeZone())) return null;
  return <span className={cn('shrink-0 text-small text-text-muted', className)} data-testid="zone-note">{t('shared.zone.time', { zone: zoneCity(zone) })}</span>;
}

interface DateTimeInputProps extends Omit<InputProps, 'min' | 'max'> {
  zone: string;
  value: string | null;
  onChange: (at: string | null) => void;
  min?: string | null | undefined;
  max?: string | null | undefined;
  note?: boolean;
  day?: 'start' | 'end' | undefined;
}

export function DateTimeInput({ zone, value, onChange, onBlur, min, max, day, note = true, ...props }: DateTimeInputProps) {
  const instantOf = day === 'start' ? dayStart : day === 'end' ? dayEnd : fromZonedInput;
  const typedOf = (at: string) => (day ? toZonedInput(at, zone).slice(0, 10) : toZonedInput(at, zone));
  const read = (typed: string) => (saneDate(typed.slice(0, 10)) ? instantOf(typed, zone) : null);
  const shown = value ? typedOf(value) : '';
  const [text, setText] = useState(shown);
  useEffect(() => setText((typed) => (shown === '' && read(typed) === null ? typed : shown)), [shown]);
  return (
    <>
      <Input
        {...props}
        type={day ? 'date' : 'datetime-local'}
        min={min ? typedOf(min) : undefined}
        max={max ? typedOf(max) : undefined}
        value={text}
        onChange={(e) => {
          setText(e.target.value);
          onChange(read(e.target.value));
        }}
        onBlur={(e) => {
          onBlur?.(e);
          setText(shown);
        }}
      />
      {note ? <ZoneNote zone={zone} at={value} className="block pt-1" /> : null}
    </>
  );
}
