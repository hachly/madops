// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { defaultDensity } from '@mados/ui';
import { isTimeZone } from '@mados/shared/local-time';
import { textDirection } from '@mados/shared/text-direction';
import { initialClock } from './i18n/device-clock.ts';
import type { HourCycle } from './i18n/format.ts';
import { isLocale, SOURCE_LOCALE, type Locale } from './i18n/translator.ts';

export type ThemeChoice = 'light' | 'dark' | 'system';
export type Density = 'compact' | 'comfortable';

export interface Preferences {
  locale: Locale;
  dateLocale: string;
  theme: ThemeChoice;
  density: Density;
  timeZone: string;
  hourCycle: HourCycle;
}

export const STORAGE_KEY = 'madops.preferences';

export function defaultPreferences(timeZone = initialClock().timeZone): Preferences {
  return { locale: SOURCE_LOCALE, dateLocale: initialClock().locale, theme: 'system', density: defaultDensity, timeZone, hourCycle: initialClock().hourCycle };
}

export function parsePreferences(saved: string | null, defaults: Preferences = defaultPreferences()): Preferences {
  let raw: unknown;
  try {
    raw = saved ? JSON.parse(saved) : {};
  } catch {
    raw = {};
  }
  const value = (typeof raw === 'object' && raw !== null ? raw : {}) as Record<string, unknown>;
  const pick = <T extends string>(key: string, allowed: readonly T[], fallback: T): T =>
    allowed.includes(value[key] as T) ? (value[key] as T) : fallback;
  const timeZone = value['timeZone'];
  return {
    locale: isLocale(value['locale']) ? value['locale'] : defaults.locale,
    dateLocale: defaults.dateLocale,
    theme: pick('theme', ['light', 'dark', 'system'], defaults.theme),
    density: pick('density', ['compact', 'comfortable'], defaults.density),
    timeZone: typeof timeZone === 'string' && isTimeZone(timeZone) ? timeZone : defaults.timeZone,
    hourCycle: pick('hourCycle', ['h12', 'h23'], defaults.hourCycle),
  };
}

export function languageAsked(url: URL): Locale | null {
  if (url.pathname !== '/sign-up' && url.pathname !== '/sign-in') return null;
  const language = url.searchParams.get('lang')?.toLowerCase().split(/[-_]/)[0];
  return isLocale(language) ? language : null;
}

export const LANGUAGE_OWNER_KEY = 'madops.language-owner';

export function languageOwner(): string | null {
  try {
    return window.localStorage.getItem(LANGUAGE_OWNER_KEY);
  } catch {
    return null;
  }
}

export function browserLanguage(languages: readonly string[]): Locale | null {
  return languages.map((language) => language.toLowerCase().split('-')[0]).find(isLocale) ?? null;
}

export function askingFor(next: string, locale: Locale): string {
  const url = new URL(next);
  if (locale !== SOURCE_LOCALE && url.pathname === '/sign-in') url.searchParams.set('lang', locale);
  return url.href;
}

export function resolveTheme(choice: ThemeChoice, deviceIsDark: boolean): 'light' | 'dark' {
  return choice === 'system' ? (deviceIsDark ? 'dark' : 'light') : choice;
}

export function shownTheme(choice: ThemeChoice): 'light' | 'dark' {
  return resolveTheme(choice, typeof window !== 'undefined' && typeof window.matchMedia === 'function' && window.matchMedia('(prefers-color-scheme: dark)').matches);
}

export interface RootElement {
  lang: string;
  dir: string;
  classList: { toggle: (name: string, force?: boolean) => boolean };
  setAttribute: (name: string, value: string) => void;
}

const STAFF_PATHS = ['/s/', '/agency', '/operator', '/gallery', '/first-run', '/sign-up', '/sign-in', '/auth/', '/l/', '/install/', '/connect/'] as const;

export function isPublicPath(pathname: string): boolean {
  return pathname !== '/' && !STAFF_PATHS.some((p) => pathname.startsWith(p));
}

export function applyPreferences(root: RootElement, prefs: Preferences, deviceIsDark: boolean, publicPage = false): void {
  const theme = publicPage ? 'light' : resolveTheme(prefs.theme, deviceIsDark);
  root.lang = prefs.locale;
  root.dir = textDirection(prefs.locale);
  root.classList.toggle('dark', theme === 'dark');
  root.classList.toggle('light', theme === 'light');
  root.setAttribute('data-density', prefs.density);
}
