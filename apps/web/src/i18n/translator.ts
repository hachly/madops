// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { countryWords } from '@mados/shared/country-words';
import { english } from './english.ts';
import { languages } from './languages.ts';
import enAccount from '../locales/en/account.json' with { type: 'json' };
import enAutomation from '../locales/en/automation.json' with { type: 'json' };
import enCore from '../locales/en/core.json' with { type: 'json' };
import enCrm from '../locales/en/crm.json' with { type: 'json' };
import enMessaging from '../locales/en/messaging.json' with { type: 'json' };
import enMoney from '../locales/en/money.json' with { type: 'json' };
import enAi from '../locales/en/ai.json' with { type: 'json' };
import enMarketing from '../locales/en/marketing.json' with { type: 'json' };
import enPortal from '../locales/en/portal.json' with { type: 'json' };
import enReady from '../locales/en/ready.json' with { type: 'json' };
import enSites from '../locales/en/sites.json' with { type: 'json' };

const en = Object.assign(english, { ...enCore, ...enAccount, ...enCrm, ...enMessaging, ...enAutomation, ...enMoney, ...enSites, ...enPortal, ...enMarketing, ...enAi, ...enReady });

export type MessageKey = keyof typeof en;
export type Messages = Partial<Record<MessageKey, string>>;
export type Params = Record<string, string | number>;
export type Translate = (key: MessageKey, params?: Params) => string;

export type Locale = keyof typeof languages;
export const catalogs: Partial<Record<Locale, Messages>> & { en: Messages } = { en };
export const locales = Object.keys(languages) as Locale[];
export const SOURCE_LOCALE: Locale = 'en';

export function isLocale(value: unknown): value is Locale {
  return typeof value === 'string' && Object.hasOwn(languages, value);
}

export function interpolate(message: string, params?: Params): string {
  if (!params) return message;
  return message.replace(/\{(\w+)\}/g, (whole, name: string) => {
    const value = params[name];
    return value === undefined ? whole : String(value);
  });
}

export interface TranslatorOptions {
  locale: string;
  brandLocale?: string;
  overrides?: Partial<Record<string, Messages>>;
  catalogs?: Partial<Record<string, Messages>>;
  variant?: 'single' | null;
  country?: string | null;
}

const numberMarks = new Map<string, { digits: string; decimal: string }>();
function marksOf(locale: string): { digits: string; decimal: string } {
  let marks = numberMarks.get(locale);
  if (!marks) {
    const plain = new Intl.NumberFormat(locale, { useGrouping: false });
    marks = { digits: [...plain.format(9876543210)].reverse().join(''), decimal: plain.formatToParts(1.5).find((p) => p.type === 'decimal')?.value ?? '.' };
    numberMarks.set(locale, marks);
  }
  return marks;
}

function countOf(params: Params | undefined, locale: string): number | null {
  const value = params?.['count'];
  if (value === undefined) return null;
  if (typeof value === 'number') return Number.isFinite(value) ? value : null;
  const { digits, decimal } = marksOf(locale);
  const figure = [...value].map((c) => (c === decimal ? '.' : /[\d-]/.test(c) ? c : digits.includes(c) ? String(digits.indexOf(c)) : '')).join('');
  const n = Number(figure);
  return figure !== '' && Number.isFinite(n) ? n : null;
}

const pluralRules = new Map<string, Intl.PluralRules>();
function pluralForm(lang: string, count: number): string | null {
  try {
    let rules = pluralRules.get(lang);
    if (!rules) pluralRules.set(lang, (rules = new Intl.PluralRules(lang)));
    const form = rules.select(count);
    return form === 'other' ? null : form;
  } catch {
    return null;
  }
}

export function createTranslator({ locale, brandLocale, overrides = {}, catalogs: custom, variant = null, country = null }: TranslatorOptions): Translate {
  const files: Partial<Record<string, Messages>> = custom ?? catalogs;
  const chain = [...new Set([locale, brandLocale ?? SOURCE_LOCALE, SOURCE_LOCALE])];
  const lookup = (lang: string, key: string): string | undefined => {
    const own = overrides[lang]?.[key as MessageKey] ?? undefined;
    if (own !== undefined) return own;
    const message = files[lang]?.[key as MessageKey];
    return message && lang === SOURCE_LOCALE ? countryWords(message, country) : message;
  };
  return (key, params) => {
    if (variant === null && params?.['count'] === undefined) {
      for (const lang of chain) {
        const message = lookup(lang, key);
        if (message) return interpolate(message, params);
      }
      return '';
    }
    const count = countOf(params, locale);
    for (const lang of chain) {
      const form = count === null ? null : pluralForm(lang, count);
      for (const k of variant === null ? [key] : [`${key}.${variant}`, key]) {
        const general = lookup(lang, k);
        const formed = form === null ? undefined : lookup(lang, `${k}.${form}`);
        const hidesCount = form === 'one' && count !== 1 && general?.includes('{count}') && !formed?.includes('{count}');
        const message = (hidesCount ? undefined : formed) || general;
        if (message) return interpolate(message, params);
      }
    }
    return '';
  };
}

export function languageName(locale: string): string {
  if (isLocale(locale)) return languages[locale];
  try {
    return new Intl.DisplayNames([locale], { type: 'language' }).of(locale) ?? locale;
  } catch {
    return locale;
  }
}

export function keywords(list: string): string[] {
  return list
    .split(',')
    .map((w) => w.trim())
    .filter(Boolean);
}
