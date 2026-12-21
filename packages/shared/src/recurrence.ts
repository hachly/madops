// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { addDays as addLocalDays, instantAt, isLocalDate, weekdayOf, type LocalDate } from './local-time.ts';

export const RECURRENCE_LIMIT = 200;
export const RECURRENCE_YEARS = 100;
export const MAX_INTERVAL = 999;

export type Frequency = 'DAILY' | 'WEEKLY' | 'MONTHLY' | 'YEARLY';
export type RuleDay = 'MO' | 'TU' | 'WE' | 'TH' | 'FR' | 'SA' | 'SU';

export interface RecurrenceRule {
  freq: Frequency;
  interval: number;
  count: number | null;
  until: string | null;
  byDay: RuleDay[];
  byMonthDay: number[];
  byMonth: number[];
}

export interface RecurrenceProblem {
  part: string;
  message: string;
}

export interface RecurrenceStart {
  date: string;
  time: string;
  timeZone: string;
}

export interface Occurrence {
  date: string;
  at: number;
}

const PARTS = new Set(['FREQ', 'INTERVAL', 'COUNT', 'UNTIL', 'BYDAY', 'BYMONTHDAY', 'BYMONTH']);
const MONTHS = ['January', 'February', 'March', 'April', 'May', 'June', 'July', 'August', 'September', 'October', 'November', 'December'] as const;
const MONTH_DAYS = [31, 29, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31] as const;
const DAYS: readonly RuleDay[] = ['MO', 'TU', 'WE', 'TH', 'FR', 'SA', 'SU'];

const problem = (part: string, message: string) => ({ ok: false as const, problem: { part, message } });

