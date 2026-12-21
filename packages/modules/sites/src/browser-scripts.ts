// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { readFile } from 'node:fs/promises';
import { createRequire } from 'node:module';
import { fileURLToPath } from 'node:url';
import { native } from '@mados/shared/native';
import { rolldown, type Plugin } from 'rolldown';

export const EMBEDDED = { '/_ps/connect.js': 'connect', '/_ps/forms.js': 'forms', '/_ps/chat.js': 'chat', '/_ps/track.js': 'track', '/_ps/consent.js': 'consent', '/_ps/reviews.js': 'reviews' } as const;
export type Embedded = (typeof EMBEDDED)[keyof typeof EMBEDDED];

export const SCRIPTS = ['editor', 'puck', 'runtime', ...Object.values(EMBEDDED)] as const;
type Script = (typeof SCRIPTS)[number];

declare const __MADOS_SITE_SCRIPTS__: string;
const directory = typeof __MADOS_SITE_SCRIPTS__ === 'string' ? new URL(__MADOS_SITE_SCRIPTS__, import.meta.url) : null;
const files = new Map<Script, Promise<Buffer<ArrayBuffer>>>();
const packed = directory && native ? new native.Assets(fileURLToPath(directory)) : null;

export const fileName = (name: Script) => name === 'puck' ? 'puck.css' : `${name}.js`;

export function browserFile(name: Script): Promise<Buffer<ArrayBuffer>> {
  let file = files.get(name);
  if (!file) {
    file = directory ? readFile(new URL(fileName(name), directory)) : compile(name);
    files.set(name, file);
    void file.catch(() => files.delete(name));
  }
  return file;
}

export async function browserResponse(request: Request, name: Exclude<Script, 'runtime'>, headers: Record<string, string>): Promise<Response> {
  const encoded = packed?.get(`/assets/${fileName(name)}`, request.headers.get('accept-encoding') ?? '');
  const body = encoded?.data ?? await browserFile(name);
  return new Response(body, { headers: {
    ...headers,
    'content-type': name === 'puck' ? 'text/css; charset=utf-8' : 'text/javascript; charset=utf-8',
    ...(encoded ? { 'content-encoding': encoded.encoding } : {}),
    'content-length': String(body.byteLength),
    vary: 'Accept-Encoding',
  } });
}

async function compile(name: Script): Promise<Buffer<ArrayBuffer>> {
  if (name === 'puck') return readFile(createRequire(import.meta.url).resolve('@puckeditor/core/no-external.css'));
  const input = name === 'editor' ? '../editor/main.tsx' : name === 'runtime' ? './render/entry.ts' : `../embed/${name}.ts`;
  const noOutside: Plugin = { name: 'no-outside', resolveId: (id) => (/^https?:\/\//.test(id) ? '\0empty' : null), load: (id) => (id === '\0empty' ? '' : null) };
  const build = await rolldown({
    input: fileURLToPath(new URL(input, import.meta.url)),
    platform: 'browser',
    logLevel: 'silent',
    ...(name === 'editor' || name === 'runtime' ? { transform: { define: { 'process.env.NODE_ENV': '"production"' } } } : {}),
    plugins: name === 'editor' ? [noOutside] : [],
  });
  try {
    const out = await build.generate({ format: name === 'editor' ? 'esm' : 'iife', minify: true, ...(name === 'runtime' ? {} : { codeSplitting: false }) });
    const chunk = out.output[0];
    if (chunk.type !== 'chunk' || !chunk.code) throw new Error(`Missing site script: ${name}`);
    return Buffer.from(chunk.code);
  } finally {
    await build.close();
  }
}
