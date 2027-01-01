// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: MIT

const CELL = 40;
const GAP = 2;
const NAMED = ['name', 'title', 'subject', 'label', 'value', 'email', 'phone', 'address', 'number'];
const FIRST = new Set(['name', 'title', 'subject', 'label', 'firstName', 'lastName', 'email', 'emails', 'phone', 'phones', 'status']);

type Row = Record<string, unknown>;

const isRow = (value: unknown): value is Row => value !== null && typeof value === 'object' && !Array.isArray(value);
const isEmpty = (value: unknown): boolean => value === null || value === undefined || value === '' || (Array.isArray(value) && value.length === 0);

export function safe(text: string): string {
  return text.replace(/[^\P{Cc}\n\t]|[\u202a-\u202e\u2066-\u2069]/gu, '');
}

function cell(value: unknown): string | undefined {
  if (isEmpty(value)) return '';
  if (Array.isArray(value)) {
    const parts = value.map(cell);
    return parts.includes(undefined) ? undefined : parts.join(', ');
  }
  if (isRow(value)) {
    const name = NAMED.map((key) => value[key]).find((found) => typeof found === 'string' && found !== '');
    return name === undefined ? undefined : cell(name);
  }
  return safe(String(value)).replace(/\s+/g, ' ').trim();
}

function rank(name: string): number {
  if (name === 'id') return 0;
  if (FIRST.has(name)) return 1;
  if (name.endsWith('Id') || name.endsWith('Ids')) return 4;
  return name.endsWith('At') ? 3 : 2;
}

function table(rows: readonly Row[], width: number | undefined): string {
  const names = [...new Set(rows.flatMap((row) => Object.keys(row)))].filter((name) => rows.some((row) => !isEmpty(row[name])));
  const columns: { name: string; cells: string[]; size: number }[] = [];
  let hidden = 0;
  let used = 0;
  for (const name of names.sort((a, b) => rank(a) - rank(b))) {
    const cells = rows.map((row) => cell(row[name]));
    if (cells.includes(undefined)) {
      hidden++;
      continue;
    }
    const shown = (cells as string[]).map((text) => (width !== undefined && name !== 'id' && text.length > CELL ? `${text.slice(0, CELL - 1)}…` : text));
    const single = columns.find((column) => `${column.name}s` === name);
    if (single && single.cells.every((text, at) => text === shown[at])) continue;
    const size = Math.max(name.length, ...shown.map((text) => text.length));
    if (width !== undefined && columns.length > 0 && used + size > width) {
      hidden++;
      continue;
    }
    columns.push({ name, cells: shown, size });
    used += size + GAP;
  }
  const line = (texts: string[]): string => texts.map((text, at) => (at === texts.length - 1 ? text : text.padEnd((columns[at]?.size ?? 0) + GAP))).join('').trimEnd();
  const lines = [line(columns.map(({ name }) => name)), ...rows.map((_, at) => line(columns.map(({ cells }) => cells[at] ?? '')))];
  if (hidden > 0) lines.push(`(${hidden} more ${hidden === 1 ? 'field' : 'fields'}: --json shows everything)`);
  return lines.join('\n');
}

function fields(row: Row, width: number | undefined, indent: string): string[] {
  const lines: string[] = [];
  for (const [name, value] of Object.entries(row)) {
    if (Array.isArray(value) && value.length > 0 && value.every(isRow)) {
      const inner = table(value, width === undefined ? undefined : width - indent.length - 2).split('\n');
      lines.push(`${indent}${name}:`, ...inner.map((line) => `${indent}  ${line}`));
    } else if (isRow(value) && Object.keys(value).length > 0) {
      if (indent.length < 4) lines.push(`${indent}${name}:`, ...fields(value, width, `${indent}  `));
      else lines.push(`${indent}${name}: ${safe(JSON.stringify(value))}`);
    } else if (!isEmpty(value) && !isRow(value)) {
      lines.push(`${indent}${name}: ${Array.isArray(value) ? value.map((item) => (typeof item === 'string' ? safe(item) : safe(JSON.stringify(item)))).join(', ') : safe(String(value))}`);
    }
  }
  return lines;
}

export function readable(data: unknown, width?: number): string {
  if (Array.isArray(data) && data.length > 0 && data.every(isRow)) return table(data, width);
  if (!isRow(data)) return typeof data === 'string' ? safe(data) : safe(JSON.stringify(data, null, 2) ?? '');
  const lists = Object.entries(data).filter(([, value]) => Array.isArray(value) && (value.length === 0 || value.every(isRow)));
  const full = lists.filter(([, value]) => (value as Row[]).length > 0).length;
  const [first] = lists;
  if (!first) return fields(data, width, '').join('\n') || 'Done.';
  const rest: Row = { ...data };
  const parts: string[] = [];
  for (const [name, value] of lists) {
    const rows = value as Row[];
    if (rows.length === 0) {
      if (name === first[0] && !('id' in data)) parts.push(`No ${name}.`);
    } else {
      parts.push(full === 1 && name === first[0] ? table(rows, width) : `${name}:\n${table(rows, width)}`);
    }
    delete rest[name];
  }
  const { cursor } = rest;
  if (typeof cursor === 'string') delete rest['cursor'];
  const others = fields(rest, width, '');
  if (others.length) parts.push(others.join('\n'));
  if (typeof cursor === 'string' && cursor) parts.push(`There are more. For the next page, add: --cursor ${safe(cursor)}`);
  return parts.join('\n\n');
}
