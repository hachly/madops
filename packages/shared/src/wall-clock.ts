// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

declare const LOCAL_DATE: unique symbol;

export type LocalDate = string & { readonly [LOCAL_DATE]: true };

export type LocalTime = string;

const DATE = /^(\d{4})-(\d{2})-(\d{2})$/;
const TIME = /^([01]\d|2[0-3]):([0-5]\d)(?::([0-5]\d))?$/;
const DAY_MS = 86_400_000;

export function isLocalDate(text: string): text is LocalDate {
  const m = DATE.exec(text);
  if (!m) return false;
  const [y, mo, d] = [Number(m[1]), Number(m[2]), Number(m[3])];
  const at = new Date(Date.UTC(y, mo - 1, d));
  return at.getUTCFullYear() === y && at.getUTCMonth() === mo - 1 && at.getUTCDate() === d;
}

export function isLocalTime(text: string): boolean {
  return TIME.test(text);
}

export function localDate(text: string): LocalDate {
  if (!isLocalDate(text)) throw new RangeError(`"${text}" is not a date written YYYY-MM-DD.`);
  return text;
}

const checkedZones = new Set<string>();

export function isTimeZone(zone: string): boolean {
  if (checkedZones.has(zone)) return true;
  try {
    new Intl.DateTimeFormat('en-US', { timeZone: zone });
    if (checkedZones.size >= 1024) checkedZones.clear();
    checkedZones.add(zone);
    return true;
  } catch {
    return false;
  }
}

const ZONE_NAME = /^[A-Za-z_]+(\/[A-Za-z0-9_+-]+)*$/;

export function isNamedTimeZone(zone: string): boolean {
  return ZONE_NAME.test(zone) && isTimeZone(zone);
}

const CURRENT_ZONE_NAMES: Readonly<Record<string, string>> = {
  'Africa/Asmera': 'Africa/Asmara',
  'America/Buenos_Aires': 'America/Argentina/Buenos_Aires',
  'America/Catamarca': 'America/Argentina/Catamarca',
  'America/Coral_Harbour': 'America/Atikokan',
  'America/Cordoba': 'America/Argentina/Cordoba',
  'America/Godthab': 'America/Nuuk',
  'America/Indianapolis': 'America/Indiana/Indianapolis',
  'America/Jujuy': 'America/Argentina/Jujuy',
  'America/Louisville': 'America/Kentucky/Louisville',
  'America/Mendoza': 'America/Argentina/Mendoza',
  'Asia/Calcutta': 'Asia/Kolkata',
  'Asia/Katmandu': 'Asia/Kathmandu',
  'Asia/Rangoon': 'Asia/Yangon',
  'Asia/Saigon': 'Asia/Ho_Chi_Minh',
  'Atlantic/Faeroe': 'Atlantic/Faroe',
  'Europe/Kiev': 'Europe/Kyiv',
  'Pacific/Enderbury': 'Pacific/Kanton',
  'Pacific/Ponape': 'Pacific/Pohnpei',
  'Pacific/Truk': 'Pacific/Chuuk',
};

let zoneNames: string[] | undefined;

function supportedZones(): string[] {
  const names = new Set<string>();
  for (const zone of Intl.supportedValuesOf('timeZone')) {
    const today = Object.hasOwn(CURRENT_ZONE_NAMES, zone) ? CURRENT_ZONE_NAMES[zone] : undefined;
    names.add(today !== undefined && isTimeZone(today) ? today : zone);
  }
  return [...names].sort();
}

export function timeZoneNames(current?: string | null): string[] {
  zoneNames ??= supportedZones();
  return current && !zoneNames.includes(current) ? [current, ...zoneNames] : [...zoneNames];
}

const formats = new Map<string, Intl.DateTimeFormat>();

function formatOf(zone: string): Intl.DateTimeFormat {
  let format = formats.get(zone);
  if (!format) {
    format = new Intl.DateTimeFormat('en-US', { timeZone: zone, hourCycle: 'h23', year: 'numeric', month: '2-digit', day: '2-digit', hour: '2-digit', minute: '2-digit', second: '2-digit' });
    formats.set(zone, format);
  }
  return format;
}

