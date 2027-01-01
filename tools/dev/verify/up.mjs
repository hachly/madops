#!/usr/bin/env node
// @ts-check
// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: MIT

import { execFileSync, spawn } from 'node:child_process';
import { createWriteStream, mkdirSync, rmSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { createInterface } from 'node:readline';
import { buildRustServer, serverOption } from '../rust-server.mjs';
import { repoRoot } from '../lib.mjs';
import { envError, readState, readWorktreeEnv, verifyPaths } from './state.mjs';

const { server, problem } = serverOption(process.argv.slice(2));
if (problem) envError(problem);
const root = repoRoot(process.cwd());
const paths = verifyPaths(root);
const env = readWorktreeEnv(root);
if (!env?.['DATABASE_URL'] || !env['PORT_API'] || !env['PORT_WEB'] || !env['PORT_FAKES']) {
  envError('no .env.worktree with DATABASE_URL and ports. Run pnpm db:up, then pnpm db:worktree create');
}
const running = readState(root);
if (running) {
  console.log(JSON.stringify({ up: true, already: true, ...running }));
  console.error(`verify:up is already running (pid ${running.pid}). Stop it with pnpm verify:down.`);
  process.exit(1);
}

mkdirSync(paths.dir, { recursive: true });
const log = createWriteStream(paths.log, { flags: 'w' });
const ports = { api: env['PORT_API'], web: env['PORT_WEB'], fakes: env['PORT_FAKES'] };
/** @type {NodeJS.ProcessEnv} */
const childEnv = { ...process.env, PORT_API: ports.api, PORT_FAKES: ports.fakes, PORT_WEB: ports.web };

const built = buildRustServer(root, path.join(paths.dir, 'rust-build.log'), childEnv);
if (built) envError(built.detail);

/** @type {{ name: string, child: import('node:child_process').ChildProcess }[]} */
const children = [];
let stopping = false;

/**
 * @param {string} name
 * @param {string[]} args
 * @param {string} cwd
 */
function start(name, args, cwd) {
  const child = spawn(process.execPath, args, { cwd, env: childEnv, stdio: ['ignore', 'pipe', 'pipe'] });
  for (const stream of [child.stdout, child.stderr]) {
    stream?.on('data', (/** @type {Buffer} */ chunk) => {
      for (const line of chunk.toString().split('\n')) if (line) log.write(`[${name}] ${line}\n`);
    });
  }
  child.once('exit', (code, signal) => {
    if (stopping) return;
    console.log(`ERROR env ${name} stopped (${signal ?? `exit ${code}`}). Its output is in ${path.relative(root, paths.log)}`);
    void stop(3);
  });
  children.push({ name, child });
  return child;
}

/** @param {number} code */
async function stop(code) {
  if (stopping) return;
  stopping = true;
  await Promise.all(
    children.map(
      ({ name, child }) =>
        new Promise((resolve) => {
          if (child.exitCode !== null || child.signalCode !== null) return resolve(undefined);
          const force = setTimeout(() => child.kill('SIGKILL'), 15_000);
          child.once('exit', () => {
            clearTimeout(force);
            resolve(undefined);
          });
          child.kill(name === 'api' ? 'SIGINT' : 'SIGTERM');
        }),
    ),
  );
  rmSync(paths.state, { force: true });
  log.end();
  process.exit(code);
}

process.once('SIGINT', () => void stop(0));
process.once('SIGTERM', () => void stop(0));

const webRoot = path.join(root, 'apps/web');
const vite = path.join(webRoot, 'node_modules/vite/bin/vite.js');
const demo = process.argv.includes('--demo') && process.argv.includes('--built');
const build = ['--mode', 'demo', '--outDir', path.join(paths.dir, 'demo')];
const api = start('api', [path.join(root, 'tests/src/cli/up.ts'), ...['--history', '--demo', '--built'].filter((flag) => process.argv.includes(flag))], root);
if (demo) {
  try {
    execFileSync(process.execPath, [vite, 'build', ...build, '--emptyOutDir', '--sourcemap', 'false', '--logLevel', 'error'], { cwd: webRoot, env: childEnv, stdio: 'inherit' });
  } catch {
    console.log('ERROR env the demo web app could not be built');
    await stop(3);
  }
}
/** @type {Record<string, any>} */
const ready = await new Promise((resolve) => {
  const lines = createInterface({ input: api.stdout });
  lines.on('line', (line) => {
    if (line.startsWith('{"up"') || (api.stdout.readableEnded && line.startsWith('{'))) {
      lines.close();
      api.stdout.resume();
      if (!api.stdout.readableEnded) {
        try {
          const announcement = JSON.parse(line);
          if (announcement.up === true) {
            resolve(announcement);
            return;
          }
        } catch {
        }
      }
      console.log('ERROR env the API returned an invalid readiness announcement');
      void stop(3);
    } else if (line.startsWith('ERROR')) {
      console.log(line);
      void stop(3);
    }
  });
});

start('web', [vite, ...(demo ? ['preview', ...build] : []), '--host', '127.0.0.1', '--port', ports.web, '--strictPort'], webRoot);
const web = `http://127.0.0.1:${ports.web}`;
const deadline = Date.now() + 60_000;
for (;;) {
  try {
    if ((await fetch(web)).ok) break;
  } catch {
  }
  if (Date.now() > deadline) {
    console.log(`ERROR env the web app did not answer on ${web} within 60 s. Its output is in ${path.relative(root, paths.log)}`);
    await stop(3);
  }
  await new Promise((resolve) => setTimeout(resolve, 250));
}

const databaseUrl = new URL(env['DATABASE_URL']);
databaseUrl.pathname = `/${String(ready['database'])}`;
/** @type {import('./state.mjs').UpState} */
const state = {
  pid: process.pid,
  server,
  startedAt: new Date().toISOString(),
  api: ready['api'],
  fakes: ready['fakes'],
  web,
  database: ready['database'],
  databaseUrl: databaseUrl.toString(),
  hosts: ready['hosts'],
  tools: ready['tools'],
  ...(ready['history'] ? { history: ready['history'] } : {}),
  ...(ready['demo'] ? { demo: ready['demo'] } : {}),
  log: path.relative(root, paths.log),
};
writeFileSync(paths.state, `${JSON.stringify(state, null, 2)}\n`);
console.log(JSON.stringify({ up: true, ...state }));
