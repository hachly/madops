// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { brandStyleSheet, readableAccentText } from '@mados/ui';
import type { Brand } from '../../brand.ts';

export interface CheckoutTheme {
  accent: string | null;
  background: string | null;
  logoUrl: string | null;
  buttonText: string | null;
  country?: string | null;
}

export const THEME_SCOPE = 'data-checkout-theme';

const HEX = /^#[0-9a-f]{6}$/i;

export function accentText(accent: string): string | null {
  return readableAccentText(accent);
}

export interface PageLook {
  css: string;
  background: string | null;
  logoUrl: string | null;
}

export function pageLook(theme: CheckoutTheme | null | undefined, businessLogoUrl: string | null, brand: Pick<Brand, 'background'>): PageLook {
  const accent = theme?.accent && HEX.test(theme.accent) ? theme.accent.toLowerCase() : null;
  const text = accent ? accentText(accent) : null;
  const css = accent && text ? brandStyleSheet({ light: { accent, accentText: text } }, `[${THEME_SCOPE}]`) : '';
  const background = theme?.background && HEX.test(theme.background) ? theme.background.toLowerCase() : (brand.background ?? null);
  return { css, background, logoUrl: theme?.logoUrl ?? businessLogoUrl };
}

export function darkBackground(background: string): boolean {
  const n = Number.parseInt(background.slice(1), 16);
  const [r, g, b] = [(n >> 16) & 255, (n >> 8) & 255, n & 255].map((c) => {
    const v = c / 255;
    return v <= 0.03928 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4;
  }) as [number, number, number];
  return 0.2126 * r + 0.7152 * g + 0.0722 * b < 0.18;
}

export function payWords(theme: CheckoutTheme | null | undefined, amount: string): string | null {
  return theme?.buttonText ? theme.buttonText.replace('{amount}', amount) : null;
}
