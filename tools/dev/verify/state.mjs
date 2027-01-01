// @ts-check
// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: MIT

import { existsSync, readFileSync } from 'node:fs';
import path from 'node:path';

/**
 * @typedef {object} UpState
 * @property {number} pid
 * @property {'rust'} server
 * @property {string} startedAt
 * @property {string} api
 * @property {string} fakes
 * @property {string} web
 * @property {string} database
 * @property {string} databaseUrl
 * @property {Record<string, string>} hosts
 * @property {string[]} tools
 * @property {Record<string, unknown>} [history]
 * @property {{ part: string, ok: boolean, detail: string }[]} [demo]
 * @property {string} log
 */

/** @param {string} root */
export function verifyPaths(root) {
  const dir = path.join(root, '.verify');
  return { dir, state: path.join(dir, 'up.json'), log: path.join(dir, 'up.log') };
}

/**
 * @param {string} root
 * @returns {Record<string, string> | null}
 */
export function readWorktreeEnv(root) {
  const file = path.join(root, '.env.worktree');
  if (!existsSync(file)) return null;
  /** @type {Record<string, string>} */
  const env = {};
  for (const line of readFileSync(file, 'utf8').split('\n')) {
    const match = /^([A-Z_][A-Z0-9_]*)=(.*)$/.exec(line.trim());
    if (match?.[1] && match[2] !== undefined) env[match[1]] = match[2];
  }
  return env;
}

/** @param {number} pid */
export function alive(pid) {
  try {
    process.kill(pid, 0);
    return true;
  } catch (error) {
    return /** @type {NodeJS.ErrnoException} */ (error).code === 'EPERM';
  }
}

/**
 * @param {string} root
 * @returns {UpState | null}
 */
export function readState(root) {
  const { state } = verifyPaths(root);
  if (!existsSync(state)) return null;
  try {
    const value = /** @type {UpState} */ (JSON.parse(readFileSync(state, 'utf8')));
    return alive(value.pid) ? value : null;
  } catch {
    return null;
  }
}

/** @param {string} text */
export const slug = (text) =>
  text
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, '-')
    .replace(/^-|-$/g, '')
    .slice(0, 60) || 'run';

/**
 * @param {string} message
 * @returns {never}
 */
export function envError(message) {
  console.log(`ERROR env ${message.replaceAll('\n', ' ')}`);
  process.exit(3);
}
