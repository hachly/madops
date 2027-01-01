// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { useEffect, useMemo, useState } from 'react';
import { useToolQuery } from '../api/api-context.tsx';
import { useApp } from '../app-context.tsx';
import { loadedLocale, loadLanguage } from './load-language.ts';
import { createTranslator, isLocale, type Locale, type Translate } from './translator.ts';

export function useCustomerWords(): Translate {
  const { t } = useApp();
  const setting = useToolQuery('settings.get', { key: 'general.language' }).data;
  const language = setting && setting.source !== 'default' ? String(setting.value).split('-')[0] : null;
  const chosen = isLocale(language) ? language : null;
  const [loaded, setLoaded] = useState<Locale | null>(null);
  useEffect(() => {
    if (chosen) void loadLanguage(chosen).then(() => setLoaded(loadedLocale(chosen)));
  }, [chosen]);
  return useMemo(() => (chosen && loaded === chosen ? createTranslator({ locale: chosen }) : t), [chosen, loaded, t]);
}
