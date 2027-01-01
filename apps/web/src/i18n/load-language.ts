// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { catalogs, SOURCE_LOCALE, type Locale, type Messages } from './translator.ts';

const files = import.meta.glob<Messages>(['../locales/*/*.json', '!../locales/en/*.json', '!../locales/*/server.json'], { import: 'default' });

export async function loadLanguage(locale: Locale): Promise<void> {
  if (catalogs[locale]) return;
  const own = Object.entries(files).filter(([path]) => path.startsWith(`../locales/${locale}/`));
  try {
    const parts = await Promise.all(own.map(([, load]) => load()));
    catalogs[locale] = Object.assign({}, ...parts) as Messages;
  } catch (error) {
    console.warn(`The language ${locale} did not load, so English is shown`, error);
  }
}

export function loadedLocale(locale: Locale): Locale {
  return catalogs[locale] ? locale : SOURCE_LOCALE;
}