function wallAt(at: number, zone: string): number {
  const second = Math.floor(at / 1000) * 1000;
  const parts: Record<string, number> = {};
  for (const part of formatOf(zone).formatToParts(new Date(second))) if (part.type !== 'literal') parts[part.type] = Number(part.value);
  const wall = Date.UTC(parts['year'] ?? 1970, (parts['month'] ?? 1) - 1, parts['day'] ?? 1, parts['hour'] ?? 0, parts['minute'] ?? 0, parts['second'] ?? 0);
  return wall + (at - second);
}

const offsets = new Map<string, Intl.DateTimeFormat>();
const EARLIEST_OFFSET = Date.UTC(101, 0, 1);
const LATEST_OFFSET = Date.UTC(9999, 11, 31);

export function offsetAt(at: number, zone: string): number {
  if (Number.isInteger(at) && at >= EARLIEST_OFFSET && at <= LATEST_OFFSET) {
    if (zone === 'UTC') return 0;
    let format = offsets.get(zone);
    if (!format) {
      format = new Intl.DateTimeFormat('en-US', { timeZone: zone, year: 'numeric', timeZoneName: 'longOffset' });
      offsets.set(zone, format);
    }
    const match = /GMT([+-])(\d{2}):(\d{2})(?::(\d{2}))?$/.exec(format.format(Math.floor(at / 1000) * 1000));
    if (match) {
      const seconds = Number(match[2]) * 3600 + Number(match[3]) * 60 + Number(match[4] ?? 0);
      return seconds === 0 ? 0 : (match[1] === '-' ? -1000 : 1000) * seconds;
    }
  }
  return wallAt(at, zone) - at;
}

export function dateOf(at: number, zone: string): LocalDate {
  return new Date(wallAt(at, zone)).toISOString().slice(0, 10) as LocalDate;
}

function utcMidnight(date: LocalDate): number {
  return Date.parse(`${date}T00:00:00Z`);
}

export function addDays(date: LocalDate, days: number): LocalDate {
  return new Date(utcMidnight(date) + days * DAY_MS).toISOString().slice(0, 10) as LocalDate;
}

export function addMonths(date: LocalDate, months: number): LocalDate {
  const d = new Date(utcMidnight(date));
  const first = new Date(Date.UTC(d.getUTCFullYear(), d.getUTCMonth() + months, 1));
  const last = new Date(Date.UTC(first.getUTCFullYear(), first.getUTCMonth() + 1, 0)).getUTCDate();
  return new Date(Date.UTC(first.getUTCFullYear(), first.getUTCMonth(), Math.min(d.getUTCDate(), last))).toISOString().slice(0, 10) as LocalDate;
}

export function monthsAfter(anchor: number, months: number): number {
  const date = dateOf(anchor, 'UTC');
  return utcMidnight(addMonths(date, months)) + (anchor - utcMidnight(date));
}

export function weekdayOf(date: LocalDate): number {
  return new Date(utcMidnight(date)).getUTCDay();
}

export type LocalUnit = 'day' | 'week' | 'month';

export function firstDateOf(date: LocalDate, unit: LocalUnit, weekStartsOn = 1): LocalDate {
  if (unit === 'day') return date;
  if (unit === 'week') return addDays(date, -((weekdayOf(date) - weekStartsOn + 7) % 7));
  return `${date.slice(0, 7)}-01` as LocalDate;
}

export function nextFirstDate(date: LocalDate, unit: LocalUnit, weekStartsOn = 1): LocalDate {
  const first = firstDateOf(date, unit, weekStartsOn);
  if (unit === 'day') return addDays(first, 1);
  if (unit === 'week') return addDays(first, 7);
  return addMonths(first, 1);
}

