// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { loadLanguage } from './load-language.ts';
import { isLocale, type Locale } from './translator.ts';

let heard: Locale | null = null;
const watching = new Set<() => void>();

export const pageLanguage = {
  now: () => heard,
  watch: (tell: () => void) => {
    watching.add(tell);
    return () => void watching.delete(tell);
  },
};

export async function hearPageLanguage(response: Response): Promise<void> {
  const language = response.headers.get('content-language');
  if (!isLocale(language) || language === heard) return;
  await loadLanguage(language);
  heard = language;
  for (const tell of watching) tell();
}
