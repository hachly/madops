// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

export const MICROS = 1_000_000;

export interface Money {
  amountMicros: number;
  currency: string;
}

export class MoneyError extends Error {
  readonly path: string;
  readonly reason: 'currency' | 'range' | 'quantity';
  constructor(path: string, reason: MoneyError['reason'], message: string) {
    super(message);
    this.name = 'MoneyError';
    this.path = path;
    this.reason = reason;
  }
}

export function exact(amount: Money, path = 'amount'): Money {
  if (!Number.isSafeInteger(amount.amountMicros)) {
    throw new MoneyError(path, 'range', `That amount is too large: amounts stay below ${Math.floor(Number.MAX_SAFE_INTEGER / MICROS)} ${amount.currency}.`);
  }
  return amount;
}

const ZERO_DECIMAL = new Set(['BIF', 'CLP', 'DJF', 'GNF', 'ISK', 'JPY', 'KMF', 'KRW', 'PYG', 'RWF', 'UGX', 'UYI', 'VND', 'VUV', 'XAF', 'XOF', 'XPF']);
const THREE_DECIMAL = new Set(['BHD', 'IQD', 'JOD', 'KWD', 'LYD', 'OMR', 'TND']);

export function minorUnit(currency: string): number {
  if (ZERO_DECIMAL.has(currency)) return MICROS;
  if (THREE_DECIMAL.has(currency)) return 1_000;
  return 10_000;
}

export function chargeStep(currency: string): number {
  return currency === 'MGA' ? MICROS : Math.max(minorUnit(currency), 10_000);
}

export function decimalsOf(currency: string): number {
  const unit = minorUnit(currency);
  return unit === MICROS ? 0 : unit === 1_000 ? 3 : 2;
}

export function isWholeMinor(amountMicros: number, currency: string): boolean {
  return Number.isSafeInteger(amountMicros) && amountMicros % minorUnit(currency) === 0;
}

export function roundMinor(amountMicros: number, currency: string): number {
  const unit = chargeStep(currency);
  const sign = amountMicros < 0 ? -1 : 1;
  const abs = Math.abs(amountMicros);
  return sign * Math.floor((abs + unit / 2) / unit) * unit;
}

export function share(amountMicros: number, numerator: number, denominator: number, currency: string): number {
  const result = (BigInt(amountMicros) * BigInt(numerator) * 2n + BigInt(denominator)) / (BigInt(denominator) * 2n);
  return exact({ amountMicros: roundMinor(Number(result), currency), currency }).amountMicros;
}

const signCounts = new Map<string, Map<string, number>>();
const displays = new Map<string, 'symbol' | 'narrowSymbol'>();

function signOf(locale: string, currency: string, currencyDisplay: 'symbol' | 'narrowSymbol'): string | undefined {
  return new Intl.NumberFormat(locale, { style: 'currency', currency, currencyDisplay }).formatToParts(0).find((p) => p.type === 'currency')?.value;
}

function signableCodes(locale: string): Set<string> {
  const codes = new Set(Intl.supportedValuesOf('currency'));
  const names = [new Intl.DisplayNames([locale], { type: 'currency', fallback: 'none' }), new Intl.DisplayNames(['en'], { type: 'currency', fallback: 'none' })];
  for (let a = 65; a <= 90; a++) {
    for (let b = 65; b <= 90; b++) {
      for (let c = 65; c <= 90; c++) {
        const code = String.fromCharCode(a, b, c);
        if (names.some((n) => n.of(code) !== undefined)) codes.add(code);
      }
    }
  }
  return codes;
}

export function currencyDisplay(locale: string, currency: string): 'symbol' | 'narrowSymbol' {
  const key = `${locale}|${currency}`;
  const known = displays.get(key);
  if (known) return known;
  let display: 'symbol' | 'narrowSymbol' = 'symbol';
  try {
    if (signOf(locale, currency, 'symbol') === currency) {
      let counts = signCounts.get(locale);
      if (!counts) {
        counts = new Map();
        for (const code of signableCodes(locale)) {
          const sign = signOf(locale, code, 'narrowSymbol');
          if (sign !== undefined && sign !== code) counts.set(sign, (counts.get(sign) ?? 0) + 1);
        }
        signCounts.set(locale, counts);
      }
      const narrow = signOf(locale, currency, 'narrowSymbol');
      if (narrow !== undefined && narrow !== currency && counts.get(narrow) === 1) display = 'narrowSymbol';
    }
  } catch {
  }
  displays.set(key, display);
  return display;
}
