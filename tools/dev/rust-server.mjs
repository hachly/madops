// @ts-check
// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: MIT

import { spawnSync } from 'node:child_process';
import { existsSync, mkdirSync, writeFileSync } from 'node:fs';
import { homedir } from 'node:os';
import path from 'node:path';
import { stripAnsi, toPosix } from './lib.mjs';

export const DEFAULT_SERVER = 'rust';

/**
 * @param {string[]} args
 * @returns {{ server: 'rust', rest: string[], problem?: string }}
 */
export function serverOption(args) {
  const at = args.indexOf('--server');
  if (at === -1) return { server: DEFAULT_SERVER, rest: args };
  const value = args[at + 1];
  const rest = args.filter((_, i) => i !== at && i !== at + 1);
  if (value !== 'rust') return { server: DEFAULT_SERVER, rest, problem: '--server takes rust' };
  return { server: value, rest };
}

const BINARY = 'target/harness/server/madops-server';
const BUILD = ['build', '--locked', '-p', 'madops-server', '--profile', 'server', '--features', 'harness', '--target-dir', 'target/harness'];

/** @param {string} name */
const cargoBin = (name) => {
  const own = path.join(homedir(), '.cargo', 'bin', name);
  return existsSync(own) ? own : name;
};

/**
 * @param {string} root
 * @param {string} logFile
 * @param {NodeJS.ProcessEnv} env
 * @returns {{ env: boolean, detail: string } | null}
 */
export function buildRustServer(root, logFile, env) {
  mkdirSync(path.dirname(logFile), { recursive: true });
  const r = spawnSync(cargoBin('cargo'), BUILD, { cwd: root, encoding: 'utf8', maxBuffer: 64 * 1024 * 1024 });
  const output = stripAnsi(`$ cargo ${BUILD.join(' ')}\n${r.stdout ?? ''}${r.stderr ?? ''}`);
  writeFileSync(logFile, output);
  if (r.error) return { env: true, detail: `cargo could not run (${r.error.message}). Install Rust with rustup` };
  if (r.status === 0) {
    env['MADOS_RUST_SERVER_BIN'] ??= path.join(root, BINARY);
    return null;
  }
  const first = output.split('\n').find((line) => /^error(\[E\d+\])?:/.test(line)) ?? `cargo exited with ${r.status}`;
  return { env: false, detail: `${first}. See ${toPosix(path.relative(root, logFile))}` };
}
