// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: MIT

import { constants } from 'node:fs';
import { lstat, open, opendir } from 'node:fs/promises';
import { join, resolve } from 'node:path';

const MAX_FILES = 500;
const MAX_BYTES = 20_000_000;

export async function siteFolder(folder: string) {
  if (!folder || !(await lstat(resolve(folder))).isDirectory()) throw new Error('--path needs a folder of built Site files.');
  const files: { path: string; contentBase64: string }[] = [];
  let size = 0;
  async function visit(directory: string, prefix: string): Promise<void> {
    for await (const entry of await opendir(directory)) {
      const path = prefix + entry.name;
      const local = join(directory, entry.name);
      if (path.length > 300 || /[\\:%?#\p{Cc}]/u.test(path)) throw new Error(`Invalid Site path: ${path}`);
      if (/^(?:\.|(?:node_modules|__macosx|id_rsa|id_ed25519|credentials|secrets?|service[-_]?account|package(?:-lock)?)(?:\.|$))/i.test(entry.name) || /\.(?:pem|key|p12)(?:\.|$)/i.test(entry.name)) {
        throw new Error(`${path} is hidden or may contain private data.`);
      }
      if (entry.isDirectory()) {
        await visit(local, path + '/');
        continue;
      }
      if (!entry.isFile()) throw new Error(`${path} must be a regular file. Remove links and special files.`);
      if (files.length >= MAX_FILES) throw new Error(`A Site can have up to ${MAX_FILES} files.`);
      const file = await open(local, constants.O_RDONLY | constants.O_NOFOLLOW);
      try {
        const info = await file.stat();
        if (!info.isFile() || size + info.size > MAX_BYTES) throw new Error('A Site can have up to 20 MB of files.');
        const bytes = await file.readFile();
        size += bytes.length;
        if (size > MAX_BYTES) throw new Error('A Site can have up to 20 MB of files.');
        files.push({ path, contentBase64: bytes.toString('base64') });
      } finally {
        await file.close();
      }
    }
  }
  await visit(resolve(folder), '');
  return files.sort((a, b) => a.path < b.path ? -1 : a.path > b.path ? 1 : 0);
}
