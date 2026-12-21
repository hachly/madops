#!/usr/bin/env node
// @ts-check
// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: MIT

import { execFileSync, spawn } from 'node:child_process';
import net from 'node:net';
import path from 'node:path';
import { repoRoot } from './lib.mjs';
import { readWorktreeEnv } from './verify/state.mjs';

const root = repoRoot(process.cwd());
const pgPort = Number(process.env['MADOS_PG_PORT'] ?? '55432');

/**
 * @param {string} message
 * @returns {never}
 */
function envError(message) {
  console.log(`ERROR env ${message}`);
  process.exit(3);
}

/** @param {number} port */
function answers(port) {
  return new Promise((resolve) => {
    const socket = net.connect({ host: '127.0.0.1', port });
    socket.once('connect', () => {
      socket.end();
      resolve(true);
    });
    socket.once('error', () => resolve(false));
  });
}

if (!(await answers(pgPort))) {
  console.log('Starting the shared Postgres...');
  try {
    execFileSync('docker', ['compose', 'up', '--detach', '--wait', '--no-recreate', 'postgres'], { cwd: root, stdio: 'inherit' });
  } catch {
    envError('the shared Postgres did not start. Is Docker running? Then run pnpm db:up');
  }
}

if (!readWorktreeEnv(root)?.['PORT_WEB']) {
  console.log('Giving this checkout its database slot and ports...');
  try {
    execFileSync(process.execPath, [path.join(root, 'tools/agent/worktree-db.mjs'), 'create'], { cwd: root, stdio: ['ignore', 'ignore', 'inherit'] });
  } catch {
    envError('pnpm db:worktree create failed');
  }
}

console.log('Starting the API, the fake providers and the web app, and loading the demo data (a few minutes).');
const up = spawn(process.execPath, [path.join(root, 'tools/agent/verify/up.mjs'), '--demo', ...(process.argv.includes('--built') ? ['--built'] : [])], { cwd: root, stdio: ['ignore', 'pipe', 'inherit'] });
process.on('SIGINT', () => up.kill('SIGINT'));
process.on('SIGTERM', () => up.kill('SIGTERM'));

let buffer = '';
up.stdout.on('data', (/** @type {Buffer} */ chunk) => {
  buffer += chunk.toString();
  let newline = buffer.indexOf('\n');
  while (newline >= 0) {
    const line = buffer.slice(0, newline);
    buffer = buffer.slice(newline + 1);
    newline = buffer.indexOf('\n');
    if (!line.startsWith('{"up":true')) {
      if (line) console.log(line);
      continue;
    }
    /** @type {{ web: string, already?: boolean, demo?: { part: string, ok: boolean, detail: string }[], log: string }} */
    const state = JSON.parse(line);
    if (state.already) continue;
    console.log('');
    for (const part of state.demo ?? []) console.log(`  ${part.ok ? 'ok     ' : 'skipped'}  ${part.part}: ${part.detail}`);
    console.log('');
    console.log(`Open ${state.web} and sign in as "Owner of Harbor" (the agency owner), or as Sam, a User of Acme.`);
    console.log(`Texts and emails the app sends go to the fake providers. Server output: ${state.log}`);
    console.log('Press Ctrl-C to stop. The next start begins from the same demo data.');
  }
});
up.once('exit', (code) => process.exit(code ?? 0));
