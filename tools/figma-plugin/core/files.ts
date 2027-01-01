// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: MIT

import type { Format } from './messages.ts';

export const MAX_BYTES = 25 * 1024 * 1024;
const MAX_NAME = 255;

const TYPES: Record<Format, { extension: string; contentType: string; written: RegExp }> = {
  PNG: { extension: '.png', contentType: 'image/png', written: /\.png$/i },
  JPG: { extension: '.jpg', contentType: 'image/jpeg', written: /\.jpe?g$/i },
  PDF: { extension: '.pdf', contentType: 'application/pdf', written: /\.pdf$/i },
};

export const extensionOf = (format: Format): string => TYPES[format].extension;
export const contentTypeOf = (format: Format): string => TYPES[format].contentType;

export function stemOf(raw: string, format: Format): string {
  // eslint-disable-next-line no-control-regex
  const plain = raw.replace(/[\u0000-\u001f\u007f]+/g, ' ').trim();
  return plain.replace(TYPES[format].written, '').trim().slice(0, MAX_NAME - TYPES[format].extension.length).toWellFormed().trim();
}

export const fileName = (stem: string, format: Format): string => `${stemOf(stem, format) || 'Untitled'}${TYPES[format].extension}`;

export function distinct(stem: string, taken: ReadonlySet<string>, format: Format): string {
  let name = stem;
  for (let n = 2; taken.has(name.toLowerCase()); n++) {
    const mark = ` (${n})`;
    name = `${stem.slice(0, MAX_NAME - TYPES[format].extension.length - mark.length).toWellFormed()}${mark}`;
  }
  return name;
}

export function sizeInWords(bytes: number): string {
  if (bytes < 1024 * 1024) return `${Math.max(1, Math.round(bytes / 1024))} KB`;
  return `${(Math.ceil((bytes / 1024 / 1024) * 10) / 10).toFixed(1)} MB`;
}

export function tooLarge(bytes: number, output: { format: Format; scale: number }): string | null {
  if (bytes <= MAX_BYTES) return null;
  const smaller = output.format === 'PDF' ? 'Use PNG or JPG, or a frame with smaller images.' : output.scale > 1 ? 'Use a smaller scale.' : output.format === 'PNG' ? 'Use JPG.' : 'Use a smaller frame.';
  return `${sizeInWords(bytes)} is over the 25 MB limit. ${smaller}`;
}

export function base64(bytes: Uint8Array): string {
  const step = 3 * 8192;
  const parts: string[] = [];
  for (let i = 0; i < bytes.length; i += step) parts.push(btoa(String.fromCharCode.apply(null, bytes.subarray(i, i + step) as unknown as number[])));
  return parts.join('');
}
