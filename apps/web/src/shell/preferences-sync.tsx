// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { useEffect, useRef } from 'react';
import { useApi, useToolQuery } from '../api/api-context.tsx';
import { useApp } from '../app-context.tsx';
import { isTimeZone } from '@mados/shared/local-time';
import { initialClock } from '../i18n/device-clock.ts';
import { isLocale } from '../i18n/translator.ts';
import type { Preferences } from '../preferences.ts';

const DATE_LOCALES = { 'month-day-year': 'en-US', 'day-month-year': 'en-GB', 'year-month-day': 'en-CA' } as const;

type Synced = Pick<Preferences, 'locale' | 'timeZone' | 'hourCycle'>;

const pick = (prefs: Preferences): Synced => ({ locale: prefs.locale, timeZone: prefs.timeZone, hourCycle: prefs.hourCycle });
const same = (a: Synced, b: Synced) => a.locale === b.locale && a.timeZone === b.timeZone && a.hourCycle === b.hourCycle;

export function PreferencesSync() {
  const { prefs, setPrefs } = useApp();
  const { change } = useApi();
  const saved = useToolQuery('users.preferences.get', {});
  const known = useRef<Synced | null>(null);
  const adopting = useRef(false);

  useEffect(() => {
    const read = saved.data;
    if (!read || known.current) return;
    const language = read.language.split('-')[0] ?? read.language;
    const device = initialClock();
    const theirs: Synced = {
      locale: read.saved.language && isLocale(language) ? language : prefs.locale,
      timeZone: read.saved.timeZone && isTimeZone(read.timeZone) ? read.timeZone : prefs.timeZone,
      hourCycle: read.saved.clock ? (read.clock === '24h' ? 'h23' : 'h12') : device.hourCycle,
    };
    const dateLocale = read.saved.dateFormat ? DATE_LOCALES[read.dateFormat] : device.locale;
    known.current = theirs;
    if (!same(theirs, prefs) || dateLocale !== prefs.dateLocale) {
      adopting.current = true;
      setPrefs({ ...theirs, dateLocale });
    }
  }, [saved.data, prefs, setPrefs]);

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
    }).catch(() => {
    });
  }, [prefs, change]);

  return null;
}
