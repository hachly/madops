// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { cn, Input } from '@mados/ui';
import { useEffect, useId, useMemo, useRef, useState, type CSSProperties } from 'react';
import { currencyDisplay } from '@mados/shared/money';
import { useApp } from '../app-context.tsx';
import { isCurrencyCode, readMicros, typedMicros } from '../i18n/format.ts';

export interface MoneyInputProps {
  value: number | null;
  onChange: (amountMicros: number | null) => void;
  currency?: string;
  label?: string;
  placeholder?: number | null;
  id?: string;
  disabled?: boolean;
  signed?: boolean;
  className?: string;
}

export function useMoneyProblem(): (text: string, currency?: string) => string | null {
  const { prefs, t } = useApp();
  return (text, currency) => {
    const reading = readMicros(text, currency);
    if (reading === null || ('micros' in reading && reading.micros >= 0)) return null;
    return t('shared.money.malformed', { typed: text.trim(), example: new Intl.NumberFormat(prefs.locale, { numberingSystem: 'latn', minimumFractionDigits: 2 }).format(1234.56) });
  };
}

export function MoneyInput({ value, onChange, currency, label, placeholder, id, disabled, signed = false, className }: MoneyInputProps) {
  const { prefs, t, format } = useApp();
  const noteId = useId();
  const symbol = useMemo(() => {
    if (!currency || !isCurrencyCode(currency)) return currency;
    const parts = new Intl.NumberFormat(prefs.locale, { style: 'currency', currency, currencyDisplay: currencyDisplay(prefs.locale, currency) }).formatToParts(0);
    return parts.find((p) => p.type === 'currency')?.value ?? currency;
  }, [prefs.locale, currency]);
  const shown = (micros: number | null) => (micros === null ? '' : typedMicros(micros, prefs.locale));
  const read = (words: string): number | null | undefined => {
    const reading = readMicros(words, currency);
    if (reading === null) return null;
    return 'micros' in reading && (signed || reading.micros >= 0) ? reading.micros : undefined;
  };
  const [text, setText] = useState(() => shown(value));
  const [note, setNote] = useState<string | null>(null);
  const before = useRef(value);
  useEffect(() => {
    if (read(text) !== value) {
      setText(shown(value));
      setNote(null);
    }
  }, [value]);
  const settle = () => {
    if (read(text) === undefined) {
      const kept = before.current;
      const typed = text.trim();
      setNote(kept === null ? t('shared.money.keptEmpty', { typed }) : t('shared.money.kept', { typed, amount: currency ? format.micros(kept, currency) : shown(kept) }));
      setText(shown(kept));
      if (kept !== value) onChange(kept);
      return;
    }
    setText(shown(value));
    before.current = value;
  };
  const long = symbol !== undefined && symbol.length > 2;
  return (
    <div className={cn('relative', className)} style={{ '--sign': `calc(${String(symbol?.length ?? 0)}ch + 1.375rem)` } as CSSProperties}>
      {symbol && (
        <span aria-hidden className="pointer-events-none absolute start-2.5 top-0 flex h-control items-center font-mono text-mono text-text-muted">
          {symbol}
        </span>
      )}
      <Input
        {...(id ? { id } : {})}
        {...(label ? { 'aria-label': label } : {})}
        inputMode="decimal"
        autoComplete="off"
        disabled={disabled}
        {...(note !== null ? { 'aria-describedby': noteId } : {})}
        className={cn('font-mono text-mono', symbol && (long ? 'ps-(--sign)' : 'ps-8'))}
        placeholder={placeholder === undefined ? undefined : shown(placeholder)}
        value={text}
        onChange={(e) => {
          setText(e.target.value);
          setNote(null);
          const micros = read(e.target.value);
          if (micros !== undefined) onChange(micros);
        }}
        onFocus={() => {
          before.current = value;
        }}
        onBlur={settle}
        onKeyDown={(e) => {
          if (e.key === 'Enter') settle();
        }}
      />
      {note !== null ? (
        <span id={noteId} role="status" className="mt-1 block text-small text-text-muted" data-testid="money-input-note">
          {note}
        </span>
      ) : null}
    </div>
  );
}
