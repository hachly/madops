// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

export type Side = number | null;

export interface Look {
  colour?: Colour;
  background?: Colour;
  fontSize?: number;
  padding?: [Side, Side, Side, Side];
  margin?: [Side, Side, Side, Side];
  border?: { width: number; style: 'solid' | 'dashed' | 'dotted'; colour?: string | { token: string } };
  radius?: number;
  lineHeight?: number;
  parts?: Partial<Record<InnerPart, InnerLook>>;
}

export const INNER_PARTS = { headline: 'ps-h1', title: 'ps-h2', lead: 'ps-lead', button: 'ps-part-button', secondary: 'ps-part-secondary', image: 'ps-part-image' } as const;
export type InnerPart = keyof typeof INNER_PARTS;
type Colour = string | { token: string };
export interface InnerLook extends Omit<Look, 'parts'> {
  background?: Colour;
  colour?: Colour;
  fontSize?: number;
}

const HEX = /^#[0-9a-f]{3,8}$/i;
const TOKEN = /^colour\.[a-z][a-z0-9-]{0,40}$/;
const sides = (v: unknown, min: number, max: number) => Array.isArray(v) && v.length === 4 && v.some((n) => n !== null) && v.every((n) => n === null || (typeof n === 'number' && Number.isFinite(n) && n >= min && n <= max));
const colourOk = (v: unknown) => (typeof v === 'string' && HEX.test(v)) || (typeof v === 'object' && v !== null && typeof (v as { token?: unknown }).token === 'string' && TOKEN.test((v as { token: string }).token));

export function lookProblem(value: unknown): string | null {
  const shape = 'look holds { colour, background, fontSize, padding: [top, right, bottom, left], margin: [...], border: { width, style: "solid" | "dashed" | "dotted", colour }, radius, lineHeight, parts: { headline | title | lead | button | secondary | image: the same } }, each in pixels but lineHeight (0.8 to 3).';
  if (value === null || typeof value !== 'object' || Array.isArray(value)) return shape;
  for (const [key, v] of Object.entries(value as Record<string, unknown>)) {
    if ((key === 'colour' || key === 'background') && !colourOk(v)) return 'Use a hex colour or colour token.';
    if (key === 'fontSize' && !(typeof v === 'number' && v >= 8 && v <= 200)) return 'Use a font size between 8 and 200.';
    if (key === 'padding' && !sides(v, 0, 400)) return 'look.padding is four sizes from 0 to 400: top, right, bottom, left (null keeps the part\'s own).';
    else if (key === 'margin' && !sides(v, -400, 400)) return 'look.margin is four sizes from -400 to 400: top, right, bottom, left (null keeps the part\'s own).';
    else if (key === 'radius' && !(typeof v === 'number' && v >= 0 && v <= 999)) return 'look.radius is a size from 0 to 999.';
    else if (key === 'lineHeight' && !(typeof v === 'number' && v >= 0.8 && v <= 3)) return 'look.lineHeight is from 0.8 to 3.';
    else if (key === 'border') {
      const b = v as Record<string, unknown> | null;
      if (b === null || typeof b !== 'object' || typeof b['width'] !== 'number' || b['width'] < 0 || b['width'] > 20 || !['solid', 'dashed', 'dotted'].includes(String(b['style'])) || (b['colour'] !== undefined && !colourOk(b['colour'])))
        return 'look.border holds { width (0 to 20), style: "solid" | "dashed" | "dotted", colour: "#rrggbb" or { token: "colour.primary" } }.';
    } else if (key === 'parts') {
      if (v === null || typeof v !== 'object' || Array.isArray(v)) return `look.parts holds a look for ${Object.keys(INNER_PARTS).join(', ')}.`;
      for (const [name, inner] of Object.entries(v as Record<string, unknown>)) {
        if (!(name in INNER_PARTS)) return `look.parts.${name} is not a thing a section holds: it holds ${Object.keys(INNER_PARTS).join(', ')}.`;
        if (inner === null || typeof inner !== 'object' || Array.isArray(inner)) return `look.parts.${name} is a look.`;
        const { background, colour, fontSize, parts, ...rest } = inner as Record<string, unknown>;
        if (parts !== undefined) return `look.parts.${name} holds no parts of its own.`;
        if ((background !== undefined && !colourOk(background)) || (colour !== undefined && !colourOk(colour))) return `look.parts.${name}'s background and colour are "#rrggbb" or { token: "colour.primary" }.`;
        if (fontSize !== undefined && !(typeof fontSize === 'number' && fontSize >= 8 && fontSize <= 200)) return `look.parts.${name}.fontSize is from 8 to 200.`;
        const problem = lookProblem(rest);
        if (problem) return problem.replace(/look\./g, `look.parts.${name}.`);
      }
    } else if (!['colour', 'background', 'fontSize', 'padding', 'margin', 'radius', 'lineHeight', 'border'].includes(key)) return shape;
  }
  return null;
}

const colourCss = (c: Colour) => (typeof c === 'string' ? c : `var(--${c.token.replace('.', '-')})`);

export function lookCss(cls: string, value: unknown): string[] {
  if (lookProblem(value) !== null) return [];
  const look = value as Look;
  const out: string[] = [];
  const own = lookRules(look);
  if (look.colour) own.push(`color:${colourCss(look.colour)} !important`);
  if (look.background) own.push(`background:${colourCss(look.background)} !important`);
  if (look.fontSize) own.push(`font-size:${look.fontSize}px !important`);
  if (own.length) out.push(`.${cls}{${own.join(';')}}`);
  for (const [name, inner] of Object.entries(look.parts ?? {}) as [InnerPart, InnerLook][]) {
    const { background, colour, fontSize, ...rest } = inner;
    const rules = [...lookRules(rest), ...[background !== undefined ? `background:${colourCss(background)}` : '', colour !== undefined ? `color:${colourCss(colour)}` : '', fontSize !== undefined ? `font-size:${fontSize}px` : ''].filter(Boolean).map((r) => `${r} !important`)];
    if (rules.length) out.push(`.${cls} .${INNER_PARTS[name]}{${rules.join(';')}}`);
  }
  return out;
}

export function lookRules(value: unknown): string[] {
  if (lookProblem(value) !== null) return [];
  const look = value as Look;
  const out: string[] = [];
  const box = (prop: 'padding' | 'margin', s: readonly Side[] | undefined) => {
    if (!s) return;
    if (s.every((n) => n !== null)) out.push(`${prop}:${s.map((n) => `${n}px`).join(' ')}`);
    else s.forEach((n, i) => n !== null && out.push(`${prop}-${['top', 'right', 'bottom', 'left'][i] ?? 'top'}:${n}px`));
  };
  box('padding', look.padding);
  box('margin', look.margin);
  if (look.border) {
    const c = look.border.colour;
    const colour = typeof c === 'string' ? c : c ? `var(--${c.token.replace('.', '-')})` : 'currentColor';
    out.push(`border:${look.border.width}px ${look.border.style} ${colour}`);
  }
  if (look.radius !== undefined) out.push(`border-radius:${look.radius}px`, 'overflow:hidden');
  if (look.lineHeight !== undefined) out.push(`line-height:${look.lineHeight}`);
  return out.map((r) => `${r} !important`);
}