function candidates(wall: number, zone: string, before: number, after: number): number[] {
  return [...new Set([wall - before, wall - after])].filter((t) => wallAt(t, zone) === wall).sort((a, b) => a - b);
}

function wallOf(date: LocalDate, time: LocalTime): number {
  const m = TIME.exec(time);
  if (!m) throw new RangeError(`"${time}" is not a time written HH:MM or HH:MM:SS.`);
  return utcMidnight(date) + (Number(m[1]) * 3600 + Number(m[2]) * 60 + Number(m[3] ?? 0)) * 1000;
}

export function instantAt(date: LocalDate, time: LocalTime, zone: string): number {
  const wall = wallOf(date, time);
  const before = offsetAt(wall - DAY_MS, zone);
  const after = offsetAt(wall + DAY_MS, zone);
  if (before === after) return wall - before;
  return candidates(wall, zone, before, after)[0] ?? wall - before;
}

export function startOfDay(date: LocalDate, zone: string): number {
  const wall = utcMidnight(date);
  const before = offsetAt(wall - DAY_MS, zone);
  const after = offsetAt(wall + DAY_MS, zone);
  const first = candidates(wall, zone, before, after)[0];
  if (first !== undefined) return first;
  let lo = Math.floor((wall - after) / 1000);
  let hi = Math.ceil((wall - before) / 1000);
  while (hi - lo > 1) {
    const mid = Math.floor((lo + hi) / 2);
    if (wallAt(mid * 1000, zone) >= wall) hi = mid;
    else lo = mid;
  }
  return hi * 1000;
}

export function periodOf(date: LocalDate, unit: LocalUnit, zone: string, weekStartsOn = 1): { from: number; to: number } {
  return { from: startOfDay(firstDateOf(date, unit, weekStartsOn), zone), to: startOfDay(nextFirstDate(date, unit, weekStartsOn), zone) };
}

export function datesWithin(from: number, to: number, zone: string): { first: LocalDate; afterLast: LocalDate } {
  const firstOnOrAfter = (at: number): LocalDate => {
    const date = dateOf(at, zone);
    return startOfDay(date, zone) < at ? addDays(date, 1) : date;
  };
  return { first: firstOnOrAfter(from), afterLast: firstOnOrAfter(to) };
}

export const DEFAULT_SEND_HOURS: { readonly opens: LocalTime; readonly closes: LocalTime } = { opens: '09:00', closes: '20:00' };

export function shutUntil(window: { opens: LocalTime; closes: LocalTime } | null, quiet: ReadonlySet<string>, zone: string, now: number, days?: ReadonlySet<number>): number | null {
  const closed = (date: LocalDate) => quiet.has(date) || (days !== undefined && days.size > 0 && !days.has(weekdayOf(date)));
  const today = dateOf(now, zone);
  if (!closed(today)) {
    if (window === null) return null;
    const opens = instantAt(today, window.opens, zone);
    if (now < opens) return opens;
    if (now < instantAt(today, window.closes, zone)) return null;
  }
  let day = addDays(today, 1);
  for (let i = 0; i < 366 && closed(day); i++) day = addDays(day, 1);
  return instantAt(day, (window ?? DEFAULT_SEND_HOURS).opens, zone);
}

export function daysThenHours(start: number, end: number, zone: string, byDay: boolean): { days: number; hours: number } {
  let days = 0;
  let from = start;
  if (byDay) {
    const date = dateOf(start, zone);
    const time = new Date(wallAt(start, zone)).toISOString().slice(11, 16);
    const dayAt = (n: number) => instantAt(addDays(date, n), time, zone);
    days = Math.max(0, Math.floor((end - start) / DAY_MS) - 1);
    while (dayAt(days + 1) <= end) days += 1;
    from = days === 0 ? start : dayAt(days);
  }
  return { days, hours: Math.max(0, Math.ceil((end - from) / 3_600_000)) };
}

export type Clock = '12h' | '24h';