export function parseRecurrence(text: string, beside: { count?: number | undefined; until?: string | undefined } = {}): { ok: true; rule: RecurrenceRule } | { ok: false; problem: RecurrenceProblem } {
  const parts = new Map<string, string>();
  for (const part of text.split(';')) {
    const [key = '', value, ...rest] = part.split('=');
    if (value === undefined || value === '' || rest.length > 0) return problem(key || 'rule', `"${part}" is not a rule part such as INTERVAL=2.`);
    if (!PARTS.has(key)) return problem(key, `${key} is not supported: use FREQ, INTERVAL, COUNT, UNTIL, BYDAY (weekly), BYMONTHDAY (monthly or yearly) or BYMONTH (yearly).`);
    if (parts.has(key)) return problem(key, `${key} is given twice.`);
    parts.set(key, value);
  }
  const freq = parts.get('FREQ');
  if (freq !== 'DAILY' && freq !== 'WEEKLY' && freq !== 'MONTHLY' && freq !== 'YEARLY') return problem('FREQ', 'FREQ must be DAILY, WEEKLY, MONTHLY or YEARLY.');
  const interval = wholeNumber(parts.get('INTERVAL') ?? '1');
  if (interval === null || interval < 1 || interval > MAX_INTERVAL) return problem('INTERVAL', `INTERVAL must be a whole number from 1 to ${MAX_INTERVAL}.`);

  const countText = parts.get('COUNT');
  const ruleCount = countText === undefined ? null : wholeNumber(countText);
  if (countText !== undefined && (ruleCount === null || ruleCount < 1)) return problem('COUNT', 'COUNT must be a whole number from 1.');
  if (beside.count !== undefined && (!Number.isInteger(beside.count) || beside.count < 1)) return problem('COUNT', 'The count must be a whole number from 1.');
  if (ruleCount !== null && beside.count !== undefined && ruleCount !== beside.count) return problem('COUNT', `COUNT=${ruleCount} and the count ${beside.count} disagree: give one.`);
  const count = beside.count ?? ruleCount;

  const untilText = parts.get('UNTIL');
  let ruleUntil: string | null = null;
  if (untilText !== undefined) {
    const match = /^(\d{4})(\d{2})(\d{2})(?:T\d{6}Z?)?$/.exec(untilText);
    ruleUntil = match ? `${match[1]}-${match[2]}-${match[3]}` : null;
    if (ruleUntil === null || !isDate(ruleUntil)) return problem('UNTIL', 'UNTIL must be a date such as 20271231.');
  }
  if (beside.until !== undefined && !isDate(beside.until)) return problem('UNTIL', 'The end date must be a date such as 2027-12-31.');
  if (ruleUntil !== null && beside.until !== undefined && ruleUntil !== beside.until) return problem('UNTIL', 'UNTIL and the end date disagree: give one.');
  const until = beside.until ?? ruleUntil;
  if (count !== null && until !== null) return problem('COUNT', 'Give COUNT or an end date, not both.');

  const byDay: RuleDay[] = [];
  for (const d of (parts.get('BYDAY') ?? '').split(',').filter(Boolean)) {
    if (!(DAYS as readonly string[]).includes(d)) return problem('BYDAY', `${d} is not a day: use MO, TU, WE, TH, FR, SA or SU.`);
    if (!byDay.includes(d as RuleDay)) byDay.push(d as RuleDay);
  }
  if (byDay.length > 0 && freq !== 'WEEKLY') return problem('BYDAY', 'BYDAY is taken only by a weekly rule.');
  const byMonthDay: number[] = [];
  for (const d of (parts.get('BYMONTHDAY') ?? '').split(',').filter(Boolean)) {
    const day = wholeNumber(d);
    if (day === null || day < 1 || day > 31) return problem('BYMONTHDAY', `${d} is not a day of the month from 1 to 31.`);
    if (!byMonthDay.includes(day)) byMonthDay.push(day);
  }
  if (byMonthDay.length > 0 && freq !== 'MONTHLY' && freq !== 'YEARLY') return problem('BYMONTHDAY', 'BYMONTHDAY is taken only by a monthly or yearly rule.');
  byMonthDay.sort((a, b) => a - b);
  const byMonth: number[] = [];
  for (const m of (parts.get('BYMONTH') ?? '').split(',').filter(Boolean)) {
    const month = wholeNumber(m);
    if (month === null || month < 1 || month > 12) return problem('BYMONTH', `${m} is not a month from 1 to 12.`);
    if (!byMonth.includes(month)) byMonth.push(month);
  }
  if (byMonth.length > 0 && freq !== 'YEARLY') return problem('BYMONTH', 'BYMONTH is taken only by a yearly rule.');
  byMonth.sort((a, b) => a - b);
  if (byMonth.length > 0 && byMonthDay.length > 0 && byMonth.every((month) => byMonthDay.every((day) => day > (MONTH_DAYS[month - 1] ?? 31)))) {
    const dates = byMonth.flatMap((month) => byMonthDay.map((day) => `${day} ${MONTHS[month - 1] ?? month}`));
    return problem('BYMONTHDAY', `${dates.join(', ')} never happens, so this rule never repeats: pick a day the month has.`);
  }
  return { ok: true, rule: { freq, interval, count, until, byDay, byMonthDay, byMonth } };
}

export function expandRecurrence(rule: RecurrenceRule, start: RecurrenceStart, limit = RECURRENCE_LIMIT): { ok: true; occurrences: Occurrence[] } | { ok: false; problem: RecurrenceProblem } {
  const expanded = recurrenceDates(rule, start.date, limit);
  if (!expanded.ok) return expanded;
  return { ok: true, occurrences: expanded.dates.map(date => ({ date, at: recurrenceInstant(date, start.time, start.timeZone) })) };
}

