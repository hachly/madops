// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

export function plainKey(key: string): string {
  const words = key
    .replace(/Ids$/, 's')
    .replace(/(FileId|Id|At)$/, '')
    .replace(/([a-z0-9])([A-Z])/g, '$1 $2')
    .toLowerCase()
    .trim();
  if (words === 'url') return 'URL';
  return words ? words.charAt(0).toUpperCase() + words.slice(1) : key;
}

export function pathWords(path: string): string | null {
  const key = path
    .split('.')
    .filter((part) => part !== '' && !/^\d+$/.test(part))
    .at(-1);
  return key === undefined ? null : plainKey(key);
}
