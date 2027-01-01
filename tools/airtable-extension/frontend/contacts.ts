// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: MIT

import type { Field, Record as AirtableRecord, Table } from '@airtable/blocks/base/models';

export const PARTS = ['email', 'phone', 'fullName', 'firstName', 'lastName', 'companyName', 'tags'] as const;
export type Part = (typeof PARTS)[number];
export type Match = { [part in Part]?: string };

export const PART_NAMES: { [part in Part]: string } = {
  email: 'Email',
  phone: 'Phone',
  fullName: 'Full name',
  firstName: 'First name',
  lastName: 'Last name',
  companyName: 'Company',
  tags: 'Tags',
};

export interface ContactInput {
  [key: string]: unknown;
  email?: string;
  phone?: string;
  firstName?: string;
  lastName?: string;
  companyName?: string;
  tags?: string[];
}

export interface Row {
  recordId: string;
  label: string;
  input: ContactInput;
}

export function suggestedMatch(table: Table): Match {
  const match: Match = {};
  for (const [part, type] of [['email', 'email'], ['phone', 'phoneNumber']] as const) {
    const fields = table.fields.filter((field) => String(field.type) === type);
    if (fields.length === 1 && fields[0]) match[part] = fields[0].id;
  }
  return match;
}

export function matchIn(table: Table, match: Match): Match {
  const kept: Match = {};
  for (const part of PARTS) {
    const id = match[part];
    if (id && table.getFieldByIdIfExists(id)) kept[part] = id;
  }
  return kept;
}

export const fieldsOf = (match: Match): string[] => [...new Set(PARTS.flatMap((part) => match[part] ?? []))];

function tagsIn(record: AirtableRecord, field: Field): string[] {
  const value: unknown = record.getCellValue(field);
  const items = Array.isArray(value) ? (value as unknown[]) : [value];
  const names = items.map((item) => (item !== null && typeof item === 'object' && 'name' in item && typeof item.name === 'string' ? item.name : null));
  const all = names.every((name) => name !== null) ? names : record.getCellValueAsString(field).split(/[,;]/);
  return [...new Set(all.map((name) => name.trim()).filter(Boolean))];
}

export function rowOf(table: Table, record: AirtableRecord, match: Match): Row {
  const fieldFor = (part: Part): Field | null => (match[part] ? table.getFieldByIdIfExists(match[part]) : null);
  const text = (part: Part): string => {
    const field = fieldFor(part);
    return field ? record.getCellValueAsString(field).trim() : '';
  };
  const input: ContactInput = {};
  for (const part of ['email', 'phone', 'firstName', 'lastName', 'companyName'] as const) {
    const value = text(part);
    if (value) input[part] = value;
  }
  const [first, ...rest] = text('fullName').split(/\s+/).filter(Boolean);
  if (first) input.firstName ??= first;
  if (rest.length > 0) input.lastName ??= rest.join(' ');
  const tagField = fieldFor('tags');
  const tags = tagField ? tagsIn(record, tagField) : [];
  if (tags.length > 0) input.tags = tags;
  const name = [input.firstName, input.lastName].filter(Boolean).join(' ');
  return { recordId: record.id, label: name || input.email || input.phone || input.companyName || 'Empty record', input };
}

export const canSend = (row: Row): boolean => row.input.email !== undefined || row.input.phone !== undefined;

export function sharedCount(rows: Row[]): number {
  const seen = new Set<string>();
  let shared = 0;
  for (const { input } of rows) {
    const digits = input.phone?.replace(/\D/g, '');
    const keys = [...(input.email ? [`email:${input.email.toLowerCase()}`] : []), ...(digits ? [`phone:${digits}`] : [])];
    if (keys.some((key) => seen.has(key))) shared++;
    for (const key of keys) seen.add(key);
  }
  return shared;
}
