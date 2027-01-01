// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { addDays, dateOf, instantAt, isLocalDate, isLocalTime, namedZone, offsetAt, readableZone, startOfDay, type LocalDate } from '@mados/shared/local-time';
import { currencyDisplay } from '@mados/shared/money';
import { decimalMarkOf, MoneyTextError, microsOfText } from '@mados/shared/money-text';
import { textDirection } from '@mados/shared/text-direction';

export type HourCycle = 'h12' | 'h23';

export interface FormatOptions {
  locale: string;
  dateLocale: string;
  timeZone: string;
  hourCycle: HourCycle;
}

export interface Formatters {
  date: (value: Date) => string;
  calendarDate: (value: Date) => string;
  month: (value: Date) => string;
  time: (value: Date) => string;
  dateTime: (value: Date) => string;
  zonedTime: (value: Date) => string;
  when: (value: Date) => string;
  day: (value: Date) => string;
  number: (value: number) => string;
  length: (minutes: number) => string;
  money: (value: number, currency: string) => string;
  micros: (amountMicros: number | bigint, currency: string) => string;
  unitPrice: (amountMicros: number | bigint, currency: string) => string;
  list: (values: readonly string[]) => string;
  dateLocale: string;
}

export function dateLocaleFor(locale: string, dateLocale: string): string {
  const read = new Intl.Locale(dateLocale);
  if (read.language === new Intl.Locale(locale).language) return dateLocale;
  const { region } = read.maximize();
  return region ? `${locale}-${region}` : locale;
}

export const isCurrencyCode = (currency: string) => /^[a-z]{3}$/i.test(currency);

function wholeMicros(amountMicros: number | bigint): bigint | null {
  if (typeof amountMicros === 'bigint') return amountMicros;
  return Number.isFinite(amountMicros) ? BigInt(Math.round(amountMicros)) : null;
}

function shownMicros(format: Intl.NumberFormat, amountMicros: number | bigint): string {
  const micros = wholeMicros(amountMicros);
  if (micros === null) return '';
  const abs = micros < 0n ? -micros : micros;
  const unit = 10n ** BigInt(Math.max(0, 6 - (format.resolvedOptions().maximumFractionDigits ?? 2)));
  if (abs > 0n && abs * 2n < unit) return `${micros < 0n ? '-' : ''}<${format.format(microsToDecimal(unit) as Intl.StringNumericLiteral)}`;
  return format.format(microsToDecimal(micros) as Intl.StringNumericLiteral);
}

export function microsToDecimal(amountMicros: number | bigint): string {
  const n = wholeMicros(amountMicros);
  if (n === null) return '';
  const abs = n < 0n ? -n : n;
  const fraction = (abs % 1_000_000n).toString().padStart(6, '0').replace(/0+$/, '');
  return `${n < 0n ? '-' : ''}${(abs / 1_000_000n).toString()}${fraction ? `.${fraction}` : ''}`;
}

export function addMicros(...amounts: (number | bigint)[]): number {
  let sum = 0n;
  for (const amount of amounts) {
    const micros = wholeMicros(amount);
    if (micros === null) return NaN;
    sum += micros;
  }
  return Number(sum);
}

export type MicrosReading = { micros: number } | { problem: 'malformed' };

