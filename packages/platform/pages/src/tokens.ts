// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { fillMergeFields, mergeFieldsIn, type MergeSpot } from '@mados/record-core';
import { escapeHtml } from '@mados/shared';
import { DEFAULT_TOKEN_VALUES, safeUrl } from '@mados/shared';
import { mapProseText } from './prose.ts';
import { STYLE_TYPES, componentSpec, styleSafe, tokenRef, TOKENS, type Component, type Kind, type TokenName } from './format.ts';

export type Tokens = Readonly<Record<TokenName, string | null>>;

export const DEFAULT_TOKENS: Tokens = DEFAULT_TOKEN_VALUES;

export interface BrandTheme {
  colours?: { primary?: string | undefined; accent?: string | undefined; background?: string | undefined } | undefined;
  logoUrl?: string | null | undefined;
}

export function resolveTokens(theme: BrandTheme | null, overrides: Readonly<Record<string, string>> = {}): Tokens {
  const out: Record<TokenName, string | null> = { ...DEFAULT_TOKENS };
  if (theme?.colours?.primary) out['colour.primary'] = theme.colours.primary.toLowerCase();
  if (theme?.colours?.accent) out['colour.accent'] = theme.colours.accent.toLowerCase();
  if (theme?.colours?.background) out['colour.background'] = theme.colours.background.toLowerCase();
  if (theme?.logoUrl) out.logo = theme.logoUrl;
  for (const name of TOKENS) {
    const own = overrides[name];
    if (typeof own === 'string' && own.trim() !== '') out[name] = name.startsWith('colour.') ? own.trim().toLowerCase() : own.trim();
  }
  for (const name of TOKENS) {
    const value = out[name];
    const safe =
      value === null ||
      (name.startsWith('colour.') ? styleSafe({ type: 'colour' }, value) : name.startsWith('font.') ? styleSafe({ type: 'font' }, value) : safeUrl(value) !== null);
    if (!safe) out[name] = DEFAULT_TOKENS[name];
  }
  return out;
}

export interface Warning {
  code: string;
  message: string;
  path: string | null;
}

export interface Fill {
  value(field: string, spot?: MergeSpot): string | null | undefined;
  known(field: string): boolean;
  html?(field: string): string | undefined;
}

export interface Filled {
  type: string;
  props: Record<string, unknown>;
  children: Filled[];
  path: string;
}

export function fillBody(kind: Kind, body: readonly Component[], tokens: Tokens, fill: Fill, base: string, warnings: Warning[]): Filled[] {
  const warned = new Set<string>();
  const text = (raw: string, path: string, html: boolean) => {
    for (const field of mergeFieldsIn(raw)) {
      if (!fill.known(field) && !warned.has(field)) {
        warned.add(field);
        warnings.push({ code: 'unknown-merge-field', message: `{{${field}}} is not a field we know, so it shows its fallback.`, path });
      }
    }
    return fillMergeFields(raw, (field, spot) => {
      const cleaned = html ? fill.html?.(field) : undefined;
      if (cleaned !== undefined) return cleaned;
      const value = fill.value(field, spot);
      return html && typeof value === 'string' ? escapeHtml(value) : value;
    });
  };
  const walk = (components: readonly Component[], path: string): Filled[] =>
    components.map((component, i) => {
      const at = `${path}.${i}`;
      const spec = componentSpec(kind, component.type);
      const props: Record<string, unknown> = {};
      for (const [name, value] of Object.entries(component.props ?? {})) {
        const prop = spec?.props.find((one) => one.name === name);
        const token = tokenRef(value);
        const filled = token !== null ? ((tokens as Record<string, string | null>)[token] ?? null) : value;
        if (prop && STYLE_TYPES.has(prop.type)) {
          if (styleSafe(prop, filled)) props[name] = filled;
        } else if (prop?.type === 'prose') props[name] = mapProseText(value, (words) => text(words, `${at}.props.${name}`, false));
        else if (token === null && typeof value === 'string') props[name] = text(value, `${at}.props.${name}`, prop?.type === 'html');
        else props[name] = filled;
      }
      for (const prop of spec?.props ?? []) {
        if (prop.token !== null && (props[prop.name] === undefined || props[prop.name] === null || props[prop.name] === '')) props[prop.name] = tokens[prop.token];
      }
      return { type: component.type, props, children: walk(component.children ?? [], `${at}.children`), path: at };
    });
  return walk(body, `${base}.body`);
}

export function str(value: unknown, fallback = ''): string {
  return typeof value === 'string' ? value : typeof value === 'number' && Number.isFinite(value) ? String(value) : fallback;
}

export function num(value: unknown, fallback: number): number {
  return typeof value === 'number' && Number.isFinite(value) ? value : fallback;
}

export function colour(value: unknown, fallback: string): string {
  return typeof value === 'string' && /^#(?:[0-9a-f]{3}|[0-9a-f]{6})$/i.test(value.trim()) ? value.trim().toLowerCase() : fallback;
}
