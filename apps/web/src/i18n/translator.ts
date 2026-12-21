// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { english } from './english.ts';
import arAccount from '../locales/ar/account.json' with { type: 'json' };
import arAutomation from '../locales/ar/automation.json' with { type: 'json' };
import arCore from '../locales/ar/core.json' with { type: 'json' };
import arCrm from '../locales/ar/crm.json' with { type: 'json' };
import arMessaging from '../locales/ar/messaging.json' with { type: 'json' };
import arMoney from '../locales/ar/money.json' with { type: 'json' };
import arAi from '../locales/ar/ai.json' with { type: 'json' };
import arMarketing from '../locales/ar/marketing.json' with { type: 'json' };
import arPortal from '../locales/ar/portal.json' with { type: 'json' };
import arSites from '../locales/ar/sites.json' with { type: 'json' };
import enAccount from '../locales/en/account.json' with { type: 'json' };
import enAutomation from '../locales/en/automation.json' with { type: 'json' };
import enCore from '../locales/en/core.json' with { type: 'json' };
import enCrm from '../locales/en/crm.json' with { type: 'json' };
import enMessaging from '../locales/en/messaging.json' with { type: 'json' };
import enMoney from '../locales/en/money.json' with { type: 'json' };
import enAi from '../locales/en/ai.json' with { type: 'json' };
import enMarketing from '../locales/en/marketing.json' with { type: 'json' };
import enPortal from '../locales/en/portal.json' with { type: 'json' };
import enSites from '../locales/en/sites.json' with { type: 'json' };
import esAccount from '../locales/es/account.json' with { type: 'json' };
import esAutomation from '../locales/es/automation.json' with { type: 'json' };
import esCore from '../locales/es/core.json' with { type: 'json' };
import esCrm from '../locales/es/crm.json' with { type: 'json' };
import esMessaging from '../locales/es/messaging.json' with { type: 'json' };
import esMoney from '../locales/es/money.json' with { type: 'json' };
import esAi from '../locales/es/ai.json' with { type: 'json' };
import esMarketing from '../locales/es/marketing.json' with { type: 'json' };
import esPortal from '../locales/es/portal.json' with { type: 'json' };
import esSites from '../locales/es/sites.json' with { type: 'json' };

const en = Object.assign(english, { ...enCore, ...enAccount, ...enCrm, ...enMessaging, ...enAutomation, ...enMoney, ...enSites, ...enPortal, ...enMarketing, ...enAi });
const es: Messages = { ...esCore, ...esAccount, ...esCrm, ...esMessaging, ...esAutomation, ...esMoney, ...esSites, ...esPortal, ...esMarketing, ...esAi };
const ar: Messages = { ...arCore, ...arAccount, ...arCrm, ...arMessaging, ...arAutomation, ...arMoney, ...arSites, ...arPortal, ...arMarketing, ...arAi };

export type MessageKey = keyof typeof en;
export type Messages = Partial<Record<MessageKey, string>>;
export type Params = Record<string, string | number>;
export type Translate = (key: MessageKey, params?: Params) => string;

export const catalogs = { en, es, ar } satisfies Record<string, Messages>;
export type Locale = keyof typeof catalogs;
export const locales = Object.keys(catalogs) as Locale[];
export const SOURCE_LOCALE: Locale = 'en';

const RTL_LANGUAGES = new Set(['ar', 'arc', 'ckb', 'dv', 'fa', 'he', 'ku', 'ps', 'sd', 'ug', 'ur', 'yi']);

export function isLocale(value: unknown): value is Locale {
  return typeof value === 'string' && Object.hasOwn(catalogs, value);
}

export function textDirection(locale: string): 'ltr' | 'rtl' {
  const language = locale.toLowerCase().split(/[-_]/)[0] ?? '';
  return RTL_LANGUAGES.has(language) ? 'rtl' : 'ltr';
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
}

function countOf(params: Params | undefined): number | null {
  const value = params?.['count'];
  if (value === undefined) return null;
  const figure = typeof value === 'number' ? String(value) : value.replace(/[^\d.-]/g, '');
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

export function createTranslator({ locale, brandLocale, overrides = {}, catalogs: custom, variant = null }: TranslatorOptions): Translate {
  const files: Partial<Record<string, Messages>> = custom ?? catalogs;
  const chain = [...new Set([locale, brandLocale ?? SOURCE_LOCALE, SOURCE_LOCALE])];
  const lookup = (lang: string, key: string): string | undefined => overrides[lang]?.[key as MessageKey] ?? files[lang]?.[key as MessageKey];
  return (key, params) => {
    if (variant === null && params?.['count'] === undefined) {
      for (const lang of chain) {
        const message = lookup(lang, key);
        if (message) return interpolate(message, params);
      }
      return '';
    }
    const count = countOf(params);
    for (const lang of chain) {
      const form = count === null ? null : pluralForm(lang, count);
      const keys = [...(variant === null ? [] : [`${key}.${variant}`]), key].flatMap((k) => (form === null ? [k] : [`${k}.${form}`, k]));
      for (const k of keys) {
        const message = lookup(lang, k);
        if (message) return interpolate(message, params);
      }
    }
    return '';
  };
}

export function languageName(locale: string): string {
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