export function readMicros(text: string, currency?: string): MicrosReading | null {
  const cleaned = text.replace(/[\s\u00a0\u2007\u2009\u202f\u200e\u200f\u061c\u202a-\u202e\u2066-\u2069]/g, '');
  if (cleaned === '') return null;
  const malformed = { problem: 'malformed' } as const;
  const minus = /^[-\u2212]/.test(cleaned);
  const body = minus ? cleaned.slice(1) : cleaned;
  if (!/^[\d.,]+$/.test(body) || !/\d/.test(body)) {
    if (currency === undefined) return malformed;
    try {
      return { micros: microsOfText(cleaned, { currency }) };
    } catch (error) {
      if (error instanceof MoneyTextError) return malformed;
      throw error;
    }
  }
  const exact = (whole: string, fraction: string): MicrosReading => {
    if (!/^\d*$/.test(whole) || !/^\d{0,6}$/.test(fraction)) return malformed;
    const micros = BigInt(whole || '0') * 1_000_000n + BigInt(fraction.padEnd(6, '0') || '0');
    if (micros > BigInt(Number.MAX_SAFE_INTEGER)) return malformed;
    return { micros: minus ? -Number(micros) : Number(micros) };
  };
  const grouped = (digits: string, mark: string): string | null => (new RegExp(`^\\d{1,3}(?:\\${mark}\\d{3})*$`).test(digits) ? digits.split(mark).join('') : null);
  const at = Math.max(body.lastIndexOf('.'), body.lastIndexOf(','));
  if (at < 0) return exact(body, '');
  const mark = body.charAt(at);
  const other = mark === '.' ? ',' : '.';
  const before = body.slice(0, at);
  const after = body.slice(at + 1);
  const decimal = decimalMarkOf(body, currency) !== null;
  if (!decimal) {
    const whole = body.includes(other) ? null : grouped(body, mark);
    return whole === null ? malformed : exact(whole, '');
  }
  if (before.includes(mark)) return malformed;
  const whole = before.includes(other) ? grouped(before, other) : before;
  return whole === null ? malformed : exact(whole, after);
}

export function typedMicros(amountMicros: number, locale: string): string {
  const exact = microsToDecimal(amountMicros);
  if (exact === '') return '';
  const minimumFractionDigits = exact.split('.')[1]?.length === 3 ? 4 : 0;
  return new Intl.NumberFormat(locale, { numberingSystem: 'latn', useGrouping: false, minimumFractionDigits, maximumFractionDigits: 6 }).format(exact as Intl.StringNumericLiteral);
}

export function parseMicros(text: string, currency?: string): number | null {
  const reading = readMicros(text, currency);
  return reading !== null && 'micros' in reading && reading.micros >= 0 ? reading.micros : null;
}

export function toZonedInput(iso: string, timeZone: string): string {
  const at = Date.parse(iso);
  return Number.isNaN(at) ? '' : new Date(at + offsetAt(at, timeZone)).toISOString().slice(0, 16);
}

export function fromZonedInput(value: string, timeZone: string): string | null {
  const [date = '', time = ''] = value.split('T');
  return isLocalDate(date) && isLocalTime(time) ? new Date(instantAt(date, time, timeZone)).toISOString() : null;
}

export const today = (timeZone: string): LocalDate => dateOf(Date.now(), timeZone);

export function dayStart(day: string, timeZone: string): string | null {
  return isLocalDate(day) ? new Date(startOfDay(day, timeZone)).toISOString() : null;
}

export function dayEnd(day: string, timeZone: string): string | null {
  return isLocalDate(day) ? new Date(startOfDay(addDays(day, 1), timeZone) - 1).toISOString() : null;
}

export function dayRange(days: { from: string; to: string }, timeZone: string): { from?: string; to?: string } {
  const from = dayStart(days.from, timeZone);
  const to = dayEnd(days.to, timeZone);
  return { ...(from ? { from } : {}), ...(to ? { to } : {}) };
}

export function clockOptions(hourCycle: HourCycle) {
  return { hour: hourCycle === 'h23' ? '2-digit' : 'numeric', minute: '2-digit', hourCycle } as const;
}

const priceIn = (locale: string) => (price: string) =>
  price === '' || textDirection(locale) === 'ltr' || /\p{Script=Arabic}/u.test(price) ? price : `\u2066${price.replaceAll('\u200f', '')}\u2069`;

const shown = (format: Intl.DateTimeFormat, at: Date) => (Number.isNaN(at.getTime()) ? '' : format.format(at));

