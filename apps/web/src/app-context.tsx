// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Direction } from '@mados/ui';
import { createContext, useCallback, useContext, useEffect, useMemo, useState, type ReactNode } from 'react';
import { accentOf, applyBrandColours, applyBrandIcon, backgroundOf, type Brand } from './brand.ts';
import { createFormatters, type Formatters } from './i18n/format.ts';
import { createTranslator, isLocale, textDirection, type Translate } from './i18n/translator.ts';
import { applyPreferences, isPublicPath, parsePreferences, STORAGE_KEY, type Preferences } from './preferences.ts';

export interface AppContextValue {
  prefs: Preferences;
  setPrefs: (change: Partial<Preferences>) => void;
  t: Translate;
  format: Formatters;
  dir: 'ltr' | 'rtl';
  brand: Brand;
  adoptBrand: (theme: BrandTheme) => void;
  setVariant: (variant: 'single' | null) => void;
  setPathname: (pathname: string) => void;
}

export interface BrandTheme {
  name: string;
  defaultLocale: string;
  words: Record<string, Record<string, string>>;
  css?: string;
  logoUrl?: string | null;
  faviconUrl?: string | null;
  colours?: { primary?: string; background?: string };
  privacyUrl?: string | null;
  platformPrivacyUrl?: string | null;
  googleAppName?: string;
}

const AppContext = createContext<AppContextValue | null>(null);

const darkQuery = () => window.matchMedia('(prefers-color-scheme: dark)');

export function loadPreferences(): Preferences {
  let saved: string | null = null;
  try {
    saved = window.localStorage.getItem(STORAGE_KEY);
  } catch {
  }
  const prefs = parsePreferences(saved);
  applyPreferences(document.documentElement, prefs, darkQuery().matches, isPublicPath(window.location.pathname));
  return prefs;
}

export function AppProvider({ initial, brand: start, children }: { initial: Preferences; brand: Brand; children: ReactNode }) {
  const [prefs, setState] = useState(initial);
  const [brand, setBrand] = useState(start);
  const [variant, setVariant] = useState<'single' | null>(null);
  const [publicPage, setPublicPage] = useState(() => isPublicPath(window.location.pathname));
  const setPathname = useCallback((pathname: string) => setPublicPage(isPublicPath(pathname)), []);

  const adoptBrand = useCallback((theme: BrandTheme) => {
    setBrand((current) => {
      const overrides = Object.fromEntries(Object.entries(theme.words).filter(([locale]) => isLocale(locale))) as Brand['overrides'];
      const defaultLocale = isLocale(theme.defaultLocale) ? theme.defaultLocale : current.defaultLocale;
      const css = theme.css ?? '';
      const background = backgroundOf(theme.colours);
      const privacyUrl = theme.privacyUrl ?? theme.platformPrivacyUrl ?? null;
      const next: Brand = {
        name: theme.name,
        adopted: true,
        defaultLocale,
        overrides,
        css,
        colours: accentOf(theme.colours),
        ...(background ? { background } : {}),
        ...(theme.logoUrl ? { logoUrl: theme.logoUrl } : {}),
        ...(theme.faviconUrl ? { faviconUrl: theme.faviconUrl } : {}),
        ...(privacyUrl ? { privacyUrl } : {}),
        ...(theme.googleAppName ? { googleAppName: theme.googleAppName } : {}),
      };
      return JSON.stringify(next) === JSON.stringify(current) ? current : next;
    });
  }, []);

  const setPrefs = useCallback((change: Partial<Preferences>) => {
    setState((current) => {
      const next = { ...current, ...change };
      try {
        window.localStorage.setItem(STORAGE_KEY, JSON.stringify(next));
      } catch {
      }
      return JSON.stringify(current) === JSON.stringify(next) ? current : next;
    });
  }, []);

  useEffect(() => {
    const query = darkQuery();
    const apply = () => applyPreferences(document.documentElement, prefs, query.matches, publicPage);
    apply();
    query.addEventListener('change', apply);
    return () => query.removeEventListener('change', apply);
  }, [prefs, publicPage]);

  useEffect(() => {
    const problem = applyBrandColours(document, brand.colours);
    if (problem) console.warn(`The Brand's colours were not applied: ${problem}`);
  }, [brand.colours]);

  useEffect(() => {
    applyBrandIcon(document, brand.faviconUrl);
  }, [brand.faviconUrl]);

  const format = useMemo(
    () => createFormatters({ locale: prefs.locale, dateLocale: prefs.dateLocale, timeZone: prefs.timeZone, hourCycle: prefs.hourCycle }),
    [prefs.locale, prefs.dateLocale, prefs.timeZone, prefs.hourCycle],
  );
  const value = useMemo<AppContextValue>(
    () => ({
      prefs,
      setPrefs,
      brand,
      adoptBrand,
      setVariant,
      setPathname,
      dir: textDirection(prefs.locale),
      t: createTranslator({ locale: prefs.locale, brandLocale: brand.defaultLocale, overrides: brand.overrides, variant }),
      format,
    }),
    [prefs, setPrefs, brand, adoptBrand, variant, setPathname, format],
  );

  return (
    <AppContext.Provider value={value}>
      <Direction.Provider dir={value.dir}>{children}</Direction.Provider>
    </AppContext.Provider>
  );
}

export function useApp(): AppContextValue {
  const value = useContext(AppContext);
  if (!value) throw new Error('useApp needs an AppProvider above it');
  return value;
}