function localeOfCountry(country: string | null | undefined): string | null {
  if (!country || !/^[A-Z]{2}$/.test(country)) return null;
  try {
    return `${new Intl.Locale('und', { region: country }).maximize().language}-${country}`;
  } catch {
    return null;
  }
}

export function clockOf(country: string | null | undefined): Clock | null {
  const locale = localeOfCountry(country);
  if (locale === null) return null;
  try {
    const cycle = new Intl.DateTimeFormat(locale, { hour: 'numeric' }).resolvedOptions().hourCycle;
    return cycle === undefined ? null : cycle === 'h11' || cycle === 'h12' ? '12h' : '24h';
  } catch {
    return null;
  }
}

function firstDayOf(locale: string): number | null {
  try {
    const info = new Intl.Locale(locale) as Intl.Locale & { getWeekInfo?: () => { firstDay: number }; weekInfo?: { firstDay: number } };
    const firstDay = info.getWeekInfo?.().firstDay ?? info.weekInfo?.firstDay;
    return firstDay === undefined ? null : firstDay % 7;
  } catch {
    return null;
  }
}

export function weekStartOf(country: string | null | undefined): number | null {
  const locale = localeOfCountry(country);
  return locale === null ? null : firstDayOf(locale);
}

export function personWeekStart(locale: string | null | undefined, country: string | null | undefined): number {
  let region: string | undefined;
  try {
    region = locale ? new Intl.Locale(locale).region : undefined;
  } catch {
    region = undefined;
  }
  return (region && locale ? firstDayOf(locale) : null) ?? weekStartOf(country) ?? 1;
}

export function businessLocale(language: string | null | undefined, country: string | null | undefined): string | null {
  if (!country || !/^[A-Z]{2}$/.test(country)) return null;
  const base = (language ?? '').trim().toLowerCase().split('-')[0] ?? '';
  try {
    return Intl.getCanonicalLocales(`${/^[a-z]{2,3}$/.test(base) ? base : 'en'}-${country}`)[0] ?? `en-${country}`;
  } catch {
    return `en-${country}`;
  }
}

export type DateOrder = 'dmy' | 'mdy' | 'ymd';

export function dateOrderOf(country: string | null | undefined): DateOrder | null {
  const locale = localeOfCountry(country);
  if (locale === null) return null;
  try {
    const parts = new Intl.DateTimeFormat(locale, { calendar: 'gregory', numberingSystem: 'latn', day: 'numeric', month: 'numeric', year: 'numeric' }).formatToParts(Date.UTC(2001, 1, 3));
    const order = parts.flatMap((p) => (p.type === 'day' ? 'd' : p.type === 'month' ? 'm' : p.type === 'year' ? 'y' : [])).join('');
    return order === 'dmy' || order === 'mdy' || order === 'ymd' ? order : null;
  } catch {
    return null;
  }
}

export function writtenDate(text: string, order: DateOrder | null): LocalDate | 'ambiguous' | null {
  const value = text.trim();
  const iso = (y: string, m: string, d: string): LocalDate | null => {
    const date = `${y}-${m.padStart(2, '0')}-${d.padStart(2, '0')}`;
    return isLocalDate(date) ? date : null;
  };
  const yearFirst = /^(\d{4})([-/.])(\d{1,2})\2(\d{1,2})$/.exec(value);
  if (yearFirst) return iso(yearFirst[1] ?? '', yearFirst[3] ?? '', yearFirst[4] ?? '');
  const yearLast = /^(\d{1,2})([-/.])(\d{1,2})\2(\d{4})$/.exec(value);
  if (!yearLast) return null;
  const [first = '', second = '', year = ''] = [yearLast[1], yearLast[3], yearLast[4]];
  const dayFirst = iso(year, second, first);
  const monthFirst = iso(year, first, second);
  if (order === 'dmy') return dayFirst;
  if (order === 'mdy') return monthFirst;
  if (dayFirst !== null && monthFirst !== null && dayFirst !== monthFirst) return 'ambiguous';
  return dayFirst ?? monthFirst;
}
