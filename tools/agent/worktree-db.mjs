#!/usr/bin/env node
// @ts-check
// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: MIT

import { execFileSync } from 'node:child_process';
import { existsSync, readdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { git } from './lib.mjs';
import { claimSlot, databaseName, findSlot, portsFor, releaseSlot, templateName } from './slots.mjs';

const USER = 'mados';
const PG_PORT = process.env['MADOS_PG_PORT'] ?? '55432';
const USAGE = 'Usage: pnpm db:worktree <create|drop|info|list>';

/**
 * @param {string} message
 * @returns {never}
 */
function envError(message) {
  console.log(`ERROR env ${message}`);
  process.exit(3);
}

let root = '';
let commonDir = '';
try {
  root = git(process.cwd(), ['rev-parse', '--show-toplevel']);
  commonDir = path.resolve(root, git(root, ['rev-parse', '--git-common-dir']));
} catch {
  envError('not inside a git checkout');
}
const slotsDir = path.join(commonDir, 'mados-slots');
const envFile = path.join(root, '.env.worktree');
const override = process.env['MADOS_COMPOSE_OVERRIDE'];
const compose = [
  'compose',
  '--file',
  path.join(root, 'compose.yaml'),
  ...(override ? ['--file', override] : []),
];

/** @param {string} sql */
function psql(sql) {
  return execFileSync(
    'docker',
    [...compose, 'exec', '--no-TTY', 'postgres', 'psql', '--username', USER, '--dbname', 'postgres', '--no-psqlrc', '--tuples-only', '--no-align', '--set', 'ON_ERROR_STOP=1', '--command', sql],
    { encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'] },
  ).trim();
}

function serverIsUp() {
  try {
    execFileSync('docker', [...compose, 'exec', '--no-TTY', 'postgres', 'pg_isready', '--username', USER], { stdio: 'ignore' });
    return true;
  } catch {
    return false;
  }
}

function ensureServer() {
  if (serverIsUp()) return;
  try {
    execFileSync('docker', [...compose, 'up', '--detach', '--wait', '--no-recreate', 'postgres'], { stdio: ['ignore', 'ignore', 'pipe'] });
  } catch (err) {
    envError(`cannot start Postgres with docker compose. Is Docker running? ${String(/** @type {Error} */ (err).message).split('\n')[0]}`);
  }
}

/** @param {string} name */
const exists = (name) => psql(`SELECT 1 FROM pg_database WHERE datname = '${name}'`) === '1';

function ensureTemplate() {
  const name = templateName(root);
  if (exists(name)) return name;
  const building = `${name}_b${process.pid}`;
  psql(`DROP DATABASE IF EXISTS ${building} WITH (FORCE)`);
  psql(`CREATE DATABASE ${building}`);
  /** @type {NodeJS.ProcessEnv} */
  const env = { ...process.env, DATABASE_URL: `postgres://${USER}@127.0.0.1:${PG_PORT}/${building}` };
  delete env['DATABASE_MIGRATOR_URL'];
  delete env['DATABASE_APP_URL'];
  try {
    execFileSync(process.execPath, [path.join(root, 'packages', 'platform', 'db', 'src', 'cli', 'migrate.ts')], {
      cwd: root,
      env,
      encoding: 'utf8',
      stdio: ['ignore', 'pipe', 'pipe'],
    });
  } catch (err) {
    psql(`DROP DATABASE IF EXISTS ${building} WITH (FORCE)`);
    const out = /** @type {{ stdout?: string, stderr?: string }} */ (err);
    const reason = `${out.stdout ?? ''}${out.stderr ?? ''}`.split('\n').find((l) => l.trim()) ?? String(err);
    envError(`the migration runner could not build the template database: ${reason.replace(/^ERROR env /, '')}`);
  }
  try {
    psql(`ALTER DATABASE ${building} RENAME TO ${name}`);
  } catch {
    psql(`DROP DATABASE IF EXISTS ${building} WITH (FORCE)`);
    if (!exists(name)) envError(`could not rename ${building} to ${name}`);
    return name;
  }
  psql(`ALTER DATABASE ${name} WITH IS_TEMPLATE true ALLOW_CONNECTIONS false`);
  return name;
}

/** @param {number} n */
function describe(n) {
  const ports = portsFor(n);
  const database = databaseName(n);
  return {
    slot: n,
    database,
    databaseUrl: `postgres://${USER}@127.0.0.1:${PG_PORT}/${database}`,
    ports,
    redisPrefix: `w${n}:`,
    worktree: root,
  };
}

const command = process.argv[2];
if (command === 'create') {
  ensureServer();
  let n;
  try {
    n = claimSlot(slotsDir, root);
  } catch (err) {
    envError(err instanceof Error ? err.message : String(err));
  }
  const info = describe(n);
  const template = ensureTemplate();
  psql(`DROP DATABASE IF EXISTS ${info.database} WITH (FORCE)`);
  psql(`CREATE DATABASE ${info.database} TEMPLATE ${template}`);
  const kept = existsSync(envFile) ? readFileSync(envFile, 'utf8').split('\n').filter((l) => /^MADOS_REMOTE=/.test(l)) : [];
  writeFileSync(
    envFile,
    [
      '# Written by pnpm db:worktree create. Local only, not committed.',
      `MADOS_SLOT=${n}`,
      `DATABASE_URL=${info.databaseUrl}`,
      `PORT_API=${info.ports.api}`,
      `PORT_WEB=${info.ports.web}`,
      `PORT_FAKES=${info.ports.fakes}`,
      `PORT_REALTIME=${info.ports.realtime}`,
      `REDIS_PREFIX=${info.redisPrefix}`,
      ...kept,
      '',
    ].join('\n'),
  );
  console.log(JSON.stringify({ created: true, ...info, envFile: '.env.worktree' }));
} else if (command === 'drop') {
  const n = findSlot(slotsDir, root);
  if (!n) {
    console.log(JSON.stringify({ dropped: false, reason: 'this worktree holds no slot', worktree: root }));
    process.exit(0);
  }
  if (!serverIsUp()) envError('Postgres is not running. Start it with pnpm db:up, then drop again');
  const { database } = describe(n);
  psql(`DROP DATABASE IF EXISTS ${database} WITH (FORCE)`);
  releaseSlot(slotsDir, root);
  rmSync(envFile, { force: true });
  console.log(JSON.stringify({ dropped: true, slot: n, database, worktree: root }));
} else if (command === 'info') {
  const n = findSlot(slotsDir, root);
  if (!n) {
    console.log(JSON.stringify({ slot: null, worktree: root }));
  } else {
    const info = describe(n);
    console.log(JSON.stringify({ ...info, databaseExists: serverIsUp() ? exists(info.database) : null }));
  }
} else if (command === 'list') {
  const slots = existsSync(slotsDir)
    ? readdirSync(slotsDir)
        .filter((f) => /^slot-\d{2}\.json$/.test(f))
        .sort()
        .map((f) => ({ slot: Number(f.slice(5, 7)), ...JSON.parse(readFileSync(path.join(slotsDir, f), 'utf8')) }))
    : [];
  console.log(JSON.stringify({ slots }));
} else {
  console.log(`ERROR env ${USAGE}`);
  process.exit(3);
}
