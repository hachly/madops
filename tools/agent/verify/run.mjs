#!/usr/bin/env node
// @ts-check
// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: MIT

import { existsSync } from 'node:fs';
import path from 'node:path';
import { pathToFileURL } from 'node:url';
import { repoRoot, toPosix } from '../lib.mjs';
import { serverOption } from '../rust-server.mjs';
import { machines } from '../place.mjs';
import { Verify } from './lib.mjs';
import { envError, readState, slug } from './state.mjs';

const USAGE = 'Usage: pnpm verify <script.mjs|script.ts> (start the app first with pnpm verify:up), or pnpm verify --remote <script>';
const remote = process.argv.includes('--remote') && process.env['MADOS_ON_TEST_MACHINE'] !== '1';
const { server, rest, problem } = serverOption(process.argv.slice(2));
if (problem) envError(problem);
const scriptArg = rest.filter((a) => a !== '--remote')[0];
if (!scriptArg || scriptArg.startsWith('-')) {
  console.log(USAGE);
  process.exit(2);
}
const from = process.env['INIT_CWD'] ?? process.cwd();
const scriptPath = path.resolve(from, scriptArg);
if (!existsSync(scriptPath)) {
  console.log(`No script at ${scriptPath}. ${USAGE}`);
  process.exit(2);
}

const root = repoRoot(from);
if (remote) {
  const { runAnywhere } = await machines('client');
  const result = await runAnywhere({ root, kind: 'verify', args: [toPosix(path.relative(root, scriptPath)), '--server', server] });
  if (typeof result === 'number') process.exit(result);
  envError(`the test machine cannot be reached (${result.unreachable}). Run pnpm verify:up and pnpm verify here instead`);
}
const state = readState(root);
if (!state) envError('the app is not running. Start it with pnpm verify:up (in the background), then run pnpm verify again');

/** @type {{ default?: unknown, title?: unknown }} */
const script = await import(pathToFileURL(scriptPath).href);
if (typeof script.default !== 'function') {
  console.log(`${scriptArg} has no default export function taking the verify library. ${USAGE}`);
  process.exit(2);
}
const drive = /** @type {(v: Verify) => Promise<void>} */ (script.default);

const stamp = new Date().toISOString().replace(/[-:]/g, '').replace('T', '-').slice(0, 15);
const name = path.basename(scriptPath).replace(/\.[^.]+$/, '');
const run = `${stamp}-${slug(name)}`;
const runDir = path.join(root, '.verify', run);
const relScript = toPosix(path.relative(root, scriptPath));
const v = new Verify({ root, state, runDir, run, script: relScript, title: typeof script.title === 'string' ? script.title : name });
try {
  await v.start();
} catch (error) {
  envError(`could not reach the app verify:up serves (${state.fakes}, ${state.databaseUrl}): ${String(error)}`);
}

/** @type {unknown} */
let failure = null;
try {
  await drive(v);
} catch (error) {
  failure = error ?? new Error('the script threw');
  console.log(`FAIL the script threw: ${String(error)}`);
}
const { verdict, file } = await v.finish(failure);
console.log(`${verdict} ${toPosix(path.relative(root, file))}`);
process.exit(verdict === 'PASS' ? 0 : 1);
