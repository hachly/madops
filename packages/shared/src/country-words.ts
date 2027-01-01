// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import list from './country-words.json' with { type: 'json' };

const OF_COUNTRY = new Map(Object.entries(list).map(([country, pairs]) => [country, { words: new Map(pairs.map(([from = '', to = '']) => [from, to])), pattern: new RegExp(`\\b(${pairs.map(([from]) => from).join('|')})(s?)\\b`, 'gi') }]));

export function countryWords(text: string, country: string | null | undefined): string {
  const own = OF_COUNTRY.get(country ?? '');
  if (!own) return text;
  return text.replace(own.pattern, (whole, found: string, plural: string) => {
    const word = own.words.get(found.toLowerCase());
    if (word === undefined) return whole;
    return (/^\p{Lu}/u.test(found) ? word.charAt(0).toUpperCase() + word.slice(1) : word) + plural;
  });
}
