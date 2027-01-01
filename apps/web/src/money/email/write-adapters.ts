// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { textareaAdapter, type WriteAdapter } from '../../shared/write-with-ai.tsx';

const MARKUP = /<\/?(?:p|br|div|span|b|strong|i|em|u|a|ul|ol|li|h[1-6]|blockquote)\b[^>]*>/i;

export function plainText(answer: string): string {
  if (!MARKUP.test(answer)) return answer;
  const lines = answer.replace(/<br\s*\/?>/gi, '\n').replace(/<\/(?:p|div|li|h[1-6]|blockquote)>/gi, '\n');
  const text = new DOMParser().parseFromString(lines, 'text/html').body.textContent ?? '';
  return text.replace(/\n{3,}/g, '\n\n').trim();
}

export function oneLine(answer: string): string {
  const line = plainText(answer).replace(/\s*\n+\s*/g, ' ').trim();
  const quoted = /^["“”'‘’](.*)["“”'‘’]$/.exec(line);
  const inside = quoted?.[1];
  return inside !== undefined && !/["“”]/.test(inside) ? inside.trim() : line;
}

const asWords = (base: WriteAdapter, words: (answer: string) => string): WriteAdapter => ({ read: base.read, insert: (text) => base.insert(words(text)), replace: (text) => base.replace(words(text)), undo: base.undo });

export function blockTextAdapter(field: () => HTMLTextAreaElement | null, value: () => string, setValue: (text: string) => void): WriteAdapter {
  return asWords(textareaAdapter(field, value, setValue), plainText);
}

export function lineAdapter(field: () => HTMLInputElement | null, value: () => string, setValue: (text: string) => void): WriteAdapter {
  return asWords(textareaAdapter(field, value, setValue, true), oneLine);
}

export function fieldById<T extends HTMLElement>(id: string, kind: { new (): T; prototype: T }): () => T | null {
  return () => {
    const el = document.getElementById(id);
    return el instanceof kind ? el : null;
  };
}
