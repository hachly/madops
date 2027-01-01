// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { ToolOutput } from '../../api/tools.generated.ts';

export type NotionColumn = ToolOutput<'notion.databases.get'>['columns'][number];

export interface Match {
  id?: string;
  name: string;
  value: string;
  held?: unknown;
}

export function matchedColumns(saved: unknown): Match[] {
  return (Array.isArray(saved) ? (saved as unknown[]) : []).flatMap((one) => {
    const { id, name, value } = (one ?? {}) as Record<string, unknown>;
    if (typeof name !== 'string') return [];
    return [{ ...(typeof id === 'string' ? { id } : {}), name, value: shown(value), ...(typeof value === 'string' ? {} : { held: value }) }];
  });
}

function shown(value: unknown): string {
  if (value === null || value === undefined) return '';
  if (Array.isArray(value)) return value.join(', ');
  if (typeof value === 'string') return value;
  const { amountMicros } = value as { amountMicros?: unknown };
  return typeof amountMicros === 'number' ? String(amountMicros / 1_000_000) : JSON.stringify(value);
}

export const toSave = (matches: readonly Match[]) => matches.map(({ held, ...match }) => (held === undefined ? match : { ...match, value: held }));

export const columnOf = (columns: readonly NotionColumn[], match: Match): NotionColumn | undefined =>
  columns.find((c) => (match.id === undefined ? c.name === match.name : c.id === match.id));

const USUAL: Partial<Record<NotionColumn['type'], string>> = { email: '{{contact.email}}', phone: '{{contact.phone}}' };

export function firstMatches(columns: readonly NotionColumn[], earlier: readonly Match[]): Match[] {
  const used = new Set<string>();
  return columns.flatMap((column) => {
    const before = earlier.find((m) => m.name === column.name);
    const usual = column.title ? '{{contact.name}}' : USUAL[column.type];
    const value = before?.value ?? (usual !== undefined && !used.has(usual) ? usual : undefined);
    if (value === undefined) return [];
    used.add(value);
    return [{ ...before, id: column.id, name: column.name, value }];
  });
}
