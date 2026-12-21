#!/usr/bin/env node
// @ts-check
// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: MIT

import { spawnSync } from 'node:child_process';
import { copyFileSync, existsSync, mkdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { listPackages, newRunDir, packageOf, repoRoot, stripAnsi, toPosix } from './lib.mjs';
import { machines, wantsRemote, withoutPlaceFlags } from './place.mjs';
import { asTimingLine, caughtSaid, caughtUnhandled, isTimingMiss, readVitestReport } from './report.mjs';
import { buildRustServer, serverOption } from './rust-server.mjs';
import { readWorktreeEnv } from './verify/state.mjs';

const USAGE = 'Usage: pnpm check:one <file>[:<line>] [-t "<name>"] [--server rust] [--remote | --local]';

/**
 * @param {string} line
 * @param {number} code
 * @returns {never}
 */
function stop(line, code) {
  console.log(line);
  process.exit(code);
}

const allArgs = process.argv.slice(2);
const { server, rest: args, problem } = serverOption(withoutPlaceFlags(allArgs));
if (problem) stop(`ERROR env ${problem}. ${USAGE}`, 3);
const target = args[0];
/** @type {string | undefined} */
let name;
const t = args.indexOf('-t');
if (t !== -1) name = args[t + 1];
if (!target || target.startsWith('-') || (t !== -1 && !name) || args.length !== (t === -1 ? 1 : 3)) {
  stop(`ERROR env ${USAGE}`, 3);
}

const m = /^(.*?)(?::(\d+))?$/.exec(target);
const fileArg = m?.[1] ?? target;
const line = m?.[2];

let root = '';
try {
  root = repoRoot(process.cwd());
} catch {
  stop('ERROR env not inside a git checkout', 3);
}
const typedFrom = process.env['INIT_CWD'] ?? process.cwd();
const absFile = path.resolve(typedFrom, fileArg);
if (!existsSync(absFile)) stop(`ERROR env no such file ${fileArg}`, 3);
const relToRoot = toPosix(path.relative(root, absFile));
const remote = wantsRemote(allArgs, process.env, readWorktreeEnv(root), root);
console.log(`SERVER ${server} (${remote ? 'remote' : 'local'}, one)`);
if (remote) {
  const { maybeRemote } = await machines('client');
  await maybeRemote({ root, kind: 'check-one', args: [`${relToRoot}${line ? `:${line}` : ''}`, ...args.slice(1), '--server', server] });
}

const vitest = path.join(root, 'node_modules', '.bin', 'vitest');
if (!existsSync(vitest)) stop('ERROR env dependencies are not installed. Run pnpm install', 3);

const pkg = packageOf(listPackages(root), relToRoot);
if (!pkg) stop(`ERROR env ${fileArg} is not inside a workspace package`, 3);
const pkgDir = path.join(root, pkg.dir);
const relFile = toPosix(path.relative(pkgDir, absFile));

const runDir = newRunDir(root);
mkdirSync(path.join(runDir, pkg.short), { recursive: true });
const runDirRel = `${toPosix(path.relative(root, runDir))}/`;

const reportFile = path.join(pkgDir, '.check', 'vitest.json');
rmSync(reportFile, { force: true });
/** @type {NodeJS.ProcessEnv} */
const env = { ...process.env, NO_COLOR: '1', FORCE_COLOR: '0' };
delete env['CHECK_TEST_PLAN'];
const built = buildRustServer(root, path.join(runDir, 'rust', 'build.log'), env);
if (built?.env) stop(`ERROR env ${built.detail}`, 3);
if (built) stop(`ERROR rust build ${built.detail}\nFAIL 1 error in 1 package (one, the Rust server did not build). Details: ${runDirRel}`, 1);
const vitestArgs = ['run', line ? `${relFile}:${line}` : relFile, ...(name ? ['-t', name] : [])];
const result = spawnSync(vitest, vitestArgs, { cwd: pkgDir, env, encoding: 'utf8', maxBuffer: 64 * 1024 * 1024 });
const log = path.join(runDir, pkg.short, 'test.log');
writeFileSync(log, stripAnsi(`$ vitest ${vitestArgs.join(' ')}\n${result.stdout ?? ''}${result.stderr ?? ''}`));

/** @type {string[]} */
let errors = [];
let files = 0;
let tests = 0;
let recorded;
if (existsSync(reportFile)) {
  copyFileSync(reportFile, path.join(runDir, pkg.short, 'vitest.json'));
  const json = JSON.parse(readFileSync(reportFile, 'utf8'));
  recorded = json.unhandledErrors;
  const report = readVitestReport(json, pkgDir, `${result.stdout ?? ''}${result.stderr ?? ''}`);
  files = report.files;
  tests = report.tests;
  errors = report.failures.map((f) => `ERROR ${pkg.short} test ${f.detail}`);
}
const output = `${result.stdout ?? ''}${result.stderr ?? ''}`;
const said = caughtSaid(output, recorded);
if (result.status !== 0 && !errors.length) {
  errors = [`ERROR ${pkg.short} test failed with exit code ${result.status}${said ? `: ${said}` : ''}. See ${toPosix(path.relative(root, log))}`];
}
if (result.status === 0 && tests === 0) {
  errors = [`ERROR ${pkg.short} test no test matched ${target}${name ? ` -t "${name}"` : ''}`];
}
const timing = errors.filter(isTimingMiss).map(asTimingLine);
errors = errors.filter((e) => !isTimingMiss(e));
if (result.status !== 0 && !errors.length && caughtUnhandled(output, recorded)) {
  errors = [`ERROR ${pkg.short} test failed with exit code ${result.status}: vitest caught an unhandled error besides the timing misses${said ? `: ${said}` : ''}. See ${toPosix(path.relative(root, log))}`];
}

for (const e of [...errors, ...timing]) console.log(e);
const what = `(one, ${pkg.short} ${relFile}${line ? `:${line}` : ''}, ${files} test file${files === 1 ? '' : 's'}, ${tests} test${tests === 1 ? '' : 's'})`;
const timingNote = timing.length ? `; ${timing.length} timing miss${timing.length === 1 ? '' : 'es'} (TIMING: a test over its time budget), reported, not counted as errors` : '';
stop(
  errors.length
    ? `FAIL ${errors.length} error${errors.length === 1 ? '' : 's'} in 1 package ${what}${timingNote}. Details: ${runDirRel}`
    : `PASS 0 errors ${what}${timingNote}. Details: ${runDirRel}`,
  errors.length ? 1 : 0,
);
