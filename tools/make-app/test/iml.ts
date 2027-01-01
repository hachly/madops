// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: MIT

import { createHash, randomUUID } from 'node:crypto';

export type Scope = Readonly<Record<string, unknown>>;
type Token = { kind: 'text' | 'number' | 'name' | 'sign'; value: string };

const TOKEN = /\s*(?:'([^']*)'|(\d+(?:\.\d+)?)|([A-Za-z_][\w.]*)|(===|!==|==|!=|>=|<=|&&|\|\||[()+\-*/<>=!,]))/y;

function tokens(source: string): Token[] {
  const found: Token[] = [];
  TOKEN.lastIndex = 0;
  while (source.slice(TOKEN.lastIndex).trim() !== '') {
    const at = TOKEN.lastIndex;
    const match = TOKEN.exec(source);
    if (!match) throw new Error(`Cannot read the expression at "${source.slice(at)}"`);
    if (match[1] !== undefined) found.push({ kind: 'text', value: match[1] });
    else if (match[2] !== undefined) found.push({ kind: 'number', value: match[2] });
    else if (match[3] !== undefined) found.push({ kind: 'name', value: match[3] });
    else found.push({ kind: 'sign', value: match[4] ?? '' });
  }
  return found;
}

const textOf = (value: unknown): string => (value === undefined || value === null ? '' : typeof value === 'object' ? JSON.stringify(value) : `${value as string}`);

function regexOr(pattern: string): string | RegExp {
  const regex = /^\/(.*)\/([a-z]*)$/s.exec(pattern);
  return regex ? new RegExp(regex[1] ?? '', regex[2]) : pattern;
}

function pairs(list: unknown, key: string, value: string): Record<string, unknown> {
  return Object.fromEntries(((list ?? []) as Record<string, unknown>[]).map((one) => [textOf(one[key]), one[value]]));
}

const FUNCTIONS: Record<string, (...args: never[]) => unknown> = {
  if: (test: unknown, yes: unknown, no: unknown) => (test ? yes : no),
  ifempty: (value: unknown, other: unknown) => (value === undefined || value === null || value === '' ? other : value),
  trim: (value: unknown) => textOf(value).trim(),
  replace: (value: unknown, from: string, to: string) => textOf(value).replace(regexOr(from), to),
  join: (list: unknown[] | undefined, by: string) => (list ?? []).map(textOf).join(by),
  map: (list: Record<string, unknown>[] | undefined, key: string) => (list ?? []).map((one) => one[key]),
  min: (...values: number[]) => Math.min(...values),
  sha256: (value: unknown, encoding: 'hex') => createHash('sha256').update(textOf(value)).digest(encoding),
  toCollection: (list: unknown, key: string, value: string) => pairs(list, key, value),
};

const LEVELS: string[][] = [['||'], ['&&'], ['=', '==', '===', '!=', '!=='], ['<', '<=', '>', '>='], ['+', '-'], ['*', '/']];

const APPLY: Record<string, (a: unknown, b: unknown) => unknown> = {
  '||': (a, b) => a || b,
  '&&': (a, b) => a && b,
  '=': (a, b) => a === b,
  '==': (a, b) => a === b,
  '===': (a, b) => a === b,
  '!=': (a, b) => a !== b,
  '!==': (a, b) => a !== b,
  '<': (a, b) => Number(a) < Number(b),
  '<=': (a, b) => Number(a) <= Number(b),
  '>': (a, b) => Number(a) > Number(b),
  '>=': (a, b) => Number(a) >= Number(b),
  '+': (a, b) => (typeof a === 'number' && typeof b === 'number' ? a + b : textOf(a) + textOf(b)),
  '-': (a, b) => Number(a) - Number(b),
  '*': (a, b) => Number(a) * Number(b),
  '/': (a, b) => Number(a) / Number(b),
};

function lookUp(path: string, scope: Scope): unknown {
  let value: unknown = scope;
  const [root = '', ...rest] = path.split('.');
  if (!(root in scope)) throw new Error(`Nothing called "${root}" can be used here (in "${path}")`);
  for (const key of [root, ...rest]) value = value === undefined || value === null ? undefined : (value as Record<string, unknown>)[key];
  return value;
}

export function evaluate(source: string, scope: Scope): unknown {
  const list = tokens(source);
  let at = 0;
  const take = (sign: string): void => {
    if (list[at]?.value !== sign || list[at]?.kind !== 'sign') throw new Error(`Expected "${sign}" in "${source}"`);
    at++;
  };
  const isSign = (sign: string): boolean => list[at]?.kind === 'sign' && list[at]?.value === sign;

  const single = (): unknown => {
    const token = list[at++];
    if (!token) throw new Error(`"${source}" ends too early`);
    if (token.kind === 'text') return token.value;
    if (token.kind === 'number') return Number(token.value);
    if (token.kind === 'sign' && token.value === '!') return !single();
    if (token.kind === 'sign' && token.value === '(') {
      const value = level(0);
      take(')');
      return value;
    }
    if (token.kind !== 'name') throw new Error(`"${token.value}" is out of place in "${source}"`);
    if (isSign('(')) {
      const run = FUNCTIONS[token.value];
      if (!run) throw new Error(`The function "${token.value}" is not known`);
      at++;
      const args: unknown[] = [];
      while (!isSign(')')) {
        args.push(level(0));
        if (!isSign(')')) take(',');
      }
      at++;
      return run(...(args as never[]));
    }
    if (token.value === 'true') return true;
    if (token.value === 'false') return false;
    if (token.value === 'undefined') return undefined;
    if (token.value === 'uuid') return randomUUID();
    return lookUp(token.value, scope);
  };

  const level = (depth: number): unknown => {
    const signs = LEVELS[depth];
    if (!signs) return single();
    let left = level(depth + 1);
    for (;;) {
      const token = list[at];
      if (token?.kind !== 'sign' || !signs.includes(token.value)) return left;
      at++;
      left = APPLY[token.value]?.(left, level(depth + 1));
    }
  };

  const value = level(0);
  if (at !== list.length) throw new Error(`"${source}" goes on after its end`);
  return value;
}

export function fill(template: unknown, scope: Scope): unknown {
  if (Array.isArray(template)) return template.map((one) => fill(one, scope));
  if (template !== null && typeof template === 'object') {
    const out: Record<string, unknown> = {};
    for (const [key, value] of Object.entries(template)) {
      if (key === '{{...}}') Object.assign(out, fill(value, scope));
      else out[key] = fill(value, scope);
    }
    return out;
  }
  if (typeof template !== 'string') return template;
  const parts = template.split(/(\{\{(?:'[^']*'|[^'])*?\}\})/s).filter((part) => part !== '');
  const values = parts.map((part) => (part.startsWith('{{') ? evaluate(part.slice(2, -2), scope) : part));
  return values.length === 1 ? values[0] : values.map(textOf).join('');
}
