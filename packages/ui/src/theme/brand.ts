// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { brandRules, brandTokens, colours } from '../tokens.generated.ts';

export type Theme = 'light' | 'dark';

export interface BrandThemeColours {
  accent?: string;
  accentText?: string;
}

export type BrandColours = Partial<Record<Theme, BrandThemeColours>>;

export interface BrandProblem {
  theme: Theme;
  foreground: string;
  background: string;
  ratio: number;
  min: number;
  note: string;
}

const HEX = /^#[0-9a-f]{6}$/i;
// eslint-disable-next-line design/no-raw-styles -- the colour the brands module gives every new Brand
const STOCK_ACCENT = '#1f6feb';

export function chosenAccent(colours: BrandColours): boolean {
  const accent = colours.light?.accent ?? colours.dark?.accent;
  return accent !== undefined && accent.toLowerCase() !== STOCK_ACCENT;
}
const THEMES: Theme[] = ['light', 'dark'];

function channel(hex: string, offset: number): number {
  const c = parseInt(hex.slice(offset, offset + 2), 16) / 255;
  return c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4;
}

function luminance(hex: string): number {
  return 0.2126 * channel(hex, 1) + 0.7152 * channel(hex, 3) + 0.0722 * channel(hex, 5);
}

export function contrastRatio(a: string, b: string): number {
  const [hi, lo] = [luminance(a), luminance(b)].sort((x, y) => y - x) as [number, number];
  return (hi + 0.05) / (lo + 0.05);
}

function resolve(theme: Theme, name: string, brand: BrandThemeColours): string {
  if (name === 'accent' && brand.accent) return brand.accent.toLowerCase();
  if (name === 'accent-text' && brand.accentText) return brand.accentText.toLowerCase();
  const value = (colours[theme] as Record<string, string>)[name];
  if (!value || !HEX.test(value)) throw new Error(`No opaque ${theme} colour named ${name} in the tokens`);
  return value;
}

export function checkBrandColours(brand: BrandColours): BrandProblem[] {
  const problems: BrandProblem[] = [];
  for (const theme of THEMES) {
    const set = brand[theme] ?? {};
    for (const value of [set.accent, set.accentText]) {
      if (value !== undefined && !HEX.test(value)) throw new Error(`A Brand colour must be a six-digit hex colour; got ${JSON.stringify(value)}`);
    }
    for (const rule of brandRules) {
      const ratio = contrastRatio(resolve(theme, rule.foreground, set), resolve(theme, rule.background, set));
      if (ratio < rule.min) {
        problems.push({ theme, foreground: rule.foreground, background: rule.background, ratio: Math.round(ratio * 100) / 100, min: rule.min, note: rule.note });
      }
    }
  }
  return problems;
}

const ACCENT_WORDS: readonly string[] = [colours.light['accent-text'], colours.light.text].filter((text) => HEX.test(text));
const onWords = (problem: BrandProblem): boolean => problem.foreground === 'accent-text' || problem.background === 'accent-text';

function accentReading(accent: string): { text: string } | { problem: BrandProblem } {
  let closest: BrandProblem | undefined;
  for (const text of ACCENT_WORDS) {
    const problems = checkBrandColours({ light: { accent, accentText: text } });
    const fixed = problems.find((problem) => !onWords(problem));
    if (fixed) return { problem: fixed };
    const words = problems.find(onWords);
    if (!words) return { text };
    if (!closest || words.ratio > closest.ratio) closest = words;
  }
  if (!closest) throw new Error('The tokens name no words to put on an accent');
  return { problem: closest };
}

export function readableAccentText(accent: string): string | null {
  if (!HEX.test(accent)) return null;
  const reading = accentReading(accent);
  return 'text' in reading ? reading.text : null;
}

export function accentProblem(accent: string): BrandProblem | null {
  const reading = accentReading(accent);
  return 'problem' in reading ? reading.problem : null;
}

const BRAND_TOKENS: ReadonlySet<string> = new Set(brandTokens);

function brandDerived(theme: Theme): string[] {
  const set = colours[theme] as Record<string, string>;
  const derived = new Set(BRAND_TOKENS);
  for (let grew = true; grew; ) {
    grew = false;
    for (const [name, value] of Object.entries(set)) {
      if (derived.has(name)) continue;
      if ([...value.matchAll(/var\(--([\w-]+)/g)].some((ref) => ref[1] !== undefined && derived.has(ref[1]))) {
        derived.add(name);
        grew = true;
      }
    }
  }
  return Object.entries(set)
    .filter(([name]) => derived.has(name) && !BRAND_TOKENS.has(name))
    .map(([name, value]) => `--${name}: ${value};`);
}

export function brandStyleSheet(brand: BrandColours, scope = ':root'): string {
  if (!/^(?::root|[.#][\w-]+|\[[\w-]+(?:="[\w-]*")?\])$/.test(scope)) throw new Error(`Unsupported scope ${scope}`);
  const problems = checkBrandColours(brand);
  if (problems.length) {
    const first = problems[0];
    throw new Error(`Brand colours fail ${problems.length} contrast rule(s), first ${first?.theme} ${first?.foreground} on ${first?.background}: ${first?.ratio}:1, needs ${first?.min}:1`);
  }
  const declarations = (set: BrandThemeColours, theme: Theme) => {
    const own = [set.accent && `--accent: ${set.accent.toLowerCase()};`, set.accentText && `--accent-text: ${set.accentText.toLowerCase()};`].filter((d): d is string => Boolean(d));
    return (own.length ? [...own, ...brandDerived(theme)] : []).join(' ');
  };
  const light = declarations(brand.light ?? {}, 'light');
  const menuAccent = brand.dark?.accent?.toLowerCase();
  const mark = menuAccent && contrastRatio(menuAccent, colours.dark.sidebar) >= 3 ? `--sidebar-mark: ${menuAccent};` : '';
  const dark = [declarations(brand.dark ?? {}, 'dark'), mark].filter(Boolean).join(' ');
  const rules: string[] = [];
  if (light) rules.push(`${scope}:not(.dark), ${scope} .light { ${light} }`);
  if (dark) rules.push(`${scope}.dark, ${scope} .dark { ${dark} }`);
  return rules.join('\n');
}
