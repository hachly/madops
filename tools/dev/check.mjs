#!/usr/bin/env node
// @ts-check
// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: MIT

import { spawnSync } from 'node:child_process';
import path from 'node:path';
import { checkManifests, loadRules } from './boundaries.mjs';
import { listPackages, repoRoot } from './lib.mjs';
import { buildRustServer } from './rust-server.mjs';

const root = repoRoot(process.cwd());
const env = { ...process.env };
let failed = 0;

/**
 * @param {string} name
 * @param {string} command
 * @param {string[]} args
 */
function step(name, command, args) {
  const { status } = spawnSync(command, args, { cwd: root, env, stdio: 'inherit' });
  if (status !== 0) failed++;
  console.log(`${status === 0 ? 'ok  ' : 'FAIL'}  ${name}`);
}

for (const problem of checkManifests(loadRules(), listPackages(root))) {
  failed++;
  console.log(`FAIL  ${problem.pkg}: ${problem.detail}`);
}
step('design tokens', process.execPath, ['design/check-contrast.mjs']);
step('languages', process.execPath, ['apps/web/languages/check.ts']);
const server = buildRustServer(root, path.join(root, '.check', 'server.log'), env);
if (server) {
  failed++;
  console.log(`FAIL  server: ${server.detail}`);
} else step('tool catalogue', process.execPath, ['tests/src/cli/web-reads.ts', '--check']);
step('types, lint and tests', path.join(root, 'node_modules/.bin/turbo'), ['run', 'typecheck', 'lint', 'test', '--continue', '--output-logs=errors-only', '--ui=stream', '--env-mode=loose']);
console.log(failed ? `FAIL  ${failed} of the checks` : 'PASS');
process.exit(failed ? 1 : 0);
