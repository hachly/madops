// @ts-check
// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: MIT

import { execFileSync } from 'node:child_process';
import { existsSync, mkdirSync, readFileSync, readdirSync } from 'node:fs';
import path from 'node:path';

/**
 * @typedef {object} WorkspacePackage
 * @property {string} dir
 * @property {string} name
 * @property {string} short
 * @property {Record<string, any>} manifest
 */

/** @param {string} p */
export const toPosix = (p) => p.split(path.sep).join('/');

/** @param {string} text */
export const oneLine = (text) => text.replace(/\s+/g, ' ').trim();

const ANSI = new RegExp(`${String.fromCharCode(27)}\\[[0-9;?]*[A-Za-z]`, 'g');

/** @param {string} text */
export const stripAnsi = (text) => text.replace(ANSI, '');

/**
 * @param {string} cwd
 * @param {string[]} args
 */
export function git(cwd, args) {
  return execFileSync('git', args, { cwd, encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'] }).trim();
}

/**
 * @param {string} cwd
 * @param {string[]} args
 */
export function tryGit(cwd, args) {
  try {
    return git(cwd, args);
  } catch {
    return null;
  }
}

/** @param {string} cwd */
export const repoRoot = (cwd) => git(cwd, ['rev-parse', '--show-toplevel']);

/** @param {string} cwd */
export function mainCheckout(cwd) {
  const commonDir = path.resolve(cwd, git(cwd, ['rev-parse', '--git-common-dir']));
  return { root: path.resolve(commonDir, '..'), commonDir };
}

/** @param {string} name */
export const shortName = (name) => name.replace(/^@mados\//, '');

/** @param {string} glob */
export function globToRegExp(glob) {
  let re = '';
  for (let i = 0; i < glob.length; i++) {
    const c = /** @type {string} */ (glob[i]);
    if (c === '*' && glob[i + 1] === '*') {
      if (glob[i + 2] === '/') {
        re += '(?:.*/)?';
        i += 2;
      } else {
        re += '.*';
        i += 1;
      }
    } else if (c === '*') re += '[^/]*';
    else if (c === '?') re += '[^/]';
    else re += c.replace(/[.+^${}()|[\]\\]/g, '\\$&');
  }
  return new RegExp(`^${re}$`);
}

/** @param {string} root */
export function workspaceGlobs(root) {
  const text = readFileSync(path.join(root, 'pnpm-workspace.yaml'), 'utf8');
  /** @type {string[]} */
  const globs = [];
  let inPackages = false;
  for (const line of text.split('\n')) {
    if (/^packages:\s*$/.test(line)) {
      inPackages = true;
      continue;
    }
    if (!inPackages) continue;
    const item = /^\s+-\s+["']?([^"'#\s]+)["']?\s*(#.*)?$/.exec(line);
    if (item?.[1]) globs.push(item[1]);
    else if (/^\S/.test(line)) inPackages = false;
  }
  return globs;
}

/**
 * @param {string} root
 * @returns {WorkspacePackage[]}
 */
export function listPackages(root) {
  /** @type {Set<string>} */
  const dirs = new Set();
  for (const glob of workspaceGlobs(root)) {
    if (glob.endsWith('/*')) {
      const parent = glob.slice(0, -2);
      const abs = path.join(root, parent);
      if (!existsSync(abs)) continue;
      for (const entry of readdirSync(abs, { withFileTypes: true })) {
        if (entry.isDirectory()) dirs.add(`${parent}/${entry.name}`);
      }
    } else {
      dirs.add(glob.replace(/\/$/, ''));
    }
  }
  /** @type {WorkspacePackage[]} */
  const packages = [];
  for (const dir of [...dirs].sort()) {
    const file = path.join(root, dir, 'package.json');
    if (!existsSync(file)) continue;
    const manifest = JSON.parse(readFileSync(file, 'utf8'));
    packages.push({ dir, name: manifest.name, short: shortName(manifest.name), manifest });
  }
  return packages;
}

/**
 * @param {WorkspacePackage[]} packages
 * @param {string} relPath
 */
export function packageOf(packages, relPath) {
  return packages
    .filter((p) => relPath === p.dir || relPath.startsWith(`${p.dir}/`))
    .sort((a, b) => b.dir.length - a.dir.length)[0];
}

/**
 * @param {string} root
 * @param {string} dir
 * @param {string} sha
 */
export function checkoutDetached(root, dir, sha) {
  const known = git(root, ['worktree', 'list', '--porcelain']).split('\n').includes(`worktree ${dir}`);
  if (known && tryGit(dir, ['rev-parse', '--git-dir']) !== null) {
    tryGit(dir, ['rebase', '--abort']);
    git(dir, ['checkout', '--quiet', '--force', '--detach', sha]);
    git(dir, ['clean', '-fdq']);
    return;
  }
  tryGit(root, ['worktree', 'prune']);
  git(root, ['worktree', 'add', '--quiet', '--detach', dir, sha]);
}

export function runStamp(date = new Date()) {
  return date.toISOString().replace(/[-:]/g, '').replace('T', '-').slice(0, 15);
}

/**
 * @param {string} root
 * @param {string} [suffix]
 */
export function newRunDir(root, suffix = '') {
  const stamp = `${runStamp()}${suffix}`;
  const logs = path.join(root, '.check', 'logs');
  mkdirSync(logs, { recursive: true });
  for (let i = 1; ; i++) {
    const dir = path.join(logs, i === 1 ? stamp : `${stamp}-${i}`);
    try {
      mkdirSync(dir);
      return dir;
    } catch (err) {
      if (/** @type {NodeJS.ErrnoException} */ (err).code !== 'EEXIST' || i > 1000) throw err;
    }
  }
}

/**
 * @param {string} root
 * @param {string} base
 */
export function changedFiles(root, base) {
  const mergeBase = tryGit(root, ['merge-base', 'HEAD', base]);
  if (!mergeBase) return null;
  const tracked = git(root, ['diff', '--name-only', '--no-renames', mergeBase]);
  const untracked = git(root, ['ls-files', '--others', '--exclude-standard']);
  return [...new Set([...tracked.split('\n'), ...untracked.split('\n')].filter(Boolean))].sort();
}
