// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { parse, type Options } from 'csv-parse/browser/esm/sync';

export async function csvText(file: Blob): Promise<string> {
  const bytes = await file.arrayBuffer();
  try {
    return new TextDecoder('utf-8', { fatal: true }).decode(bytes);
  } catch {
    const other = /(?<![a-z\u00c0-\u00ff])[\u00c0-\u00ff]{2,}(?![a-z\u00c0-\u00ff])/i;
    const text = new TextDecoder('windows-1252').decode(bytes);
    return other.test(text) ? new TextDecoder().decode(bytes) : text;
  }
}

export function separatorOf(text: string): string {
  const header = /^\s*((?:"[^"]*"|[^"\r\n])*)/.exec(text)?.[1]?.replace(/"[^"]*"/g, '') ?? '';
  const count = (mark: string) => header.split(mark).length - 1;
  if (count(',') || !(count(';') + count('\t'))) return ',';
  return count('\t') > count(';') ? '\t' : ';';
}

export async function readable(file: File): Promise<File> {
  return new File([await csvText(file)], file.name, { type: file.type });
}

export const parseCsv = (text: string, options: Options): string[][] => parse(text, { ...options, delimiter: separatorOf(text) });
