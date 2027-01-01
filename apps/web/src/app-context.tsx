// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { readableZone } from '@mados/shared/local-time';
import { textDirection } from '@mados/shared/text-direction';
import { Direction } from '@mados/ui';
import { createContext, useCallback, useContext, useEffect, useLayoutEffect, useMemo, useState, useSyncExternalStore, type ReactNode } from 'react';
import { readSession } from './api/session.ts';
import { accentOf, applyBrandColours, applyBrandIcon, backgroundOf, type Brand } from './brand.ts';
import { createFormatters, dateLocaleFor, type Formatters } from './i18n/format.ts';
import { loadedLocale, loadLanguage } from './i18n/load-language.ts';
import { pageLanguage } from './i18n/page-language.ts';
import { createTranslator, isLocale, SOURCE_LOCALE, type Translate } from './i18n/translator.ts';
import { applyPreferences, browserLanguage, isPublicPath, LANGUAGE_OWNER_KEY, languageAsked, parsePreferences, STORAGE_KEY, type Preferences } from './preferences.ts';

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
  country: string | null;
  setCountry: (country: string | null) => void;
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
  const asked = languageAsked(new URL(window.location.href));
  if (asked) {
    prefs.locale = asked;
    try {
      window.localStorage.setItem(STORAGE_KEY, JSON.stringify(prefs));
      window.localStorage.removeItem(LANGUAGE_OWNER_KEY);
    } catch {
    }
  } else if (saved === null && !isPublicPath(window.location.pathname) && !readSession()) {
    prefs.locale = browserLanguage(navigator.languages) ?? prefs.locale;
    try {
      window.localStorage.setItem(LANGUAGE_OWNER_KEY, '');
    } catch {
    }
  }
  applyPreferences(document.documentElement, prefs, darkQuery().matches, isPublicPath(window.location.pathname));
  return prefs;
}

export function AppProvider({ initial, brand: start, children }: { initial: Preferences; brand: Brand; children: ReactNode }) {
  const [own, setState] = useState(initial);
  const [brand, setBrand] = useState(start);
  const [shown, setShown] = useState(() => ({ locale: loadedLocale(initial.locale), brandLocale: SOURCE_LOCALE }));
  const [variant, setVariant] = useState<'single' | null>(null);
  const [country, setCountry] = useState<string | null>(null);
  const [publicPage, setPublicPage] = useState(() => isPublicPath(window.location.pathname));
  const language = useSyncExternalStore(pageLanguage.watch, pageLanguage.now);
  const prefs = useMemo<Preferences>(
    () => (publicPage && language ? { ...own, locale: language, dateLocale: dateLocaleFor(language, own.dateLocale) } : own),
    [own, publicPage, language],
  );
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
    let latest = true;
    const brandLocale = prefs.locale === SOURCE_LOCALE ? SOURCE_LOCALE : brand.defaultLocale;
    void Promise.all([loadLanguage(prefs.locale), loadLanguage(brandLocale)]).then(() => {
      const locale = loadedLocale(prefs.locale);
      if (latest) setShown((was) => (was.locale === locale && was.brandLocale === brandLocale ? was : { locale, brandLocale }));
    });
    return () => {
      latest = false;
    };
  }, [prefs.locale, brand.defaultLocale]);

  useEffect(() => {
    const query = darkQuery();
    const apply = () => applyPreferences(document.documentElement, { ...prefs, locale: shown.locale }, query.matches, publicPage);
    apply();
    query.addEventListener('change', apply);
    return () => query.removeEventListener('change', apply);
  }, [prefs, shown.locale, publicPage]);

  useEffect(() => {
    const problem = applyBrandColours(document, brand.colours);
    if (problem) console.warn(`The Brand's colours were not applied: ${problem}`);
  }, [brand.colours]);

  useEffect(() => {
    applyBrandIcon(document, brand.faviconUrl);
  }, [brand.faviconUrl]);

  const format = useMemo(
    () => createFormatters({ locale: shown.locale, dateLocale: prefs.dateLocale, timeZone: prefs.timeZone, hourCycle: prefs.hourCycle }),
    [shown.locale, prefs.dateLocale, prefs.timeZone, prefs.hourCycle],
  );
  const value = useMemo<AppContextValue>(
    () => ({
      prefs,
      setPrefs,
      brand,
      adoptBrand,
      setVariant,
      setPathname,
      dir: textDirection(shown.locale),
      t: createTranslator({ locale: shown.locale, brandLocale: shown.brandLocale, overrides: brand.overrides, variant, country }),
      country,
      setCountry,
      format,
    }),
    [prefs, shown, setPrefs, brand, adoptBrand, variant, setPathname, format, country],
  );

  return (
    <AppContext.Provider value={value}>
      <Direction.Provider dir={value.dir}>{children}</Direction.Provider>
    </AppContext.Provider>
  );
}

export function InTimeZone({ zone, children }: { zone: string | null | undefined; children: ReactNode }) {
  const app = useApp();
  const value = useMemo(() => {
    if (!zone || zone === app.prefs.timeZone) return app;
    const prefs = { ...app.prefs, timeZone: readableZone(zone) };
    return { ...app, prefs, format: createFormatters(prefs) };
  }, [app, zone]);
  return <AppContext.Provider value={value}>{children}</AppContext.Provider>;
}

export function useBusinessWords(country: string | null | undefined): void {
  const { setCountry } = useApp();
  useLayoutEffect(() => {
    setCountry(country ?? null);
    return () => setCountry(null);
  }, [country, setCountry]);
}

export function useApp(): AppContextValue {
  const value = useContext(AppContext);
  if (!value) throw new Error('useApp needs an AppProvider above it');
  return value;
}
