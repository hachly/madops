// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { afterAll, describe, expect, it } from 'vitest';
import { folderProblems, formProblems, missingFrom, textProblem } from '../languages/check.ts';

const EN = { 'a.hello': 'Hello {name}', 'a.days': '{count} days', 'a.days.one': '1 day', 'a.months': '{count} months' };
const RU = { 'a.days': '{count} дня', 'a.days.one': '{count} день', 'a.days.few': '{count} дня', 'a.days.many': '{count} дней' };

describe('translations against the English', () => {
  it('takes the plural endings a language needs and refuses other keys English lacks', () => {
    for (const [key, said] of Object.entries(RU)) expect(textProblem(EN, 'ru', key, said), key).toBeNull();
    expect(textProblem(EN, 'ru', 'a.months.few', '{count} месяца')).toBeNull();
    expect(textProblem(EN, 'ru', 'a.hello.few', 'Привет, {name}')).toBe('a.hello.few is not in English');
    expect(textProblem(EN, 'de', 'a.gone', 'Weg')).toBe('a.gone is not in English');
  });

  it('refuses placeholders that differ, and lets a singular leave the count out where English does or where it only means 1', () => {
    expect(textProblem(EN, 'de', 'a.hello', 'Hallo {nome}')).toContain('must have the placeholders {name}, and has {nome}');
    expect(textProblem(EN, 'de', 'a.days.one', '1 Tag')).toBeNull();
    expect(textProblem(EN, 'fr', 'a.days.one', 'Un jour')).toBeNull();
    expect(textProblem(EN, 'fr', 'a.days.one', '{count} jour')).toBeNull();
    expect(textProblem(EN, 'fr', 'a.months.one', 'Un mois')).toContain('must have the placeholders {count}');
    expect(textProblem(EN, 'ru', 'a.days.few', 'дня')).toContain('must have the placeholders {count}');
    expect(textProblem(EN, 'de', 'a.days.few', '{count} Tage')).toBe('a.days.few is not in English');
    expect(textProblem(EN, 'ar', 'a.days.two', 'يومان')).toBeNull();
    expect(textProblem(EN, 'ar', 'a.months.one', 'شهر')).toBeNull();
  });

  it('refuses HTML and links the English does not have', () => {
    for (const said of ['Hallo <b>{name}</b>', 'Hallo {name}, https://example.com', 'Hallo {name}, www.example.com']) expect(textProblem(EN, 'de', 'a.hello', said)).toContain('adds HTML or a link');
    expect(textProblem({ 'a.b': 'See <b>this</b>' }, 'de', 'a.b', 'Siehe <b>das</b>')).toBeNull();
  });

  it('refuses a plural that lacks a form, and leaves an untranslated or single-form text alone', () => {
    const short = Object.fromEntries(Object.entries(RU).filter(([key]) => key !== 'a.days.many'));
    expect(formProblems(EN, 'ru', short)[0]?.detail).toContain('a.days.many');
    expect(formProblems(EN, 'ru', RU)).toEqual([]);
    expect(formProblems(EN, 'ru', { 'a.days': '{count} дн.' })).toEqual([]);
  });

  it('lists what is missing with its English', () => {
    expect(missingFrom(EN, 'ru', RU)).toEqual({ 'a.hello': 'Hello {name}', 'a.months': '{count} months' });
  });
});

describe('languages and their folders', () => {
  const root = mkdtempSync(path.join(tmpdir(), 'languages-'));
  afterAll(() => rmSync(root, { recursive: true, force: true }));
  for (const [file, text] of Object.entries({ 'en/core.json': '{}', 'en/crm.json': '{}', 'de/core.json': '{}', 'pl/core.json': '{}' })) {
    mkdirSync(path.join(root, path.dirname(file)), { recursive: true });
    writeFileSync(path.join(root, file), text);
  }

  it('refuses a folder nobody registered, a registered language short of a file, and one the server refuses', () => {
    const found = folderProblems(root, { en: 'English', de: 'Deutsch' }, 'pub const LANGUAGES: [&str; 1] = ["en"];', 'languages!["en"]');
    expect(found).toHaveLength(4);
    expect(found[0]).toMatch(/^pl has a folder/);
    expect(found[1]).toMatch(/^de is in .* lacks crm\.json$/);
    expect(found[2]).toMatch(/^de is not in LANGUAGES/);
    expect(found[3]).toMatch(/^de is not in FILES/);
  });
});
