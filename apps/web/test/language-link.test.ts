// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { expect, it } from 'vitest';
import { askingFor, languageAsked } from '../src/preferences.ts';

const asked = (path: string) => languageAsked(new URL(path, 'https://app.example.com'));

it('takes the language of a sign-up or sign-in link, and only one the app has', () => {
  expect(['de', 'pt-BR', 'uk_UA', 'AR'].map((lang) => asked(`/sign-up?plan=free&lang=${lang}`))).toEqual(['de', 'pt', 'uk', 'ar']);
  expect(asked('/sign-in?lang=fr')).toBe('fr');
  expect(['xx', '', 'constructor', '<b>'].map((lang) => asked(`/sign-up?lang=${encodeURIComponent(lang)}`))).toEqual([null, null, null, null]);
  expect(asked('/sign-up')).toBeNull();
  expect(asked('/s/acme/home?lang=de')).toBeNull();
});

it('hands the language on to the new account, and leaves English and other pages alone', () => {
  expect(askingFor('https://nord.example/sign-in?handover=a&next=%2Fagency', 'de')).toBe('https://nord.example/sign-in?handover=a&next=%2Fagency&lang=de');
  expect(askingFor('https://nord.example/sign-in?handover=a', 'en')).toBe('https://nord.example/sign-in?handover=a');
  expect(askingFor('https://nord.example/agency', 'de')).toBe('https://nord.example/agency');
});
