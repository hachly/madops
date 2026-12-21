// @ts-check
// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: MIT

import { execFileSync } from 'node:child_process';
import { existsSync, readdirSync, readFileSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

export const CONTRACT_SINCE = '599419a019b01c98d96363634141d0233d6ce450';
export const DEPLOYED_HEALTHS = process.env['MADOS_DEPLOYED_HEALTH'] ? [process.env['MADOS_DEPLOYED_HEALTH']] : healthsOf('staging');
export const DEPLOYED_HEALTH = DEPLOYED_HEALTHS.join(' or ') || 'nowhere (no infra/deploy/staging.env; set MADOS_DEPLOYED_HEALTH)';
const PRODUCTION_HEALTHS = process.env['MADOS_PRODUCTION_HEALTH'] ? [process.env['MADOS_PRODUCTION_HEALTH']] : healthsOf('production');

/**
 * @param {'staging' | 'production'} environment
 * @returns {string[]}
 */
function healthsOf(environment) {
  const file = path.resolve(path.dirname(fileURLToPath(import.meta.url)), `../../infra/deploy/${environment}.env`);
  if (!existsSync(file)) return [];
  /** @type {Record<string, string>} */
  const env = {};
  for (const line of readFileSync(file, 'utf8').split('\n')) {
    const match = /^([A-Z_]+)=(.*)$/.exec(line.trim());
    if (match) env[match[1] ?? ''] = match[2] ?? '';
  }
  const healths = [];
  if (env['EDGE_HEALTH_URL']) healths.push(env['EDGE_HEALTH_URL']);
  if (env['SERVICE_API'] && env['PREVIEW_PROJECT_NUMBER'] && env['GCP_REGION']) healths.push(`https://${env['SERVICE_API']}-${env['PREVIEW_PROJECT_NUMBER']}.${env['GCP_REGION']}.run.app/health`);
  return healths;
}

const CONTRACTS = [
  { re: /\bDROP\s+(?:MATERIALIZED\s+)?(?:TABLE|VIEW|FUNCTION|TYPE|PROCEDURE)\b/i, what: 'drops a table, view, function or type' },
  { re: /\bDROP\s+COLUMN\b/i, what: 'drops a column' },
  { re: /\bRENAME\s+(?:COLUMN\s+)?(?:"[^"]+"|\w+)\s+TO\b|\bRENAME\s+TO\b/i, what: 'renames' },
  { re: /\bALTER\s+COLUMN\s+(?:"[^"]+"|\w+)\s+(?:SET\s+NOT\s+NULL|(?:SET\s+DATA\s+)?TYPE)\b/i, what: 'sets NOT NULL or changes a column type' },
  { re: /\bADD\s+(?:CONSTRAINT\s+(?:"[^"]+"|\w+)\s+)?(?:CHECK|UNIQUE|FOREIGN\s+KEY|EXCLUDE)\b/i, what: 'adds a constraint to an existing table' },
];

/** @param {string} sql */
function code(sql) {
  return sql
    .replace(/\$([A-Za-z_]*)\$[\s\S]*?\$\1\$/g, ' ')
    .replace(/\/\*[\s\S]*?\*\//g, ' ')
    .replace(/--[^\n]*/g, ' ')
    .replace(/'(?:[^']|'')*'/g, "''");
}

/** @param {string} sql */
function madeHere(sql) {
  return new Set([...sql.matchAll(/\bCREATE\s+(?:UNLOGGED\s+)?TABLE\s+(?:IF\s+NOT\s+EXISTS\s+)?((?:"?\w+"?\.)?"?\w+"?)/gi)].map((m) => (m[1] ?? '').replace(/"/g, '').toLowerCase()));
}

/**
 * @param {string} sql
 * @returns {string[]}
 */
export function contractsIn(sql) {
  const body = code(sql);
  const made = madeHere(body);
  /** @type {Set<string>} */
  const found = new Set();
  for (const statement of body.split(';')) {
    for (const { re, what } of CONTRACTS) {
      if (!re.test(statement)) continue;
      if (what.startsWith('adds a constraint')) {
        if (/\bCREATE\s+(?:UNLOGGED\s+)?TABLE\b/i.test(statement)) continue;
        const table = /\bALTER\s+TABLE\s+(?:ONLY\s+)?(?:IF\s+EXISTS\s+)?((?:"?\w+"?\.)?"?\w+"?)/i.exec(statement)?.[1]?.replace(/"/g, '').toLowerCase();
        if (table !== undefined && made.has(table)) continue;
      }
      found.add(what);
    }
  }
  return [...found];
}

/** @param {string} sql */
export function markersIn(sql) {
  /** @type {({ none: string } | { commit: string })[]} */
  const out = [];
  for (const m of sql.matchAll(/^\s*--\s*contract:\s*(.+)$/gim)) {
    const said = (m[1] ?? '').trim();
    if (/^none\b/i.test(said)) out.push({ none: said.replace(/^none\s*[:,-]?\s*/i, '') });
    else out.push({ commit: said.split(/\s+/)[0] ?? '' });
  }
  return out;
}

/** @param {string} root */
function migrationFiles(root) {
  /** @type {string[]} */
  const out = [];
  /**
   * @param {string} dir
   * @param {number} depth
   */
  const walk = (dir, depth) => {
    for (const entry of readdirSync(path.join(root, dir), { withFileTypes: true })) {
      if (!entry.isDirectory() || entry.name === 'node_modules' || entry.name.startsWith('.')) continue;
      const sub = `${dir}/${entry.name}`;
      if (entry.name === 'migrations') {
        for (const file of readdirSync(path.join(root, sub))) if (file.endsWith('.sql')) out.push(`${sub}/${file}`);
      } else if (depth < 2) walk(sub, depth + 1);
    }
  };
  if (existsSync(path.join(root, 'packages'))) walk('packages', 0);
  return out.sort();
}

/**
 * @param {string} root
 * @param {string[]} args
 */
const git = (root, args) => execFileSync('git', args, { cwd: root, encoding: 'utf8', stdio: ['ignore', 'pipe', 'ignore'] });

/**
 * @param {string} root
 * @returns {{ commits: string[], shallow: boolean }}
 */
function checkedBefore(root) {
  try {
    git(root, ['cat-file', '-e', `${CONTRACT_SINCE}^{commit}`]);
    return { commits: [CONTRACT_SINCE], shallow: false };
  } catch {
  }
  try {
    if (git(root, ['rev-parse', '--is-shallow-repository']).trim() !== 'false') return { commits: [], shallow: true };
    return { commits: git(root, ['rev-list', '--max-parents=0', 'HEAD']).split('\n').filter(Boolean), shallow: false };
  } catch {
    return { commits: [], shallow: false };
  }
}

/**
 * @param {string} root
 * @param {{ deployed: () => Promise<string> }} options
 * @returns {Promise<{ file: string, detail: string }[]>}
 */
export async function contractProblems(root, options) {
  /** @type {Set<string>} */
  let before;
  /** @type {Set<string>} */
  let blobs;
  const since = checkedBefore(root);
  const missing = `CONTRACT_SINCE ${CONTRACT_SINCE} is not a commit of this repository${since.shallow ? ' (this clone is shallow: fetch its history, git fetch --unshallow)' : ''}`;
  try {
    if (since.commits.length === 0) throw new Error(missing);
    const tree = since.commits.flatMap((commit) => git(root, ['ls-tree', '-r', commit, '--', 'packages']).split('\n').filter(Boolean));
    before = new Set(tree.map((line) => line.slice(line.indexOf('\t') + 1)));
    blobs = new Set(tree.map((line) => line.split(/\s+/)[2] ?? ''));
  } catch {
    return [{ file: 'tools/agent/migration-contract.mjs', detail: missing }];
  }
  /** @type {string | null} */
  let deployed = null;
  const problems = [];
  for (const file of migrationFiles(root).filter((f) => !before.has(f))) {
    if (blobs.has(git(root, ['hash-object', file]).trim())) continue;
    const sql = readFileSync(path.join(root, file), 'utf8');
    const contracts = contractsIn(sql);
    if (contracts.length === 0) continue;
    const markers = markersIn(sql);
    const why = `it ${contracts.join(', ')}, which the release still running during a deploy may use`;
    if (markers.length === 0) {
      problems.push({ file, detail: `${why}: land it once the code that stopped using it is deployed, and name that commit (-- contract: <commit>), or say why no deployed release uses it (-- contract: none <why>). See tools/agent/migration-contract.mjs` });
      continue;
    }
    for (const marker of markers) {
      if ('none' in marker) {
        if (marker.none.split(/\s+/).filter(Boolean).length < 3) problems.push({ file, detail: `"-- contract: none" needs why, in a few words: what makes it safe while the release before still runs` });
        continue;
      }
      const commit = marker.commit;
      try {
        git(root, ['cat-file', '-e', `${commit}^{commit}`]);
      } catch {
        problems.push({ file, detail: `-- contract: ${commit} names no commit of this repository` });
        continue;
      }
      try {
        deployed ??= await options.deployed();
      } catch (error) {
        problems.push({ file, detail: `could not read the deployed commit from ${DEPLOYED_HEALTH} to check -- contract: ${commit}: ${error instanceof Error ? error.message : String(error)}` });
        continue;
      }
      try {
        git(root, ['merge-base', '--is-ancestor', commit, deployed]);
      } catch {
        problems.push({ file, detail: `-- contract: ${commit} is not deployed yet (staging runs ${deployed.slice(0, 12)}): merge this migration after a deploy that includes it` });
      }
    }
  }
  return problems;
}

export async function deployedCommit(healths = DEPLOYED_HEALTHS, timeoutMs = 10_000) {
  /** @type {string[]} */
  const failed = [];
  for (const url of healths) {
    try {
      const answer = await fetch(url, { signal: AbortSignal.timeout(timeoutMs) });
      if (!answer.ok) throw new Error(`HTTP ${answer.status}`);
      const body = /** @type {{ version?: unknown }} */ (await answer.json());
      if (typeof body.version !== 'string' || !/^[0-9a-f]{7,40}$/.test(body.version)) throw new Error('its answer names no commit (version)');
      return body.version;
    } catch (error) {
      failed.push(`${url}: ${error instanceof Error ? error.message : String(error)}`);
    }
  }
  throw new Error(failed.join('; ') || 'no health address is configured');
}

export const productionCommit = () => deployedCommit(PRODUCTION_HEALTHS, 5_000);
