// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

type Json = null | boolean | number | string | Json[] | { [key: string]: Json };
type JsonObject = { [key: string]: Json };

const THEMES = ['light', 'dark'] as const;
export type ThemeName = (typeof THEMES)[number];

const VARIABLE_FONT_NAMES: Record<string, string> = {
  Inter: 'Inter Variable',
  'JetBrains Mono': 'JetBrains Mono Variable',
};

const HEADER = 'Generated from design/tokens.json by `pnpm --filter @mados/ui tokens`. Do not edit.';

function isObject(value: Json | undefined): value is JsonObject {
  return typeof value === 'object' && value !== null && !Array.isArray(value);
}

function at(tokens: JsonObject, dotted: string): JsonObject {
  let node: Json | undefined = tokens;
  for (const part of dotted.split('.')) {
    node = isObject(node) ? node[part] : undefined;
  }
  if (!isObject(node)) throw new Error(`tokens.json has no group or token at ${dotted}`);
  return node;
}

function children(group: JsonObject): [string, JsonObject][] {
  return Object.entries(group)
    .filter(([key]) => !key.startsWith('$'))
    .map(([key, value]) => {
      if (!isObject(value)) throw new Error(`tokens.json entry ${key} is not an object`);
      return [key, value];
    });
}

function valueOf(token: JsonObject, where: string): Json {
  const value = token['$value'];
  if (value === undefined) throw new Error(`tokens.json ${where} has no $value`);
  return value;
}

function referenceTarget(value: Json): string | null {
  return typeof value === 'string' && /^\{[^}]+\}$/.test(value) ? value.slice(1, -1) : null;
}

function dimension(value: Json, where: string): string {
  if (isObject(value) && typeof value['value'] === 'number' && typeof value['unit'] === 'string') {
    return `${value['value']}${value['unit']}`;
  }
  throw new Error(`tokens.json ${where} is not a dimension`);
}

