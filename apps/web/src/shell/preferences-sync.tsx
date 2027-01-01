// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { useEffect, useRef } from 'react';
import { useApi, useSession, useToolQuery } from '../api/api-context.tsx';
import { useBoot, useBootSession } from '../api/boot.ts';
import { useApp, useBusinessWords } from '../app-context.tsx';
import { errorOf } from '../account/parts.tsx';
import { isTimeZone } from '@mados/shared/local-time';
import { initialClock } from '../i18n/device-clock.ts';
import { isLocale, SOURCE_LOCALE } from '../i18n/translator.ts';
import { LANGUAGE_OWNER_KEY, languageOwner, type Preferences } from '../preferences.ts';
import { useToast } from './toasts.tsx';

const DATE_LOCALES: Readonly<Record<string, string>> = { 'month-day-year': 'en-US', 'day-month-year': 'en-GB', 'year-month-day': 'en-CA' };

type Synced = Pick<Preferences, 'locale' | 'timeZone' | 'hourCycle'>;

const pick = (prefs: Preferences): Synced => ({ locale: prefs.locale, timeZone: prefs.timeZone, hourCycle: prefs.hourCycle });
const same = (a: Synced, b: Synced) => a.locale === b.locale && a.timeZone === b.timeZone && a.hourCycle === b.hourCycle;

export function PreferencesSync() {
  useBusinessWords(useBootSession().data?.country);
  const { prefs, setPrefs } = useApp();
  const { change, accountScope } = useApi();
  const userId = useSession().session?.userId;
  const toast = useToast();
  const boot = useBoot();
  const saved = useToolQuery('users.preferences.get', {});
  const known = useRef<Synced | null>(null);
  const adopting = useRef(false);

  useEffect(() => {
    const read = saved.data;
    if (!read || !userId || known.current || (!accountScope && boot.loading)) return;
    const language = read.language.split('-')[0] ?? read.language;
    const device = initialClock();
    const placeZone = (accountScope ? null : boot.data?.session.timeZone) ?? device.timeZone;
    const kept = [null, userId].includes(languageOwner()) ? prefs.locale : SOURCE_LOCALE;
    try {
      window.localStorage.setItem(LANGUAGE_OWNER_KEY, userId);
    } catch {
    }
    const theirs: Synced = {
      locale: read.saved.language && isLocale(language) ? language : kept,
      timeZone: read.saved.timeZone && isTimeZone(read.timeZone) ? read.timeZone : placeZone,
      hourCycle: read.saved.clock ? (read.clock === '24h' ? 'h23' : 'h12') : device.hourCycle,
    };
    const dateLocale = (read.saved.dateFormat && DATE_LOCALES[read.dateFormat]) || device.locale;
    known.current = theirs;
    if (!read.saved.language && kept !== SOURCE_LOCALE) change('users.preferences.set', { language: kept }).catch(() => undefined);
    if (!same(theirs, prefs) || dateLocale !== prefs.dateLocale) {
      adopting.current = true;
      setPrefs({ ...theirs, dateLocale });
    }
  }, [saved.data, boot.data, boot.loading, accountScope, userId, prefs, setPrefs, change]);

  useEffect(() => {
    const was = known.current;
    if (!was) return;
    const now = pick(prefs);
    if (adopting.current) {
      if (same(now, was)) adopting.current = false;
      return;
    }
    if (same(now, was)) return;
    known.current = now;
    change('users.preferences.set', {
      ...(now.locale === was.locale ? {} : { language: now.locale }),
      ...(now.timeZone === was.timeZone ? {} : { timeZone: now.timeZone }),
      ...(now.hourCycle === was.hourCycle ? {} : { clock: now.hourCycle === 'h23' ? ('24h' as const) : ('12h' as const) }),
    }).catch((refused: unknown) => toast({ message: errorOf(refused).message, tone: 'danger' }));
  }, [prefs, change, toast]);

  return null;
}
