// @ts-check
// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: MIT

import { existsSync } from 'node:fs';
import { fileURLToPath } from 'node:url';

/** @param {string} name */
const remoteUrl = (name) => new URL(`./remote/${name}.mjs`, import.meta.url);

export const hasMachines = existsSync(fileURLToPath(remoteUrl('config')));

/**
 * @type {{ wantsRemote: (args: string[], env: NodeJS.ProcessEnv, worktreeEnv: Record<string, string> | null, root?: string) => boolean } | null}
 */
const config = hasMachines ? await import(remoteUrl('config').href) : null;

/**
 * @typedef {'check' | 'check-one' | 'verify'} Kind
 * @typedef {object} Machines
 * @property {(options: { root: string, kind: Kind, args: string[], capMin?: number }) => Promise<void>} maybeRemote
 * @property {(options: { root: string, kind: Kind, args: string[] }) => Promise<number | { unreachable: string }>} runAnywhere
 * @property {(options: { root: string, server: 'rust', plan: import('./impacted.mjs').Plan }) => Promise<void>} maybeShardedImpacted
 * @property {(options: { root: string, server: 'rust', why: string }) => Promise<void>} fullSuite
 */

/** @param {string[]} args */
export const withoutPlaceFlags = (args) => args.filter((a) => a !== '--remote' && a !== '--local');

/**
 * @param {string[]} args
 * @param {NodeJS.ProcessEnv} env
 * @param {Record<string, string> | null} worktreeEnv
 * @param {string} [root]
 */
export function wantsRemote(args, env, worktreeEnv, root) {
  if (config) return config.wantsRemote(args, env, worktreeEnv, root);
  if (env['MADOS_ON_TEST_MACHINE'] === '1' || args.includes('--local')) return false;
  if (args.includes('--remote')) return true;
  const value = env['MADOS_REMOTE'] ?? worktreeEnv?.['MADOS_REMOTE'];
  return value === '1' || value === 'true';
}

/**
 * @param {'client' | 'sharded'} name
 * @returns {Promise<Machines>}
 */
export function machines(name) {
  if (!hasMachines) {
    console.log('ERROR env this checkout has no test machines (tools/agent/remote/ is not in it): run it here, without --remote and with MADOS_REMOTE unset');
    process.exit(3);
  }
  return import(remoteUrl(name).href);
}