export function colourToCss(value: Json, where: string): string {
  if (!isObject(value) || typeof value['hex'] !== 'string') throw new Error(`tokens.json ${where} is not a colour`);
  const hex = value['hex'].toLowerCase();
  if (!/^#[0-9a-f]{6}$/.test(hex)) throw new Error(`tokens.json ${where} has a malformed hex value`);
  const alpha = value['alpha'];
  if (typeof alpha === 'number' && alpha < 1) {
    return `${hex}${Math.round(alpha * 255)
      .toString(16)
      .padStart(2, '0')}`;
  }
  return hex;
}

function themeColours(tokens: JsonObject, theme: ThemeName): [string, string][] {
  const out: [string, string][] = [];
  const walk = (group: JsonObject, prefix: string, path: string) => {
    for (const [key, token] of children(group)) {
      const name = prefix ? `${prefix}-${key}` : key;
      if (!('$value' in token)) {
        walk(token, name, `${path}.${key}`);
        continue;
      }
      const value = valueOf(token, `${path}.${key}`);
      const target = referenceTarget(value);
      if (target) {
        const themePrefix = `color.${theme}.`;
        if (!target.startsWith(themePrefix)) throw new Error(`tokens.json ${path}.${key} refers outside its theme`);
        out.push([name, `var(--${target.slice(themePrefix.length).replaceAll('.', '-')})`]);
      } else {
        out.push([name, colourToCss(value, `${path}.${key}`)]);
      }
    }
  };
  walk(at(tokens, `color.${theme}`), '', `color.${theme}`);
  return out;
}

export interface TypeStyle {
  name: string;
  family: 'sans' | 'mono';
  size: string;
  lineHeight: number;
  letterSpacing: string;
  weight: number;
}

function typeStyles(tokens: JsonObject): TypeStyle[] {
  const weights = at(tokens, 'font.weight');
  const weightOf = (ref: Json, where: string): number => {
    const target = referenceTarget(ref);
    const key = target?.startsWith('font.weight.') ? target.slice('font.weight.'.length) : null;
    const token = key ? weights[key] : undefined;
    const value = isObject(token) ? token['$value'] : undefined;
    if (typeof value !== 'number') throw new Error(`tokens.json ${where} has an unknown font weight`);
    return value;
  };
  return children(at(tokens, 'type')).map(([name, token]) => {
    const where = `type.${name}`;
    const value = valueOf(token, where);
    if (!isObject(value)) throw new Error(`tokens.json ${where} is not a typography value`);
    const family = referenceTarget(value['fontFamily'] ?? null);
    if (family !== 'font.family.sans' && family !== 'font.family.mono') {
      throw new Error(`tokens.json ${where} uses an unknown font family`);
    }
    const lineHeight = value['lineHeight'];
    if (typeof lineHeight !== 'number') throw new Error(`tokens.json ${where} has no line height`);
    return {
      name,
      family: family === 'font.family.sans' ? 'sans' : 'mono',
      size: dimension(value['fontSize'] ?? null, `${where}.fontSize`),
      lineHeight,
      letterSpacing: dimension(value['letterSpacing'] ?? null, `${where}.letterSpacing`),
      weight: weightOf(value['fontWeight'] ?? null, where),
    };
  });
}

function fontStack(tokens: JsonObject, family: 'sans' | 'mono' | 'code' | 'signature'): string {
  const value = valueOf(at(tokens, `font.family.${family}`), `font.family.${family}`);
  if (!Array.isArray(value) || !value.every((v) => typeof v === 'string')) {
    throw new Error(`tokens.json font.family.${family} is not a list of names`);
  }
  const names = value.flatMap((name) => {
    const variable = VARIABLE_FONT_NAMES[name];
    return variable ? [variable, name] : [name];
  });
  return names.map((n) => (/^[a-z-]+$/i.test(n) && !n.includes(' ') ? n : `"${n}"`)).join(', ');
}

function dimensions(tokens: JsonObject, group: string): [string, string][] {
  const out: [string, string][] = [];
  const walk = (node: JsonObject, prefix: string, path: string) => {
    for (const [key, token] of children(node)) {
      const name = prefix ? `${prefix}-${key}` : key;
      if ('$value' in token) out.push([name, dimension(valueOf(token, `${path}.${key}`), `${path}.${key}`)]);
      else walk(token, name, `${path}.${key}`);
    }
  };
  walk(at(tokens, group), '', group);
  return out;
}

function coarseValues(tokens: JsonObject, group: string): [string, string][] {
  const out: [string, string][] = [];
  const walk = (node: JsonObject, prefix: string, path: string) => {
    for (const [key, token] of children(node)) {
      const name = prefix ? `${prefix}-${key}` : key;
      if (!('$value' in token)) {
        walk(token, name, `${path}.${key}`);
        continue;
      }
      const ext = token['$extensions'];
      const mados = isObject(ext) ? ext['mados'] : undefined;
      const coarse = isObject(mados) ? mados['coarse'] : undefined;
      if (coarse !== undefined) out.push([name, dimension(coarse, `${path}.${key}.$extensions.mados.coarse`)]);
    }
  };
  walk(at(tokens, group), '', group);
  return out;
}

function shadow(tokens: JsonObject, name: string): string {
  const where = `shadow.light.${name}`;
  const value = valueOf(at(tokens, where), where);
  const layers = Array.isArray(value) ? value : [value];
  return layers
    .map((layer, i) => {
      if (!isObject(layer)) throw new Error(`tokens.json ${where} is not a shadow`);
      const ref = referenceTarget(layer['color'] ?? null);
      if (ref !== null && !ref.startsWith('color.light.')) throw new Error(`tokens.json ${where} needs a theme colour`);
      const colour = ref ? `var(--${ref.slice('color.light.'.length)})` : colourToCss(layer['color'] ?? null, `${where}[${i}].color`);
      const parts = ['offsetX', 'offsetY', 'blur', 'spread'].map((k) => dimension(layer[k] ?? null, `${where}.${k}`));
      return `${parts.join(' ')} ${colour}`;
    })
    .join(', ');
}

export interface BrandRule {
  foreground: string;
  background: string;
  min: number;
  note: string;
}

export interface GeneratedTokens {
  colours: Record<ThemeName, Record<string, string>>;
  colourNames: string[];
  typeStyles: TypeStyle[];
  spacingNames: string[];
  radiusNames: string[];
  shadowNames: string[];
  density: Record<'compact' | 'comfortable', Record<string, string>>;
  defaultDensity: 'compact' | 'comfortable';
  coarse: Record<string, string>;
  coarseDensity: Record<'compact' | 'comfortable', Record<string, string>>;
  brandTokens: string[];
  brandRules: BrandRule[];
  avatarSlots: number;
  iconStroke: { default: number; strong: number };
}

export function readTokens(raw: unknown): GeneratedTokens {
  if (!isObject(raw as Json)) throw new Error('tokens.json is not an object');
  const tokens = raw as JsonObject;

  const colours = {} as Record<ThemeName, Record<string, string>>;
  for (const theme of THEMES) colours[theme] = Object.fromEntries(themeColours(tokens, theme));
  const lightNames = Object.keys(colours.light);
  const darkNames = Object.keys(colours.dark);
  const missing = lightNames.filter((n) => !darkNames.includes(n)).concat(darkNames.filter((n) => !lightNames.includes(n)));
  if (missing.length) throw new Error(`tokens.json colours differ between themes: ${missing.join(', ')}`);

  const density = { compact: {}, comfortable: {} } as Record<'compact' | 'comfortable', Record<string, string>>;
  for (const mode of ['compact', 'comfortable'] as const) density[mode] = Object.fromEntries(dimensions(tokens, `density.${mode}`));
  const isDefault = (mode: string): boolean => {
    const ext = at(tokens, `density.${mode}`)['$extensions'];
    const mados = isObject(ext) ? ext['mados'] : undefined;
    return isObject(mados) && mados['default'] === true;
  };
  if (isDefault('compact') === isDefault('comfortable')) throw new Error('tokens.json must mark exactly one density as the default');
  const defaultDensity = isDefault('compact') ? 'compact' : 'comfortable';
  const coarseDensity = { compact: {}, comfortable: {} } as Record<'compact' | 'comfortable', Record<string, string>>;
  for (const mode of ['compact', 'comfortable'] as const) coarseDensity[mode] = Object.fromEntries(coarseValues(tokens, `density.${mode}`));

  const brand = at(tokens, 'brand');
  const ext = brand['$extensions'];
  const mados = isObject(ext) ? ext['mados'] : undefined;
  if (!isObject(mados)) throw new Error('tokens.json brand has no mados extension');
  const themable = mados['themableTokens'];
  const rules = mados['rules'];
  if (!Array.isArray(themable) || !Array.isArray(rules)) throw new Error('tokens.json brand lists no tokens or rules');
  const brandTokens = [...new Set(themable.map((t) => (typeof t === 'string' ? (t.split('.').at(-1) ?? '') : '')))];
  const brandRules = rules.map((r): BrandRule => {
    if (!isObject(r)) throw new Error('tokens.json brand rule is not an object');
    const { foreground, background, min, note } = r;
    if (typeof foreground !== 'string' || typeof background !== 'string' || typeof min !== 'number') {
      throw new Error('tokens.json brand rule is malformed');
    }
    return { foreground, background, min, note: typeof note === 'string' ? note : '' };
  });

  const strokes = at(tokens, 'icon.stroke-width');
  const stroke = (key: string): number => {
    const token = strokes[key];
    const value = isObject(token) ? token['$value'] : undefined;
    if (typeof value !== 'number') throw new Error(`tokens.json icon.stroke-width.${key} is not a number`);
    return value;
  };

  return {
    colours,
    colourNames: lightNames,
    typeStyles: typeStyles(tokens),
    spacingNames: dimensions(tokens, 'size').map(([n]) => n),
    radiusNames: dimensions(tokens, 'radius').map(([n]) => n),
    shadowNames: children(at(tokens, 'shadow.light')).map(([n]) => n),
    density,
    defaultDensity,
    coarse: Object.fromEntries(coarseValues(tokens, 'size')),
    coarseDensity,
    brandTokens,
    brandRules,
    avatarSlots: children(at(tokens, 'color.light.avatar')).length,
    iconStroke: { default: stroke('default'), strong: stroke('strong') },
  };
}

function block(selector: string, lines: string[]): string {
  return `${selector} {\n${lines.map((l) => `  ${l}`).join('\n')}\n}\n`;
}

export function tokensCss(raw: unknown): string {
  const tokens = raw as JsonObject;
  const read = readTokens(raw);
  const out: string[] = [
    '/* Copyright (c) 2026 Hachly Limited and contributors\n' +
      '   SPDX-License-Identifier: AGPL-3.0-only\n' +
      '   Additional terms: see LICENSE-EXCEPTION.md and NOTICE */\n',
    `/* ${HEADER} */\n`,
  ];

  out.push(
    block(':root,\n.light', [
      'color-scheme: light;',
      ...Object.entries(read.colours.light).map(([n, v]) => `--${n}: ${v};`),
    ]),
  );
  out.push(
    block('.dark', ['color-scheme: dark;', ...Object.entries(read.colours.dark).map(([n, v]) => `--${n}: ${v};`)]),
  );

  const other = read.defaultDensity === 'compact' ? 'comfortable' : 'compact';
  out.push(block(`:root,\n[data-density="${read.defaultDensity}"]`, Object.entries(read.density[read.defaultDensity]).map(([n, v]) => `--${n}: ${v};`)));
  out.push(block(`[data-density="${other}"]`, Object.entries(read.density[other]).map(([n, v]) => `--${n}: ${v};`)));

  const coarse = Object.entries(read.coarse);
  const densities: readonly ('compact' | 'comfortable')[] = [read.defaultDensity, other];
  const rules = [
    ...(coarse.length ? [block(':root', coarse.map(([n, v]) => `--spacing-${n}: ${v};`))] : []),
    ...densities
      .filter((mode) => Object.keys(read.coarseDensity[mode]).length)
      .map((mode) =>
        block(mode === read.defaultDensity ? `:root,\n[data-density="${mode}"]` : `[data-density="${mode}"]`, Object.entries(read.coarseDensity[mode]).map(([n, v]) => `--${n}: ${v};`)),
      ),
  ];
  if (rules.length) out.push(`@media (pointer: coarse) {\n${rules.join('\n').trimEnd().split('\n').map((l) => (l ? `  ${l}` : l)).join('\n')}\n}\n`);

  const theme: string[] = [
    '--font-*: initial;',
    `--font-sans: ${fontStack(tokens, 'sans')};`,
    `--font-mono: ${fontStack(tokens, 'mono')};`,
    `--font-code: ${fontStack(tokens, 'code')};`,
    `--font-signature: ${fontStack(tokens, 'signature')};`,
    '--font-weight-*: initial;',
    ...children(at(tokens, 'font.weight')).map(([n, t]) => `--font-weight-${n}: ${JSON.stringify(valueOf(t, `font.weight.${n}`))};`),
    '--text-*: initial;',
    ...read.typeStyles.flatMap((s) => [
      `--text-${s.name}: ${parseFloat(s.size) / 16}rem;`,
      `--text-${s.name}--line-height: ${s.lineHeight};`,
      `--text-${s.name}--letter-spacing: ${s.letterSpacing};`,
      `--text-${s.name}--font-weight: ${s.weight};`,
    ]),
    '--radius-*: initial;',
    ...dimensions(tokens, 'radius').map(([n, v]) => `--radius-${n}: ${v};`),
    ...dimensions(tokens, 'size').map(([n, v]) => `--spacing-${n}: ${v};`),
    '--blur-*: initial;',
    ...dimensions(tokens, 'blur').map(([n, v]) => `--blur-${n}: ${v};`),
  ];
  out.push(block('@theme', theme));

  const inline: string[] = [
    '--color-*: initial;',
    ...read.colourNames.map((n) => `--color-${n}: var(--${n});`),
    ...Object.keys(read.density.compact).map((n) => `--spacing-${n.replace(/-height$/, '')}: var(--${n});`),
    '--shadow-*: initial;',
    ...read.shadowNames.map((n) => `--shadow-${n}: ${shadow(tokens, n)};`),
  ];
  out.push(block('@theme inline', inline));

  out.push(block('@utility font-mono', ['font-family: var(--font-mono);', 'font-variant-numeric: tabular-nums;']));
  out.push(block('@utility font-code', ['font-family: var(--font-code);']));

  for (const [name, value] of dimensions(tokens, 'border.width')) {
    out.push(block(`@utility border-width-${name}`, ['border-style: solid;', `border-width: ${value};`]));
  }
  return out.join('\n');
}

export function tokensModule(raw: unknown): string {
  const read = readTokens(raw);
  const json = (v: unknown) => JSON.stringify(v, null, 2);
  return [
    '// Copyright (c) 2026 Hachly Limited and contributors',
    '// SPDX-License-Identifier: AGPL-3.0-only',
    '// Additional terms: see LICENSE-EXCEPTION.md and NOTICE',
    '',
    `// ${HEADER}`,
    '',
    `export const colours = ${json(read.colours)} as const;`,
    '',
    `export const colourNames = ${json(read.colourNames)} as const;`,
    '',
    `export const typeStyleNames = ${json(read.typeStyles.map((s) => s.name))} as const;`,
    '',
    `export const monoTypeStyleNames = ${json(read.typeStyles.filter((s) => s.family === 'mono').map((s) => s.name))} as const;`,
    '',
    `export const spacingNames = ${json([...read.spacingNames, ...Object.keys(read.density.compact).map((n) => n.replace(/-height$/, ''))])} as const;`,
    '',
    `export const radiusNames = ${json(read.radiusNames)} as const;`,
    '',
    `export const shadowNames = ${json(read.shadowNames)} as const;`,
    '',
    `export const density = ${json(read.density)} as const;`,
    '',
    `export const defaultDensity = ${json(read.defaultDensity)} as const;`,
    '',
    `export const coarse = ${json(read.coarse)} as const;`,
    '',
    `export const coarseDensity = ${json(read.coarseDensity)} as const;`,
    '',
    `export const brandTokens = ${json(read.brandTokens)} as const;`,
    '',
    `export const brandRules = ${json(read.brandRules)} as const;`,
    '',
    `export const avatarSlots = ${read.avatarSlots};`,
    '',
    `export const iconStroke = ${json(read.iconStroke)} as const;`,
    '',
  ].join('\n');
}
