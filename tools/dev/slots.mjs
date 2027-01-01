// @ts-check
// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: MIT

import { createHash } from 'node:crypto';
import { closeSync, existsSync, fstatSync, mkdirSync, openSync, readFileSync, readdirSync, rmSync, statSync, writeSync } from 'node:fs';
import path from 'node:path';

export const MAX_SLOT = 99;

/**
 * @param {string} root
 * @returns {[string, string][]}
 */
function templateInputs(root) {
  /** @type {[string, string][]} */
  const inputs = [];
  /** @param {string} dir */
  const walk = (dir) => {
    for (const entry of readdirSync(dir, { withFileTypes: true })) {
      if (entry.name === 'node_modules' || entry.name.startsWith('.')) continue;
      const full = path.join(dir, entry.name);
      const rel = path.relative(root, full).split(path.sep).join('/');
      if (entry.isDirectory()) walk(full);
      else if (/(^|\/)migrations\//.test(rel)) inputs.push([rel, readFileSync(full, 'utf8')]);
      else if (entry.name === 'package.json') {
        const declared = JSON.parse(readFileSync(full, 'utf8')).mados?.migrations;
        if (declared) inputs.push([rel, JSON.stringify(declared)]);
      }
    }
  };
  for (const top of ['packages', 'apps']) if (existsSync(path.join(root, top))) walk(path.join(root, top));
  const runner = 'packages/platform/db/src/migrate.ts';
  if (existsSync(path.join(root, runner))) inputs.push([runner, readFileSync(path.join(root, runner), 'utf8')]);
  return inputs.sort((a, b) => (a[0] < b[0] ? -1 : a[0] > b[0] ? 1 : 0));
}

/** @param {string} root */
export function templateName(root) {
  const hash = createHash('sha256');
  for (const [rel, content] of templateInputs(root)) hash.update(`${rel}\0${content}\0`);
  return `mados_template_${hash.digest('hex').slice(0, 12)}`;
}

/** @param {number} n */
export function portsFor(n) {
  const base = 40000 + 20 * n;
  return { api: base, web: base + 1, fakes: base + 2, realtime: base + 3 };
}

/** @param {number} n */
export const databaseName = (n) => `mados_w${n}`;

/**
 * @param {string} dir
 * @param {number} n
 */
const slotFile = (dir, n) => path.join(dir, `slot-${String(n).padStart(2, '0')}.json`);

/**
 * @param {string} file
 * @returns {{ worktree?: string } | null}
 */
function readSlot(file) {
  try {
    return JSON.parse(readFileSync(file, 'utf8'));
  } catch {
    return null;
  }
}

/**
 * @param {string} dir
 * @param {string} worktree
 */
export function findSlot(dir, worktree) {
  if (!existsSync(dir)) return null;
  for (const name of readdirSync(dir).sort()) {
    const m = /^slot-(\d{2})\.json$/.exec(name);
    if (m && readSlot(path.join(dir, name))?.worktree === worktree) return Number(m[1]);
  }
  return null;
}

const STALE_LOCK_MS = 30_000;

/**
 * @template T
 * @param {string} dir
 * @param {() => T} work
 * @returns {T}
 */
function locked(dir, work) {
  mkdirSync(dir, { recursive: true });
  const lock = path.join(dir, 'slots.lock');
  const wait = new Int32Array(new SharedArrayBuffer(4));
  /** @type {number | undefined} */
  let ino;
  for (const end = Date.now() + 60_000; ; ) {
    try {
      const fd = openSync(lock, 'wx');
      ino = fstatSync(fd).ino;
      closeSync(fd);
      break;
    } catch (err) {
      if (/** @type {NodeJS.ErrnoException} */ (err).code !== 'EEXIST') throw err;
      if (isStale(lock) && breakStale(lock)) continue;
      if (Date.now() > end) {
        const why = existsSync(`${lock}.break`) ? `; a claim died breaking it stale, so remove ${lock} and ${lock}.break` : '';
        throw new Error(`another worktree has held ${lock} for over a minute${why}`, { cause: err });
      }
      Atomics.wait(wait, 0, 0, 20);
    }
  }
  try {
    return work();
  } finally {
    if (statSync(lock, { throwIfNoEntry: false })?.ino === ino) rmSync(lock, { force: true });
  }
}

/** @param {string} lock */
const isStale = (lock) => Date.now() - (statSync(lock, { throwIfNoEntry: false })?.mtimeMs ?? Date.now()) > STALE_LOCK_MS;

/** @param {string} lock */
function breakStale(lock) {
  const guard = `${lock}.break`;
  try {
    closeSync(openSync(guard, 'wx'));
  } catch (err) {
    if (/** @type {NodeJS.ErrnoException} */ (err).code === 'EEXIST') return false;
    throw err;
  }
  try {
    if (isStale(lock)) rmSync(lock, { force: true });
  } finally {
    rmSync(guard, { force: true });
  }
  return true;
}

/**
 * @param {string} dir
 * @param {string} worktree
 */
export function claimSlot(dir, worktree) {
  return locked(dir, () => {
    const held = findSlot(dir, worktree);
    if (held) return held;
    for (let n = 1; n <= MAX_SLOT; n++) {
      const file = slotFile(dir, n);
      if (existsSync(file)) {
        const owner = readSlot(file)?.worktree;
        if (owner && existsSync(owner)) continue;
        rmSync(file, { force: true });
      }
      const fd = openSync(file, 'wx');
      writeSync(fd, `${JSON.stringify({ worktree, claimedAt: new Date().toISOString() }, null, 2)}\n`);
      closeSync(fd);
      return n;
    }
    throw new Error(`all ${MAX_SLOT} slots in ${dir} are taken`);
  });
}

/**
 * @param {string} dir
 * @param {string} worktree
 */
export function releaseSlot(dir, worktree) {
  return locked(dir, () => {
    const n = findSlot(dir, worktree);
    if (n) rmSync(slotFile(dir, n), { force: true });
    return n;
  });
}
