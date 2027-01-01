// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { addressLines } from './address.ts';
import { own } from './own.ts';

export interface AddressAnswer {
  lines: string[];
  city: string;
  region: string;
  postalCode: string;
  country: string;
}

const words = (value: unknown): string => (typeof value === 'string' ? value.trim() : '');

export function addressAnswer(value: unknown): AddressAnswer | null {
  if (value === null || typeof value !== 'object' || Array.isArray(value)) return null;
  const given = value as Record<string, unknown>;
  const rawLines = own(given, 'lines');
  const lines = (Array.isArray(rawLines) ? rawLines : [rawLines]).map(words).filter((l) => l !== '');
  const answer = { lines, city: words(own(given, 'city')), region: words(own(given, 'region')), postalCode: words(own(given, 'postalCode')), country: words(own(given, 'country')) };
  return answer.lines.length === 0 && !answer.city && !answer.region && !answer.postalCode && !answer.country ? null : answer;
}

export function addressText(value: unknown): string | null {
  const a = addressAnswer(value);
  if (!a) return null;
  return addressLines({ lines: a.lines, city: a.city, region: a.region, postalCode: a.postalCode, country: countryCode(a.country) ?? a.country }, () => a.country).join(', ');
}

const NAME_LANGUAGES = ['en', 'de', 'fr', 'es', 'it', 'nl', 'pt', 'pl', 'sv', 'da', 'nb', 'fi', 'cs', 'tr'];
const NOT_COUNTRIES = new Set(['EU', 'EZ', 'UN', 'ZZ', 'QO']);

let byName: Map<string, string> | null = null;
const key = (name: string) => name.normalize('NFKD').replace(/\p{M}/gu, '').toLowerCase().replace(/[^\p{L}\p{N}]+/gu, ' ').trim();

const ALIASES: ReadonlyMap<string, string> = new Map([
  ['us', 'US'],
  ['usa', 'US'],
  ['unitedstatesofamerica', 'US'],
  ['america', 'US'],
  ['uk', 'GB'],
  ['greatbritain', 'GB'],
  ['england', 'GB'],
  ['scotland', 'GB'],
  ['wales', 'GB'],
  ['northernireland', 'GB'],
  ['holland', 'NL'],
  ['brd', 'DE'],
]);

function currentCode(code: string): string | null {
  try {
    return new Intl.Locale(`und-${code.toUpperCase()}`).region ?? null;
  } catch {
    return null;
  }
}

function countriesByName(): Map<string, string> {
  if (byName) return byName;
  const found = new Map<string, string>();
  const namers = NAME_LANGUAGES.map((language) => new Intl.DisplayNames([language], { type: 'region', fallback: 'none' }));
  const letters = 'ABCDEFGHIJKLMNOPQRSTUVWXYZ';
  for (const first of letters) {
    for (const second of letters) {
      const code = currentCode(`${first}${second}`);
      if (code === null || NOT_COUNTRIES.has(code)) continue;
      for (const namer of namers) {
        const name = namer.of(code);
        if (name && !found.has(key(name))) found.set(key(name), code);
      }
    }
  }
  byName = found;
  return found;
}

export function countryCode(country: string): string | null {
  const given = country.trim();
  if (given === '') return null;
  const names = countriesByName();
  if (/^[A-Za-z]{2}$/.test(given)) {
    const code = currentCode(given);
    if (code !== null && [...names.values()].includes(code)) return code;
  }
  return names.get(key(given)) ?? ALIASES.get(key(given).replace(/ /g, '')) ?? null;
}