export function createFormatters({ locale, dateLocale, timeZone: zone, hourCycle }: FormatOptions): Formatters {
  const timeZone = readableZone(zone);
  const clock = clockOptions(hourCycle);
  const words = dateLocaleFor(locale, dateLocale);
  let date: Intl.DateTimeFormat | undefined;
  let calendarDate: Intl.DateTimeFormat | undefined;
  let month: Intl.DateTimeFormat | undefined;
  let time: Intl.DateTimeFormat | undefined;
  let dateTime: Intl.DateTimeFormat | undefined;
  let zoned: Intl.DateTimeFormat | undefined;
  let when: Intl.DateTimeFormat | undefined;
  let day: Intl.DateTimeFormat | undefined;
  let number: Intl.NumberFormat | undefined;
  let list: Intl.ListFormat | undefined;
  const units = (value: number, unit: 'minute' | 'hour' | 'day') => new Intl.NumberFormat(locale, { style: 'unit', unit, unitDisplay: 'long' }).format(value);
  const currencies = new Map<string, Intl.NumberFormat>();
  const unitPrices = new Map<string, Intl.NumberFormat>();
  const price = priceIn(locale);
  const inCurrency = (currency: string): Intl.NumberFormatOptions => (isCurrencyCode(currency) ? { style: 'currency', currency, currencyDisplay: currencyDisplay(locale, currency) } : { maximumFractionDigits: 2 });
  function money(currency: string): Intl.NumberFormat {
    let format = currencies.get(currency);
    if (!format) {
      format = new Intl.NumberFormat(locale, inCurrency(currency));
      currencies.set(currency, format);
    }
    return format;
  }
  function unitPrice(currency: string): Intl.NumberFormat {
    let format = unitPrices.get(currency);
    if (!format) {
      const digits = money(currency).resolvedOptions().maximumFractionDigits ?? 2;
      format = new Intl.NumberFormat(locale, { ...inCurrency(currency), minimumFractionDigits: digits, maximumFractionDigits: Math.max(digits, 6) });
      unitPrices.set(currency, format);
    }
    return format;
  }
  return {
    dateLocale: words,
    list: (values) => (list ??= new Intl.ListFormat(locale, { style: 'long', type: 'conjunction' })).format(values),
    date: (v) => shown(date ??= new Intl.DateTimeFormat(dateLocale, { timeZone }), v),
    calendarDate: (v) => shown(calendarDate ??= new Intl.DateTimeFormat(dateLocale, { timeZone: 'UTC' }), v),
    month: (v) => shown(month ??= new Intl.DateTimeFormat(words, { timeZone: 'UTC', month: 'long', year: 'numeric' }), v),
    time: (v) => shown(time ??= new Intl.DateTimeFormat(words, { timeZone, ...clock }), v),
    dateTime: (v) => shown(dateTime ??= new Intl.DateTimeFormat(dateLocale, { timeZone, year: 'numeric', month: 'numeric', day: 'numeric', ...clock }), v),
    zonedTime: (v) => shown(zoned ??= new Intl.DateTimeFormat(words, { timeZone, ...clock, timeZoneName: 'short' }), v),
    when: (v) => shown(when ??= new Intl.DateTimeFormat(words, { timeZone, weekday: 'short', day: 'numeric', month: 'short', ...clock, timeZoneName: 'short' }), v),
    day: (v) => shown(day ??= new Intl.DateTimeFormat(words, { timeZone, weekday: 'long', day: 'numeric', month: 'long' }), v),
    number: (v) => (number ??= new Intl.NumberFormat(locale)).format(v),
    length: (v) => {
      if (v < 60) return units(v, 'minute');
      if (v % 60) return `${Math.floor(v / 60)} h ${v % 60} min`;
      return v > 1440 && v % 1440 === 0 ? units(v / 1440, 'day') : units(v / 60, 'hour');
    },
    money: (v, currency) => price(!Number.isFinite(v) ? '' : v !== 0 && Math.abs(v) < 1 ? shownMicros(money(currency), Math.round(v * 1_000_000)) : money(currency).format(v)),
    micros: (v, currency) => price(shownMicros(money(currency), v)),
    unitPrice: (v, currency) => {
      const exact = microsToDecimal(v);
      return exact === '' ? '' : price(unitPrice(currency).format(exact as Intl.StringNumericLiteral));
    },
  };
}

export function deviceTimeZone(): string {
  return namedZone(Intl.DateTimeFormat().resolvedOptions().timeZone || 'UTC');
}

export function deviceRegion(): string | null {
  try {
    const region = typeof navigator === 'undefined' ? undefined : new Intl.Locale(navigator.language).maximize().region;
    return region !== undefined && /^[A-Z]{2}$/.test(region) ? region : null;
  } catch {
    return null;
  }
}

