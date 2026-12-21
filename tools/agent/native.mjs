// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: MIT

import { execFileSync } from 'node:child_process';
import { copyFileSync, mkdirSync, renameSync } from 'node:fs';
import { basename } from 'node:path';
import { fileURLToPath } from 'node:url';

const root = fileURLToPath(new URL('../../', import.meta.url));
const out = new URL('../../packages/shared/native/dist/', import.meta.url);
const lib = process.platform === 'win32' ? 'madops_native.dll' : process.platform === 'darwin' ? 'libmadops_native.dylib' : 'libmadops_native.so';
const messages = execFileSync('cargo', ['build', '--locked', '--release', '--target-dir', 'target', '--message-format=json-render-diagnostics'], {
  cwd: root, stdio: ['ignore', 'pipe', 'inherit'], encoding: 'utf8', maxBuffer: 8 * 1024 * 1024,
});
const files = messages.trimEnd().split('\n').flatMap((line) => {
  const item = JSON.parse(line);
  return item.reason === 'compiler-artifact' && item.target.name === 'madops_native' ? item.filenames.filter((/** @type {string} */ path) => basename(path) === lib) : [];
});
if (files.length !== 1) throw new Error(`Expected one ${lib} in the Cargo build output`);
execFileSync(process.execPath, ['packages/modules/ai/pack-language.ts'], { cwd: root, stdio: 'inherit' });
mkdirSync(out, { recursive: true });
const temporary = new URL(`mados-${process.pid}.node`, out);
copyFileSync(files[0], temporary);
renameSync(temporary, new URL('madops.node', out));

if (process.argv.includes('--check')) {
  execFileSync('cargo', ['test', '--locked'], { cwd: root, stdio: 'inherit' });
  const pnpm = process.env['npm_execpath'];
  if (!pnpm) throw new Error('Run pnpm native:check');
  const script = /\.[cm]?js$/.test(pnpm);
  const packages = ['@mados/shared'];
  for (const mode of ['required', 'off']) {
    console.log(`MADOS_NATIVE=${mode}`);
    execFileSync(script ? process.execPath : pnpm, [...(script ? [pnpm] : []), ...packages.flatMap((name) => ['--filter', name]), 'test'], {
      cwd: root, stdio: 'inherit', env: { ...process.env, MADOS_NATIVE: mode },
    });
  }
}
