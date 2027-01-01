// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { FieldProblem } from '../../api/tools.ts';
import type { TriggerKind } from './types.ts';

type Schema = Readonly<Record<string, unknown>>;

const isObject = (value: unknown): value is Readonly<Record<string, unknown>> => typeof value === 'object' && value !== null && !Array.isArray(value);

const FORMATTED = new Set(['uuid', 'email', 'uri', 'url', 'date', 'date-time', 'time']);

function ofType(type: unknown, value: unknown): boolean {
  const types = Array.isArray(type) ? type : [type];
  return types.some((t) =>
    t === 'string' ? typeof value === 'string'
    : t === 'number' || t === 'integer' ? typeof value === 'number'
    : t === 'boolean' ? typeof value === 'boolean'
    : t === 'null' ? value === null
    : t === 'array' ? Array.isArray(value)
    : t === 'object' ? isObject(value)
    : true,
  );
}

function shortAt(schema: unknown, value: unknown, choosing: boolean): string | null {
  if (!isObject(schema) || value === undefined) return null;
  const choices = schema['anyOf'] ?? schema['oneOf'];
  if (Array.isArray(choices)) return choices.every((choice) => shortAt(choice, value, true) !== null) ? '' : null;
  if (choosing) {
    if ('const' in schema && schema['const'] !== value) return '';
    if (Array.isArray(schema['enum']) && !schema['enum'].includes(value)) return '';
    if (schema['type'] !== undefined && !ofType(schema['type'], value)) return '';
  }
  if (value === '') {
    const pattern = typeof schema['pattern'] === 'string' ? schema['pattern'] : null;
    let takesEmpty = true;
    try {
      takesEmpty = pattern === null || new RegExp(pattern, 'u').test('');
    } catch {
    }
    return Number(schema['minLength'] ?? 0) > 0 || FORMATTED.has(String(schema['format'])) || !takesEmpty ? '' : null;
  }
  if (Array.isArray(value)) {
    if (value.length < Number(schema['minItems'] ?? 0)) return '';
    for (const [i, item] of value.entries()) {
      const at = shortAt(schema['items'], item, choosing);
      if (at !== null) return at === '' ? String(i) : `${i}.${at}`;
    }
    return null;
  }
  return isObject(value) ? (missingIn(schema, value, choosing)[0] ?? null) : null;
}

function missingIn(schema: Schema, value: Readonly<Record<string, unknown>>, choosing: boolean): string[] {
  const properties = isObject(schema['properties']) ? schema['properties'] : {};
  const needed = Array.isArray(schema['required']) ? schema['required'].filter((key): key is string => typeof key === 'string') : [];
  const out = needed.filter((key) => value[key] === undefined);
  for (const [key, field] of Object.entries(properties)) {
    const at = out.includes(key) ? null : shortAt(field, value[key], choosing);
    if (at !== null) out.push(at === '' ? key : `${key}.${at}`);
  }
  return out;
}

export function stepNeeds(fields: unknown, step: Readonly<Record<string, unknown>>, words: string): FieldProblem[] {
  return isObject(fields) ? missingIn(fields, step, false).map((path) => ({ path, message: words })) : [];
}

const LEFT_TO_THE_TOOL = new Set(['mapping', 'list', 'boolean']);

export function triggerNeeds(spec: TriggerKind, trigger: Readonly<Record<string, unknown>>, words: string): FieldProblem[] {
  const options = isObject(trigger['options']) ? trigger['options'] : undefined;
  const nobody = spec.kind === 'schedule' && !trigger['filter'];
  return spec.options
    .filter((option) => (option.required || (nobody && option.name === 'smartListId')) && !LEFT_TO_THE_TOOL.has(option.type) && options?.[option.name] === undefined)
    .map((option) => ({ path: `options.${option.name}`, message: words }));
}
