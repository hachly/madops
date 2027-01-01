// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { productName } from '@mados/shared';
import { brandStyleSheet, checkBrandColours, themeAccent, type BrandColours } from '@mados/ui';
import type { Locale, Messages } from './i18n/translator.ts';

export interface Brand {
  name: string;
  adopted?: boolean;
  logoUrl?: string;
  darkLogoUrl?: string;
  faviconUrl?: string;
  colours: BrandColours;
  background?: string;
  defaultLocale: Locale;
  overrides: Partial<Record<Locale, Messages>>;
  css: string;
  privacyUrl?: string;
  googleAppName?: string;
}

export function defaultBrand(configuredName?: string): Brand {
  return { name: productName(configuredName), colours: {}, defaultLocale: 'en', overrides: {}, css: '' };
}

export const BRAND_STYLE_ID = 'brand-colours';
export const BRAND_ICON_ID = 'brand-icon';

const HEX = /^#[0-9a-f]{6}$/i;

export function backgroundOf(colours: { background?: string } | undefined): string | undefined {
  const background = colours?.background;
  return background !== undefined && HEX.test(background) ? background.toLowerCase() : undefined;
}

export function accentOf(colours: { primary?: string } | undefined): BrandColours {
  const primary = colours?.primary;
  if (primary === undefined || !HEX.test(primary)) return {};
  const light = { accent: primary };
  return checkBrandColours({ light }).length > 0 ? {} : { light, dark: themeAccent('dark', primary) };
}

export interface IconDocument {
  getElementById: (id: string) => { remove: () => void } | null;
  createElement: (tag: 'link') => { id: string; rel: string; href: string };
  head: { append: (node: never) => void };
}

export function applyBrandIcon(doc: IconDocument, url: string | undefined): void {
  doc.getElementById(BRAND_ICON_ID)?.remove();
  if (url === undefined) return;
  const link = doc.createElement('link');
  link.id = BRAND_ICON_ID;
  link.rel = 'icon';
  link.href = url;
  doc.head.append(link as never);
}

export interface BrandDocument {
  getElementById: (id: string) => { textContent: string | null } | null;
  createElement: (tag: 'style') => { id: string; textContent: string | null };
  head: { append: (node: never) => void };
}

export function applyBrandColours(doc: BrandDocument, colours: BrandColours): string | null {
  let css = '';
  let problem: string | null = null;
  try {
    css = brandStyleSheet(colours);
  } catch (error) {
    problem = error instanceof Error ? error.message : String(error);
  }
  let style = doc.getElementById(BRAND_STYLE_ID);
  if (!style) {
    const created = doc.createElement('style');
    created.id = BRAND_STYLE_ID;
    doc.head.append(created as never);
    style = created;
  }
  style.textContent = css;
  return problem;
}

export function scopedBrandCss(css: string): string {
  return css.trim() ? `@scope (#main) to ([data-protected]) {\n${css}\n}` : '';
}
