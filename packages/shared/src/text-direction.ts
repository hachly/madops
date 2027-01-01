// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

const RTL_LANGUAGES = new Set(['ar', 'arc', 'ckb', 'dv', 'fa', 'he', 'ku', 'ps', 'sd', 'ug', 'ur', 'yi']);

export function textDirection(locale: string): 'ltr' | 'rtl' {
  const language = locale.toLowerCase().split(/[-_]/)[0] ?? '';
  return RTL_LANGUAGES.has(language) ? 'rtl' : 'ltr';
}

const RTL_LETTER = /[\u0590-\u08ff\ufb1d-\ufdff\ufe70-\ufeff]/;

export function writtenRightToLeft(text: string): boolean {
  const letters = text.match(/\p{L}/gu) ?? [];
  return letters.filter((letter) => RTL_LETTER.test(letter)).length * 2 > letters.length;
}

export function figuresKept(text: string, rightToLeft = RTL_LETTER.test(text)): string {
  if (!rightToLeft) return text;
  return text.replace(/<(script|style|textarea|select)\b[\s\S]*?<\/\1>|<[^>]*>|[^<]+/g, (piece) => {
    if (piece.startsWith('<')) return piece;
    return /\p{L}/u.test(piece) && !RTL_LETTER.test(piece) ? `\u200e${piece}\u200e` : piece.replace(/[+\p{Sc}](?=\d)/gu, '\u200e$&');
  });
}