export function recurrenceDates(rule: RecurrenceRule, first: string, limit = RECURRENCE_LIMIT): { ok: true; dates: string[] } | { ok: false; problem: RecurrenceProblem } {
  const out: string[] = [];
  const ends = rule.count !== null || rule.until !== null;
  for (const date of ruleDates(rule, first)) {
    if (date === null) {
      if (ends || out.length < limit) return problem(ends ? 'UNTIL' : 'FREQ', `A series runs at most ${RECURRENCE_YEARS} years from its start; end it sooner or repeat it more often.`);
      break;
    }
    if (out.length === limit) {
      if (ends) return problem(rule.count !== null ? 'COUNT' : 'UNTIL', `A series has at most ${limit} occurrences; this rule gives more. End it sooner.`);
      break;
    }
    out.push(date);
  }
  if (out.length === 0) return problem('FREQ', 'The rule gives no dates from its start.');
  return { ok: true, dates: out };
}

export function nextRecurrence(rule: RecurrenceRule, start: RecurrenceStart, from: number): Occurrence | null {
  for (const date of ruleDates(rule, start.date)) {
    if (date === null) return null;
    const at = recurrenceInstant(date, start.time, start.timeZone);
    if (at >= from) return { date, at };
  }
  return null;
}

function* ruleDates(rule: RecurrenceRule, first: string): Generator<string | null> {
  const horizon = addYears(first, RECURRENCE_YEARS);
  let made = 0;
  for (const date of candidates(rule, first)) {
    if (date < first) continue;
    if (rule.until !== null && date > rule.until) return;
    if (rule.count !== null && made >= rule.count) return;
    if (date > horizon) {
      yield null;
      return;
    }
    made++;
    yield date;
  }
}

function* candidates(rule: RecurrenceRule, first: string): Generator<string> {
  const [y = 0, m = 1, d = 1] = first.split('-').map(Number);
  if (rule.freq === 'DAILY') {
    for (let i = 0; ; i++) yield addDays(first, i * rule.interval);
  }
  if (rule.freq === 'WEEKLY') {
    const start = (weekday(first) + 6) % 7;
    const days = rule.byDay.length === 0 ? [start] : DAYS.flatMap((day, i) => rule.byDay.includes(day) ? [i] : []);
    for (let i = 0; ; i++) {
      for (const day of days) yield addDays(first, i * 7 * rule.interval + day - start);
    }
  }
  for (let i = 0; ; i++) {
    const months = (rule.freq === 'YEARLY' ? 12 : 1) * i * rule.interval;
    const year = y + Math.floor((m - 1 + months) / 12);
    const inYear = rule.freq === 'YEARLY' && rule.byMonth.length ? rule.byMonth : [((m - 1 + months) % 12) + 1];
    for (const month of inYear) {
      const length = new Date(Date.UTC(year, month, 0)).getUTCDate();
      const days = rule.byMonthDay.length ? rule.byMonthDay : [d];
      const inMonth = days.filter((day) => day <= length);
      if (inMonth.length === 0 && iso(year, month, 1) > addYears(first, RECURRENCE_YEARS)) yield iso(year, month, 1);
      for (const day of inMonth) yield iso(year, month, day);
    }
  }
}

function wholeNumber(text: string): number | null {
  return /^\d{1,6}$/.test(text) ? Number(text) : null;
}

function iso(year: number, month: number, day: number): string {
  return `${String(year).padStart(4, '0')}-${String(month).padStart(2, '0')}-${String(day).padStart(2, '0')}`;
}

function isDate(date: string): boolean {
  return isLocalDate(date);
}

function addDays(date: string, days: number): string {
  return addLocalDays(date as LocalDate, days);
}

function addYears(date: string, years: number): string {
  return `${String(Number(date.slice(0, 4)) + years).padStart(4, '0')}${date.slice(4)}`;
}

function weekday(date: string): number {
  return weekdayOf(date as LocalDate);
}

const instants = new Map<string, number>();

export function recurrenceInstant(date: string, time: string, timeZone: string): number {
  const key = `${date}T${time} ${timeZone}`;
  const found = instants.get(key);
  if (found !== undefined) return found;
  const at = instantAt(date as LocalDate, time, timeZone);
  if (instants.size >= 8192) instants.clear();
  instants.set(key, at);
  return at;
}
