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
// eslint-disable-next-line design/no-raw-styles
const STOCK_ACCENT = '#1f6feb';

const chosen = (accent: string | undefined): accent is string => accent !== undefined && accent.toLowerCase() !== STOCK_ACCENT;

export function chosenAccent(colours: BrandColours): boolean {
  return chosen(colours.light?.accent ?? colours.dark?.accent);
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

function mix(over: string, under: string, share: number): string {
  const part = (offset: number) => Math.round(parseInt(over.slice(offset, offset + 2), 16) * share + parseInt(under.slice(offset, offset + 2), 16) * (1 - share));
  return `#${[1, 3, 5].map((offset) => part(offset).toString(16).padStart(2, '0')).join('')}`;
}

const TINTS = {
  light: { 'accent-soft': 0.08, 'accent-border': 0.35, 'focus-ring': 0.22, selected: 0.04, 'bubble-out': 0.1 },
  dark: { 'accent-soft': 0.16, 'accent-border': 0.4, 'focus-ring': 0.32, selected: 0.1, 'bubble-out': 0.2 },
} as const satisfies Record<Theme, Record<string, number>>;

const steps = (theme: Theme, accent: string): string[] => Array.from({ length: 21 }, (_, step) => mix(colours[theme].text, accent, step / 20));

function tintsOf(theme: Theme, accent: string): Record<string, string> {
  const tokens = colours[theme];
  const tints = Object.fromEntries(Object.entries(TINTS[theme]).map(([name, share]) => [name, mix(accent, tokens.surface, share)]));
  const under = [tokens.surface, tokens.bg, tokens.hover, mix(accent, tokens.surface, TINTS[theme]['accent-soft'])];
  return { ...tints, 'text-accent': steps(theme, accent).find((shade) => under.every((background) => contrastRatio(shade, background) >= 4.5)) ?? tokens.text };
}

function resolve(theme: Theme, name: string, brand: BrandThemeColours): string {
  if (name === 'accent' && brand.accent) return brand.accent.toLowerCase();
  if (name === 'accent-text' && brand.accentText) return brand.accentText.toLowerCase();
  if (name === 'accent-soft' && chosen(brand.accent)) return mix(brand.accent, colours[theme].surface, TINTS[theme]['accent-soft']);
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

export function themeAccent(theme: Theme, accent: string): BrandThemeColours {
  for (const shade of steps(theme, accent)) {
    for (const text of ACCENT_WORDS) {
      const set = { accent: shade, ...(text === colours[theme]['accent-text'] ? {} : { accentText: text }) };
      if (checkBrandColours({ [theme]: set }).length === 0) return set;
    }
  }
  return {};
}

const BRAND_TOKENS: ReadonlySet<string> = new Set(brandTokens);

function brandDerived(theme: Theme, own: ReadonlySet<string>): string[] {
  const set = colours[theme] as Record<string, string>;
  const derived = new Set(own);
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
    .filter(([name]) => derived.has(name) && !own.has(name))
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
    const own = Object.entries({
      ...(set.accent ? { accent: set.accent.toLowerCase() } : {}),
      ...(set.accentText ? { 'accent-text': set.accentText.toLowerCase() } : {}),
      ...(chosen(set.accent) ? tintsOf(theme, set.accent) : {}),
    });
    if (own.length === 0) return '';
    return [...own.map(([name, value]) => `--${name}: ${value};`), ...brandDerived(theme, new Set([...BRAND_TOKENS, ...own.map(([name]) => name)]))].join(' ');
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
