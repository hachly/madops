// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { MICROS, decimalsOf } from './money.ts';

export interface NumberFormat {
  decimal: '.' | ',';
  group: string;
}

export const DEFAULT_NUMBER_FORMAT: NumberFormat = { decimal: '.', group: ',' };

export function decimalMarkOf(digits: string, currency?: string): '.' | ',' | null {
  const body = digits.replace(/[\s'’]/g, '');
  const at = Math.max(body.lastIndexOf('.'), body.lastIndexOf(','));
  if (at < 0) return null;
  const decimal = body.length - at - 1 !== 3 || (currency !== undefined && decimalsOf(currency) === 3) || /^[-−]?0*$/.test(body.slice(0, at));
  return decimal ? (body.charAt(at) as '.' | ',') : null;
}

export class MoneyTextError extends Error {
  readonly reason: 'empty' | 'malformed' | 'currency' | 'decimals' | 'range';
  constructor(reason: MoneyTextError['reason'], message: string) {
    super(message);
    this.name = 'MoneyTextError';
    this.reason = reason;
  }
}

const symbols = new Map<string, Set<string>>();

function namesOf(currency: string): Set<string> {
  const known = symbols.get(currency);
  if (known) return known;
  const names = new Set([currency]);
  for (const [locale, currencyDisplay] of [['en', 'narrowSymbol'], ['en', 'symbol'], ['en-001', 'symbol']] as const) {
    try {
      const symbol = new Intl.NumberFormat(locale, { style: 'currency', currency, currencyDisplay }).formatToParts(0).find((p) => p.type === 'currency')?.value;
      if (symbol) names.add(symbol.toUpperCase());
    } catch {
    }
  }
  symbols.set(currency, names);
  return names;
}

function looksLikeCurrency(marker: string): boolean {
  return /\p{Sc}/u.test(marker) || /^[A-Za-z]{3}$/.test(marker);
}

const SPACES = /[\s\u00a0\u2007\u202f\u2009]/g;

function grouped(whole: string, separators: readonly string[]): string | null {
  if (/^\d+$/.test(whole)) return whole;
  for (const g of separators) {
    if (!whole.includes(g)) continue;
    const groups = whole.split(g);
    const [first = '', ...rest] = groups;
    const last = rest.at(-1) ?? '';
    const middle = rest.slice(0, -1);
    const western = /^\d{1,3}$/.test(first) && rest.every((x) => /^\d{3}$/.test(x));
    const indian = /^\d{1,2}$/.test(first) && /^\d{3}$/.test(last) && middle.every((x) => /^\d{2}$/.test(x));
    return western || indian ? groups.join('') : null;
  }
  return null;
}

export function microsOfText(text: string, options: { currency: string; format?: NumberFormat }): number {
  const format = options.format ?? DEFAULT_NUMBER_FORMAT;
  const raw = text.trim();
  const said = JSON.stringify(raw);
  if (raw === '') throw new MoneyTextError('empty', 'There is no amount.');
  const example = format.decimal === '.' ? '1,234.56' : `1${format.group === ',' ? '.' : format.group}234,56`;
  const malformed = () => new MoneyTextError('malformed', `${said} is not an amount of money as this Sub-account writes them, such as ${example}.`);
  let body = raw.normalize('NFKC').replace(SPACES, ' ').trim();
  let negative = false;
  const sign = () => {
    const m = /^[-−]\s*/.exec(body);
    if (!m) return;
    if (negative) throw malformed();
    negative = true;
    body = body.slice(m[0].length);
  };
  const bracketed = /^\((.*)\)$/.exec(body);
  if (bracketed) {
    negative = true;
    body = (bracketed[1] ?? '').trim();
  }
  sign();
  const markers: string[] = [];
  const lead = /^([^\d\s.,'’()\-−+]+)\s*/u.exec(body);
  if (lead) {
    markers.push(lead[1] ?? '');
    body = body.slice(lead[0].length);
  }
  sign();
  const trail = /\s*([^\d\s.,'’()\-−+]+)$/u.exec(body);
  if (trail) {
    markers.push(trail[1] ?? '');
    body = body.slice(0, body.length - trail[0].length);
  }
  const names = namesOf(options.currency);
  for (const marker of markers) {
    if (names.has(marker.toUpperCase())) continue;
    if (!looksLikeCurrency(marker)) throw malformed();
    throw new MoneyTextError('currency', `${said} is in another currency (${marker}); values here are in ${options.currency}.`);
  }
  if (!/^[\d.,'’ ]+$/.test(body) || !/\d$/.test(body)) throw malformed();

  const mark = decimalMarkOf(body, options.currency);
  const read = (): { whole: string; fraction: string } | null => {
    const parts = mark === null ? [body] : body.split(mark);
    if (parts.length > 2) return null;
    const [before = '', fraction = ''] = parts;
    if (parts.length === 2 && !/^\d+$/.test(fraction)) return null;
    const whole = grouped(before === '' && parts.length === 2 ? '0' : before, [...(mark === ',' ? [] : [',']), ...(mark === '.' ? [] : ['.']), ' ', "'", '’']);
    return whole === null ? null : { whole, fraction };
  };
  const plain = (): { whole: string; fraction: string } | null => {
    const m = /^(\d+)(?:\.(\d+))?$/.exec(body);
    return m ? { whole: m[1] ?? '0', fraction: m[2] ?? '' } : null;
  };
  const found = read() ?? plain();
  if (found === null) throw malformed();
  const fraction = found.fraction.replace(/0+$/, '');
  if (fraction.length > 6) throw new MoneyTextError('decimals', `${said} has more than 6 decimal places, the most an amount keeps.`);
  const micros = BigInt(found.whole) * BigInt(MICROS) + BigInt(fraction.padEnd(6, '0') || '0');
  if (micros > BigInt(Number.MAX_SAFE_INTEGER)) {
    throw new MoneyTextError('range', `${said} is more than the largest amount that can be kept, 9,007,199,254.740991.`);
  }
  const amount = Number(micros);
  return negative && amount !== 0 ? -amount : amount;
}
