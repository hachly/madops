#!/usr/bin/env node
// @ts-check
// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: MIT

import { spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { copyFileSync, existsSync, mkdirSync, readFileSync, readdirSync, rmSync, statSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { checkManifests, loadRules } from './boundaries.mjs';
import { contractProblems, deployedCommit, productionCommit } from './migration-contract.mjs';
import { broadReason, describePlan, planImpacted } from './impacted.mjs';
import { changedFiles, listPackages, newRunDir, packageOf, repoRoot, shortName, stripAnsi, toPosix, tryGit } from './lib.mjs';
import { acquireLock } from './lock.mjs';
import { machines, wantsRemote, withoutPlaceFlags } from './place.mjs';
import { asTimingLine, caughtSaid, caughtUnhandled, isTimingMiss, parseLint, parseTsc, readVitestReport } from './report.mjs';
import { buildRustServer, serverOption } from './rust-server.mjs';
import { defaultSeed, featureIds, planTests, readDurations, shardTests } from './sample.mjs';
import { readWorktreeEnv } from './verify/state.mjs';

const USAGE = 'Usage: pnpm check [--fast] [--all [--no-e2e]] [--force] [--shard <k>/<n>] [--server rust] [--remote | --local], or pnpm check:impacted [--dry-run] [--force] [--server rust] [--remote | --local] (--shard <k>/<n> is for its own shards; --targeted <plan> for the full-suite runner\'s bisects)';
const args = process.argv.slice(2);
const { server, rest: unserved, problem: serverProblem } = serverOption(args);
if (serverProblem) {
  console.log(`ERROR env ${serverProblem}. ${USAGE}`);
  process.exit(3);
}
const shardAt = args.indexOf('--shard');
const shardValue = shardAt === -1 ? undefined : args[shardAt + 1];
const targetedAt = args.indexOf('--targeted');
const targetedValue = targetedAt === -1 ? undefined : args[targetedAt + 1];
const unknown = unserved.filter(
  (a) => !['--fast', '--all', '--no-e2e', '--force', '--remote', '--local', '--shard', '--impacted', '--dry-run', '--targeted'].includes(a) && !(shardAt !== -1 && a === shardValue) && !(targetedAt !== -1 && a === targetedValue),
);
if (unknown.length) {
  console.log(`ERROR env unknown option ${unknown.join(' ')}. ${USAGE}`);
  process.exit(3);
}
const fast = args.includes('--fast');
const all = args.includes('--all');
const noE2e = args.includes('--no-e2e');
if (noE2e && (!all || args.includes('--shard'))) {
  console.log(`ERROR env --no-e2e goes with --all and without --shard. ${USAGE}`);
  process.exit(3);
}
const targeted = targetedAt !== -1;
if (targeted && (!targetedValue || fast || all || shardAt !== -1 || args.includes('--impacted') || args.includes('--dry-run'))) {
  console.log(`ERROR env --targeted takes a plan and goes alone. ${USAGE}`);
  process.exit(3);
}
const impacted = args.includes('--impacted') || targeted;
const dryRun = args.includes('--dry-run');
if ((impacted && (fast || all)) || (dryRun && !impacted) || (dryRun && shardAt !== -1)) {
  console.log(`ERROR env --impacted goes without --fast and --all, and --dry-run only with --impacted and without --shard. ${USAGE}`);
  process.exit(3);
}
/** @type {{ k: number, n: number } | null} */
let shard = null;
if (shardAt !== -1) {
  const m = /^(\d+)\/(\d+)$/.exec(shardValue ?? '');
  const k = Number(m?.[1]);
  const n = Number(m?.[2]);
  if (!m || k < 1 || k > n || !(all || impacted) || fast) {
    console.log(`ERROR env --shard takes k/n with 1 <= k <= n, and goes with --all or --impacted and without --fast. ${USAGE}`);
    process.exit(3);
  }
  shard = { k, n };
}
const whole = !targeted && (shard === null || shard.k === 1);

/** @type {string[]} */
const errors = [];
/** @type {Set<string>} */
const failedPackages = new Set();
/** @type {string[]} */
const envErrors = [];
/** @type {string[]} */
const timingMisses = [];

/**
 * @param {string} pkg
 * @param {string} task
 * @param {string} detail
 */
function fail(pkg, task, detail) {
  errors.push(`ERROR ${pkg} ${task} ${detail}`);
  failedPackages.add(pkg);
}

/** @param {string} detail */
function envProblem(detail) {
  envErrors.push(`ERROR env ${detail}`);
}

/**
 * @param {string} line
 * @returns {never}
 */
function finish(line, code = errors.length ? 1 : 0) {
  for (const e of [...envErrors, ...errors, ...timingMisses]) console.log(e);
  console.log(line);
  process.exit(envErrors.length ? 3 : code);
}

let root = '';
try {
  root = repoRoot(process.cwd());
} catch {
  envProblem('not inside a git checkout');
  finish('FAIL environment problem', 3);
}

/** @returns {Promise<{ base: string, line: string }>} */
async function impactedBase() {
  const asked = process.env['TURBO_SCM_BASE'];
  if (asked) return { base: asked, line: `BASE ${asked} (TURBO_SCM_BASE)` };
  try {
    const sha = await productionCommit();
    if (tryGit(root, ['cat-file', '-e', `${sha}^{commit}`]) !== null) return { base: sha, line: `BASE ${sha.slice(0, 9)}, the commit production runs` };
    return { base: 'main', line: `BASE main: production runs ${sha.slice(0, 9)}, which this checkout does not have (git fetch brings it)` };
  } catch (error) {
    return { base: 'main', line: `BASE main: production's commit could not be read (${error instanceof Error ? error.message : String(error)})` };
  }
}

const remote = wantsRemote(args, process.env, readWorktreeEnv(root), root);
console.log(`SERVER ${server} (${remote ? 'remote' : 'local'}, ${targeted ? 'targeted' : impacted ? 'impacted' : all ? 'all' : fast ? 'fast' : 'affected'}${shard ? `, shard ${shard.k}/${shard.n}` : ''})`);
if (impacted && !shard && !targeted) {
  const { base: from, line } = await impactedBase();
  process.env['TURBO_SCM_BASE'] = from;
  console.log(line);
  const changedNow = changedFiles(root, from);
  if (changedNow === null) {
    console.log(`ERROR env no ${from} commit to compare against. Fetch it or set TURBO_SCM_BASE`);
    process.exit(3);
  }
  const plan = planImpacted({ root, base: from, changed: changedNow, packages: listPackages(root) });
  const shards = existsSync(path.join(root, 'tests/test/invariants')) ? readdirSync(path.join(root, 'tests/test/invariants')).filter((f) => /^shard-\d+\.test\.ts$/.test(f)).length : 0;
  const broad = broadReason(plan, { features: featureIds(root).length, shards });
  if (dryRun) {
    for (const l of describePlan(plan)) console.log(l);
    if (broad) console.log(`BROAD ${broad}: check:impacted runs the full suite instead`);
    process.exit(0);
  }
  if (broad) {
    console.log(`BROAD ${broad}: the full suite runs instead of the impacted plan`);
    if (remote) await (await machines('sharded')).fullSuite({ root, server, why: broad });
    const whole = spawnSync(process.execPath, [path.join(root, 'tools/agent/check.mjs'), '--all', '--local', '--server', server], { cwd: root, stdio: 'inherit' });
    process.exit(whole.status ?? 3);
  }
  if (remote) await (await machines('sharded')).maybeShardedImpacted({ root, server, plan });
}

if (remote && !impacted && !fast && process.env['MADOS_REMOTE_REQUIRED'] !== '1' && /(^|\/)\.claude\/worktrees\//.test(toPosix(root))) {
  console.log("ERROR env a whole check from an agent's worktree is refused on the test machines: run corepack pnpm -s check:impacted --remote for what your change affects, or corepack pnpm -s check:one <file> --remote for one test (--local still runs a whole check here on purpose); the full suite runs after each merge");
  process.exit(3);
}

if (remote) {
  const { maybeRemote } = await machines('client');
  await maybeRemote({ root, kind: 'check', args: [...withoutPlaceFlags(unserved), '--server', server], ...(impacted && !shard && !targeted ? { capMin: Number(process.env['MADOS_IMPACTED_CAP_MIN'] ?? 40) } : {}) });
}

mkdirSync(path.join(root, '.check'), { recursive: true });
const release = await acquireLock(path.join(root, '.check', 'check.lock'), {
  onWait: (pid) => console.log(`WAIT another pnpm check (pid ${pid}) is running in this worktree; this one starts when it ends`),
});
process.on('exit', release);
for (const signal of /** @type {const} */ (['SIGINT', 'SIGTERM', 'SIGHUP'])) {
  process.on(signal, () => {
    release();
    process.exit(128 + (signal === 'SIGINT' ? 2 : signal === 'SIGTERM' ? 15 : 1));
  });
}

const runDir = newRunDir(root, shard ? `-shard${shard.k}of${shard.n}` : '');
const stamp = path.basename(runDir);
const runDirRel = `${toPosix(path.relative(root, runDir))}/`;
const startedAt = Date.now();

const turbo = path.join(root, 'node_modules', '.bin', 'turbo');
if (!existsSync(turbo)) {
  envProblem('dependencies are not installed. Run pnpm install');
  finish(`FAIL environment problem. Details: ${runDirRel}`, 3);
}

const base = process.env['TURBO_SCM_BASE'] || 'main';
const changed = all || targeted ? [] : changedFiles(root, base);
if (changed === null) {
  envProblem(`no ${base} branch to compare against. Fetch it, set TURBO_SCM_BASE, or run pnpm check --all`);
  finish(`FAIL environment problem. Details: ${runDirRel}`, 3);
}

const packages = listPackages(root);

/**
 * @param {string} logName
 * @param {string} command
 * @param {string[]} commandArgs
 * @param {NodeJS.ProcessEnv} [env]
 */
function run(logName, command, commandArgs, env = process.env) {
  const result = spawnSync(command, commandArgs, {
    cwd: root,
    env,
    encoding: 'utf8',
    maxBuffer: 256 * 1024 * 1024,
  });
  const output = stripAnsi(`${result.stdout ?? ''}${result.stderr ?? ''}`);
  const logFile = path.join(runDir, logName);
  mkdirSync(path.dirname(logFile), { recursive: true });
  writeFileSync(logFile, output);
  return { status: result.status ?? (result.error ? 3 : 1), output, log: toPosix(path.relative(root, logFile)) };
}

if (whole) {
  const features = run('features/lint.log', process.execPath, ['tools/feature-lists/validate.cjs']);
  for (const line of features.output.split('\n')) {
    if (line.startsWith('ERROR env ')) envProblem(`features ${line.slice('ERROR env '.length)}`);
    else if (line.startsWith('ERROR ')) fail('features', 'lint', line.slice('ERROR '.length));
  }
  if (features.status !== 0 && !errors.some((e) => e.startsWith('ERROR features ')) && !envErrors.length) {
    fail('features', 'lint', `failed with exit code ${features.status}. See ${features.log}`);
  }

  const design = run('design/contrast.log', process.execPath, ['design/check-contrast.mjs']);
  if (design.status !== 0) {
    const lines = design.output.split('\n');
    const below = lines.filter((l) => /^ {2}(light|dark): /.test(l)).map((l) => l.trim());
    const broken = lines.filter((l) => l.startsWith('Error: ') || l.startsWith("Can't read")).map((l) => l.trim());
    for (const detail of [...below, ...broken]) fail('design', 'contrast', `${detail}. Fix design/tokens.json`);
    if (!below.length && !broken.length) fail('design', 'contrast', `failed with exit code ${design.status}. See ${design.log}`);
  }

  for (const problem of checkManifests(loadRules(), packages)) fail(problem.pkg, 'boundaries', problem.detail);

  const names = run('provenance/names.log', process.execPath, ['tools/provenance/names.mjs']);
  for (const line of names.output.split('\n')) {
    if (line.startsWith('ERROR env ')) envProblem(`provenance ${line.slice('ERROR env '.length)}`);
    else if (line.startsWith('ERROR ')) fail('provenance', 'names', line.slice('ERROR '.length));
  }

  const allowed = new Set(readFileSync(path.join(root, 'tools/markdown-allowlist.txt'), 'utf8').split('\n').map((l) => l.trim()).filter(Boolean));
  const listed = spawnSync('git', ['ls-files', '-co', '--exclude-standard', '-z', '*.md', '*.MD', '*.mdx'], { cwd: root, encoding: 'utf8' });
  if (listed.status !== 0) envProblem('markdown git ls-files failed');
  for (const file of (listed.stdout ?? '').split('\0').filter(Boolean)) {
    if (!allowed.has(file) && existsSync(path.join(root, file))) fail('markdown', 'allowlist', `${file} is not in tools/markdown-allowlist.txt. Put what it says in the code or a test name, or in the root CLAUDE.md if nothing else can show it`);
  }
  const guide = path.join(root, 'CLAUDE.md');
  const guideLines = existsSync(guide) ? readFileSync(guide, 'utf8').split('\n').length : 0;
  if (guideLines > 40) fail('markdown', 'allowlist', `CLAUDE.md has ${guideLines} lines; keep it at 40 or fewer`);

  for (const problem of await contractProblems(root, { deployed: deployedCommit })) fail('migrations', 'contract', `${problem.file}: ${problem.detail}`);
}

/** @type {string[]} */
const targetedTaskDirs = [];

/**
 * @param {string} value
 * @returns {Promise<import('./impacted.mjs').Plan>}
 */
async function targetedImpactedPlan(value) {
  const { decodePlan } = await import('./targeted.mjs');
  /** @type {import('./targeted.mjs').TargetedPlan} */
  let t;
  try {
    t = decodePlan(value);
  } catch (error) {
    envProblem(`--targeted: the plan does not read: ${error instanceof Error ? error.message : String(error)}`);
    finish(`FAIL environment problem. Details: ${runDirRel}`, 3);
  }
  const count = (/** @type {string} */ dir, /** @type {RegExp} */ re) => (existsSync(path.join(root, dir)) ? readdirSync(path.join(root, dir)).filter((f) => re.test(f)).length : 0);
  const known = new Set(packages.map((p) => p.dir));
  for (const [dir, list] of Object.entries(t.tasks)) {
    if (!known.has(dir)) continue;
    targetedTaskDirs.push(dir);
    for (const task of list) if (task === 'typecheck' || task === 'lint') targetedTasks.add(task);
  }
  const why = Object.fromEntries([...t.tools, ...t.features, ...Object.entries(t.tests).flatMap(([dir, fs]) => fs.map((f) => `${dir}/${f}`))].map((id) => [id, 'named by the targeted plan']));
  return {
    changed: [],
    tools: t.tools,
    tables: [],
    features: { direct: t.features, dependents: [], callers: [], samples: [] },
    run: t.features,
    tests: Object.fromEntries(Object.entries(t.tests).filter(([dir]) => known.has(dir))),
    shards: t.tools.length ? Math.min(t.tools.length, count('tests/test/invariants', /^shard-\d+\.test\.ts$/)) : 0,
    parts: t.features.length ? Math.min(t.features.length, count('tests/test/acceptance', /^part-\d+\.test\.ts$/)) : 0,
    notes: [],
    why,
  };
}

/** @type {NodeJS.ProcessEnv} */
const turboEnv = { ...process.env, TURBO_TELEMETRY_DISABLED: '1', TURBO_SCM_BASE: base, NO_COLOR: '1', FORCE_COLOR: '0' };
delete turboEnv['CHECK_TEST_PLAN'];
const onPath = (/** @type {string} */ bin) =>
  (process.env['PATH'] ?? '').split(path.delimiter).some((dir) => dir && existsSync(path.join(dir, bin)));
if (!onPath('pnpm')) {
  if (!onPath('corepack')) {
    envProblem('pnpm is not on PATH and corepack is missing. Install Node 24 with corepack, then run corepack enable');
    finish(`FAIL environment problem. Details: ${runDirRel}`, 3);
  }
  const shimDir = path.join(root, '.check', 'bin');
  mkdirSync(shimDir, { recursive: true });
  writeFileSync(path.join(shimDir, 'pnpm'), '#!/bin/sh\nexec corepack pnpm "$@"\n', { mode: 0o755 });
  turboEnv['PATH'] = `${shimDir}${path.delimiter}${process.env['PATH'] ?? ''}`;
}
const seed = defaultSeed(root);
const lastFailuresFile = path.join(root, '.check', 'last-failures.json');
/** @type {{ selected: number, total: number } | null} */
let sample = null;
/** @type {string[]} */
let impactedPackages = [];
/** @type {Set<string>} */
const targetedTasks = new Set();
if (fast) {
  /** @type {string[]} */
  let lastFailures = [];
  try {
    lastFailures = JSON.parse(readFileSync(lastFailuresFile, 'utf8')).files ?? [];
  } catch {
  }
  const plan = planTests({ root, packages, changed: changed ?? [], lastFailures, seed });
  const body = JSON.stringify({ seed, packages: plan.packages }, null, 2);
  const planFile = path.join(root, '.check', 'plans', `${createHash('sha256').update(body).digest('hex').slice(0, 16)}.json`);
  mkdirSync(path.dirname(planFile), { recursive: true });
  writeFileSync(planFile, body);
  copyFileSync(planFile, path.join(runDir, 'test-plan.json'));
  turboEnv['CHECK_TEST_PLAN'] = planFile;
  sample = { selected: plan.selected, total: plan.total };
} else if (impacted) {
  let plan = targeted ? await targetedImpactedPlan(/** @type {string} */ (targetedValue)) : planImpacted({ root, base, changed: changed ?? [], packages });
  /** @type {{ run: string, shard: number, of: number, features: string[] } | undefined} */
  let impactedShareOf;
  if (shard) {
    const { IMPACTED_SHARES_FILE, impactedShare, planHash } = await import('./shards.mjs');
    console.log(`IMPACTED-PLAN ${planHash(plan)}`);
    try {
      const shares = JSON.parse(readFileSync(path.join(root, IMPACTED_SHARES_FILE), 'utf8'));
      const part = impactedShare(plan, shares, shard.k, featureIds(root));
      plan = part.plan;
      impactedShareOf = part.share;
    } catch (error) {
      envProblem(`impacted shard ${shard.k}/${shard.n}: ${error instanceof Error ? error.message : String(error)}`);
      finish(`FAIL environment problem. Details: ${runDirRel}`, 3);
    }
  }
  for (const line of describePlan(plan)) console.log(line);
  const files = Object.entries(plan.tests).map(([dir, list]) => /** @type {[string, string[]]} */ ([dir, [...list]]));
  /**
   * @param {string} name
   * @param {number} n
   */
  const numbered = (name, n) => Array.from({ length: n }, (_, i) => `${name}-${String(i + 1).padStart(2, '0')}.test.ts`);
  const e2eDir = packages.find((p) => p.name === '@mados/e2e')?.dir;
  if (e2eDir && (plan.shards || plan.parts)) {
    const own = files.find(([dir]) => dir === e2eDir) ?? /** @type {[string, string[]]} */ ([e2eDir, []]);
    if (!files.includes(own)) files.push(own);
    for (const file of [...numbered('test/invariants/shard', plan.shards), ...numbered('test/acceptance/part', plan.parts)]) own[1].push(file);
  }
  const byDir = Object.fromEntries(packages.map((p) => [p.dir, /** @type {string[]} */ ([])]));
  for (const [dir, list] of files) byDir[dir] = list.sort();
  const body = JSON.stringify({ impacted: true, packages: byDir, tools: plan.tools, features: plan.run, ...(impactedShareOf ? { acceptance: impactedShareOf } : {}) }, null, 2);
  const planFile = path.join(root, '.check', 'plans', `${createHash('sha256').update(body).digest('hex').slice(0, 16)}.json`);
  mkdirSync(path.dirname(planFile), { recursive: true });
  writeFileSync(planFile, body);
  copyFileSync(planFile, path.join(runDir, 'test-plan.json'));
  writeFileSync(path.join(runDir, 'impacted-plan.json'), `${JSON.stringify(plan, null, 2)}\n`);
  turboEnv['CHECK_TEST_PLAN'] = planFile;
  const changedDirs = new Set((changed ?? []).map((f) => packageOf(packages, f)?.dir).filter((d) => d !== undefined));
  for (const dir of targetedTaskDirs) changedDirs.add(dir);
  if (e2eDir && (changed ?? []).some((f) => /^(features|acceptance)\//.test(f))) changedDirs.add(e2eDir);
  impactedPackages = packages.filter((p) => changedDirs.has(p.dir) || (byDir[p.dir] ?? []).length > 0).map((p) => p.name);
  sample = { selected: Object.values(byDir).flat().length, total: Object.values(byDir).flat().length };
} else if (shard) {
  const plan = shardTests({ root, packages, shard: shard.k, of: shard.n, durations: readDurations(root) });
  const body = JSON.stringify({ shard: `${shard.k}/${shard.n}`, packages: plan.packages, ...(plan.acceptance ? { acceptance: plan.acceptance } : {}) }, null, 2);
  const planFile = path.join(root, '.check', 'plans', `${createHash('sha256').update(body).digest('hex').slice(0, 16)}.json`);
  mkdirSync(path.dirname(planFile), { recursive: true });
  writeFileSync(planFile, body);
  copyFileSync(planFile, path.join(runDir, 'test-plan.json'));
  turboEnv['CHECK_TEST_PLAN'] = planFile;
  sample = { selected: plan.selected, total: plan.total };
}

for (const p of packages) rmSync(path.join(root, p.dir, '.check', 'vitest.json'), { force: true });
const e2ePackage = packages.find((p) => p.name === '@mados/e2e');
const leftDir = e2ePackage ? path.join(root, e2ePackage.dir, '.check') : '';
if (leftDir && existsSync(leftDir)) for (const f of readdirSync(leftDir)) if (/^impacted-left\.part-\d+\.json$/.test(f)) rmSync(path.join(leftDir, f), { force: true });
if (impacted && !targeted) turboEnv['MADOS_ACCEPTANCE_DEADLINE'] = String(startedAt + Number(process.env['MADOS_IMPACTED_DEADLINE_MIN'] ?? 5) * 60_000);

const runsDir = path.join(root, '.turbo', 'runs');
const turboArgs = ['run', ...(whole ? ['typecheck', 'lint'] : [...targetedTasks].sort()), 'test', '--continue', '--summarize', '--output-logs=errors-only', '--log-order=grouped', '--ui=stream'];
const E2E = '@mados/e2e';
const acceptanceChanged = (changed ?? []).some((file) => /^(features|acceptance)\//.test(file));
if (impacted) for (const name of impactedPackages) turboArgs.push(`--filter=${name}`);
else if (!all && acceptanceChanged && packages.some((p) => p.name === E2E)) turboArgs.push(`--filter=...[${base}]`, `--filter=${E2E}`);
else if (!all) turboArgs.push('--affected');
if (noE2e) turboArgs.push(`--filter=!${E2E}`);
const built = buildRustServer(root, path.join(runDir, 'rust', 'build.log'), turboEnv);
if (built?.env) {
  envProblem(built.detail);
  finish(`FAIL environment problem. Details: ${runDirRel}`, 3);
}
if (built) {
  fail('rust', 'build', built.detail);
  finish(`FAIL 1 error (the Rust server did not build). Details: ${runDirRel}`);
}
turboArgs.push('--env-mode=loose', '--cache=local:');
if (whole) {
  const described = run('tools/descriptions.log', process.execPath, ['tools/agent/descriptions.mjs'], turboEnv);
  const toRewrite = described.output.split('\n').filter((line) => line.startsWith('WARN ')).length;
  if (toRewrite > 0) console.log(`WARN tools descriptions ${toRewrite} long-tail tools' first sentence is over 200 characters or does not read "Use this to…". See ${described.log}`);

  if (e2ePackage) {
    const catalogue = run('tools/catalogue.log', process.execPath, ['tests/src/cli/web-reads.ts', '--check'], turboEnv);
    if (catalogue.status !== 0) fail('web', 'catalogue', `check failed. Run pnpm web:reads. See ${catalogue.log}`);
  }
}
const turboRun = impacted && impactedPackages.length === 0 ? { status: 0, output: '', log: '' } : run('turbo.log', turbo, turboArgs, turboEnv);

/** @type {any} */
let summary = null;
if (existsSync(runsDir)) {
  const newest = readdirSync(runsDir)
    .filter((f) => f.endsWith('.json'))
    .map((f) => path.join(runsDir, f))
    .filter((f) => statSync(f).mtimeMs >= startedAt)
    .sort((a, b) => statSync(b).mtimeMs - statSync(a).mtimeMs)[0];
  if (newest) summary = JSON.parse(readFileSync(newest, 'utf8'));
}

let testFiles = 0;
let tests = 0;
/** @type {Set<string>} */
const checkedPackages = new Set();
/** @type {string[]} */
const failedTestFiles = [];

if (!summary) {
  if (turboRun.status !== 0) envProblem(`turbo failed before it ran any task. See ${turboRun.log}`);
} else {
  for (const task of summary.tasks ?? []) {
    if (task.task === 'transit') continue;
    const pkg = shortName(String(task.package));
    const dir = path.join(root, String(task.directory ?? ''));
    const exitCode = task.execution?.exitCode;
    if (exitCode === undefined || exitCode === null) continue;
    checkedPackages.add(pkg);

    let logCopy = '';
    if (task.logFile && existsSync(path.join(root, task.logFile))) {
      const target = path.join(runDir, pkg, `${task.task}.log`);
      mkdirSync(path.dirname(target), { recursive: true });
      copyFileSync(path.join(root, task.logFile), target);
      logCopy = toPosix(path.relative(root, target));
    }
    const log = logCopy ? readFileSync(path.join(root, logCopy), 'utf8') : '';

    /** @type {string[]} */
    let details = [];
    let recorded;
    if (task.task === 'test') {
      const reportFile = path.join(dir, '.check', 'vitest.json');
      if (existsSync(reportFile)) {
        const json = JSON.parse(readFileSync(reportFile, 'utf8'));
        recorded = json.unhandledErrors;
        const report = readVitestReport(json, dir, log);
        copyFileSync(reportFile, path.join(runDir, pkg, 'vitest.json'));
        testFiles += report.files;
        tests += report.tests;
        details = report.failures.map((f) => f.detail);
        for (const f of report.failures) failedTestFiles.push(toPosix(path.relative(root, path.join(dir, f.file))));
      }
    } else if (exitCode !== 0 && task.task === 'typecheck') {
      const all = parseTsc(log);
      const own = all.filter((d) => !d.startsWith('../'));
      details = own.length ? own : all;
    } else if (exitCode !== 0 && task.task === 'lint') {
      details = parseLint(log);
    }
    const said = task.task === 'test' ? caughtSaid(log, recorded) : '';
    if (exitCode !== 0 && !details.length) details = [`failed with exit code ${exitCode}${said ? `: ${said}` : ''}. See ${logCopy || turboRun.log}`];
    const timing = task.task === 'test' ? details.filter((d) => isTimingMiss(`ERROR ${pkg} test ${d}`)) : [];
    for (const d of timing) timingMisses.push(asTimingLine(`ERROR ${pkg} test ${d}`));
    for (const d of details) if (!timing.includes(d)) fail(pkg, String(task.task), d);
    if (exitCode !== 0 && timing.length > 0 && timing.length === details.length && caughtUnhandled(log, recorded)) {
      fail(pkg, 'test', `failed with exit code ${exitCode}: vitest caught an unhandled error besides the timing misses${said ? `: ${said}` : ''}. See ${logCopy || turboRun.log}`);
    }
  }
  const { attempted, success, cached, failed } = summary.execution ?? {};
  const completed = success + cached + failed;
  if (completed < attempted && errors.length === 0) {
    envProblem(`turbo completed ${completed} of ${attempted} attempted tasks. See ${turboRun.log}`);
  } else if (turboRun.status !== 0 && !errors.some((e) => !/^ERROR (features|design) /.test(e)) && timingMisses.length === 0) {
    envProblem(`turbo exited with ${turboRun.status} but no task failed. See ${turboRun.log}`);
  }
}

if (summary) {
  /** @type {Record<string, number>} */
  const times = {};
  for (const task of summary.tasks ?? []) {
    const { startTime, endTime } = task.execution ?? {};
    if (task.task !== 'transit' && typeof startTime === 'number' && typeof endTime === 'number') times[`${shortName(String(task.package))}#${task.task}`] = endTime - startTime;
  }
  writeFileSync(path.join(runDir, 'task-times.json'), `${JSON.stringify(times, null, 2)}\n`);
}

mkdirSync(path.dirname(lastFailuresFile), { recursive: true });
writeFileSync(lastFailuresFile, JSON.stringify({ run: stamp, files: [...new Set(failedTestFiles)].sort() }, null, 2));

const scope = all ? (noE2e ? 'all packages but the end-to-end one' : 'all packages') : `${checkedPackages.size} ${targeted ? 'targeted' : impacted ? 'impacted' : 'affected'} of ${packages.length} packages`;
const testPart =
  sample && !impacted
    ? `${shard ? `shard ${shard.k}/${shard.n}` : `seed ${seed}`}, ${testFiles} of ${sample.total} test files, ${tests} tests`
    : `${testFiles} test files, ${tests} tests`;
const what = `(${targeted ? 'targeted' : impacted ? 'impacted' : fast ? 'fast' : 'full'}, ${scope}, ${testPart})`;
const head = tryGit(root, ['rev-parse', '--short', 'HEAD']) ?? 'unknown';
/** @type {string[]} */
const leftFeatures = [];
if (leftDir && existsSync(leftDir)) {
  for (const f of readdirSync(leftDir).filter((name) => /^impacted-left\.part-\d+\.json$/.test(name))) {
    try {
      leftFeatures.push(...(JSON.parse(readFileSync(path.join(leftDir, f), 'utf8')).features ?? []));
    } catch {
    }
  }
}
leftFeatures.sort();
if (leftFeatures.length) console.log(`IMPACTED-LEFT features (${leftFeatures.length}), past the time limit, for the full-suite run: ${leftFeatures.join(' ')}`);
const leftNote = leftFeatures.length ? `; ${leftFeatures.length} feature${leftFeatures.length === 1 ? '' : 's'} left to the full-suite run past the time limit` : '';
const timingNote = timingMisses.length ? `; ${timingMisses.length} timing miss${timingMisses.length === 1 ? '' : 'es'} (TIMING: a test over its time budget), reported, not counted as errors` : '';
const notes = `${leftNote}${timingNote}`;
const result = envErrors.length
  ? `FAIL environment problem ${what}${notes}. Details: ${runDirRel}`
  : errors.length
    ? `FAIL ${errors.length} error${errors.length === 1 ? '' : 's'} in ${failedPackages.size} package${failedPackages.size === 1 ? '' : 's'} ${what}${notes}. Details: ${runDirRel}`
    : `PASS 0 errors ${what}${notes}. Details: ${runDirRel}`;
writeFileSync(path.join(runDir, 'summary.txt'), `${[`commit ${head}, base ${base}, server ${server}`, ...envErrors, ...errors, ...timingMisses, result].join('\n')}\n`);
finish(result);
