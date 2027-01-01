// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { describe, expect, it } from 'vitest';
import { createFormatters } from './format.ts';
import { createTranslator, locales, type MessageKey } from './translator.ts';

const KEY = 'x.days' as MessageKey;
const FORMS = ['zero', 'one', 'two', 'few', 'many'];
const say = (locale: string, words: Record<string, string>) => {
  const t = createTranslator({ locale, catalogs: { [locale]: words } });
  const { number } = createFormatters({ locale, dateLocale: 'en-GB', timeZone: 'UTC', hourCycle: 'h23' });
  return (n: number, plain = false) => t(KEY, { count: plain ? n : number(n) });
};

describe('counted text', () => {
  it.each(locales)('%s reads its own formatted numbers: 1000, 21000 and 1.5 take the same form as the plain number', (locale) => {
    const words = { [KEY]: 'other', ...Object.fromEntries(FORMS.map((f) => [`${KEY}.${f}`, `${f} {count}`])) };
    const spoken = say(locale, words);
    for (const n of [0, 1, 2, 5, 21, 1000, 21000, 1.5]) {
      const form = new Intl.PluralRules(locale).select(n);
      expect(spoken(n).split(' ')[0], `${locale} ${n}`).toBe(form);
      expect(spoken(n, true).split(' ')[0], `${locale} ${n} plain`).toBe(form);
    }
  });

  it('keeps a singular without a number for exactly 1', () => {
    const french = say('fr', { [KEY]: '{count} numéros', [`${KEY}.one`]: 'Un numéro' });
    expect([0, 1, 1.5, 2].map((n) => french(n))).toEqual(['0 numéros', 'Un numéro', '1,5 numéros', '2 numéros']);
    const russian = say('ru', { [KEY]: '{count} дня', [`${KEY}.one`]: 'Один день', [`${KEY}.few`]: '{count} дня', [`${KEY}.many`]: '{count} дней' });
    expect([1, 2, 5, 21].map((n) => russian(n))).toEqual(['Один день', '2 дня', '5 дней', '21 дня']);
  });

  it('gives a word shown next to its number the form of that number', () => {
    const word = say('ru', { [KEY]: 'часа', [`${KEY}.one`]: 'час', [`${KEY}.few`]: 'часа', [`${KEY}.many`]: 'часов' });
    expect([1, 3, 11, 21].map((n) => word(n))).toEqual(['час', 'часа', 'часов', 'час']);
  });
});
