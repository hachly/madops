// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: MIT

import { writeServerFixture } from '../vitest-plan.mjs';
import { execFileSync, spawnSync } from 'node:child_process';
import { mkdirSync, mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { expect, it } from 'vitest';

const checker = fileURLToPath(new URL('../check.mjs', import.meta.url));

function runCheck(attempted: number | undefined, fails = false) {
  const cwd = mkdtempSync(path.join(tmpdir(), 'mados-check-turbo-'));
  writeServerFixture(cwd);
  try {
    const env = { ...process.env };
    for (const name of Object.keys(env)) if (name.startsWith('GIT_')) delete env[name];
    execFileSync('git', ['init', '--quiet'], { cwd, env });
    mkdirSync(path.join(cwd, 'tests', '.check'), { recursive: true });
    mkdirSync(path.join(cwd, '.turbo', 'runs'), { recursive: true });
    mkdirSync(path.join(cwd, 'node_modules', '.bin'), { recursive: true });
    writeFileSync(path.join(cwd, 'pnpm-workspace.yaml'), 'packages:\n  - tests\n');
    writeFileSync(path.join(cwd, 'tests', 'package.json'), JSON.stringify({ name: '@mados/e2e' }));
    const tasks = [
      { package: '@mados/first', task: 'transit' },
      { package: '@mados/first', task: 'test', command: '<NONEXISTENT>' },
      { package: '@mados/cached', task: 'test', cache: { status: 'HIT' }, execution: { exitCode: 0 } },
      { package: '@mados/e2e', task: 'test', directory: 'tests', logFile: 'test.log', execution: { exitCode: Number(fails) } },
    ];
    const execution = attempted === undefined ? {} : { success: Number(!fails), cached: 1, failed: Number(fails), attempted, exitCode: Number(fails) };
    writeFileSync(path.join(cwd, 'summary.json'), JSON.stringify({ execution, tasks }));
    const assertion = { fullName: 'reads fixture', status: fails ? 'failed' : 'passed', failureMessages: fails ? ['fixture assertion failed'] : [] };
    writeFileSync(path.join(cwd, 'report.json'), JSON.stringify({ testResults: [{ name: path.join(cwd, 'tests', 'fixture.test.ts'), assertionResults: [assertion] }] }));
    writeFileSync(path.join(cwd, 'test.log'), '');
    writeFileSync(path.join(cwd, 'node_modules', '.bin', 'turbo'), [
      '#!/bin/sh',
      'cp summary.json .turbo/runs/fixture.json || exit 2',
      'cp report.json tests/.check/vitest.json || exit 2',
      `exit ${Number(fails)}`,
    ].join('\n'), { mode: 0o755 });
    const run = spawnSync(process.execPath, [checker, '--local', '--server', 'rust', '--all', '--shard', '2/2'], { cwd, env, encoding: 'utf8' });
    const logs = path.join(cwd, '.check', 'logs');
    const [stamp] = readdirSync(logs);
    return { status: run.status, output: run.stdout + run.stderr, summary: readFileSync(path.join(logs, stamp!, 'summary.txt'), 'utf8') };
  } finally {
    rmSync(cwd, { recursive: true, force: true });
  }
}

it('flags an unfinished task set even when Turbo exits zero and all visible tests pass', () => {
  const run = runCheck(3);
  for (const report of [run.output, run.summary]) {
    expect(report).toContain('ERROR env turbo completed 2 of 3 attempted tasks');
    expect(report).toContain('FAIL environment problem');
    expect(report).not.toContain('PASS 0 errors');
  }
  expect(run.status).toBe(3);
});

it.each([2, undefined])('reports a complete pass with cached, transit and unscripted tasks (attempted %s)', (attempted) => {
  const run = runCheck(attempted);
  expect(run.status).toBe(0);
  expect(run.summary).toContain('PASS 0 errors');
  expect(run.summary).toContain('1 tests');
});

it('preserves the real assertion failure and its exit code even when another attempted task is missing', () => {
  const run = runCheck(3, true);
  expect(run.status).toBe(1);
  expect(run.summary).toContain('ERROR e2e test fixture.test.ts reads fixture: fixture assertion failed');
  expect(run.summary).toContain('FAIL 1 error in 1 package');
  expect(run.summary).not.toContain('ERROR env');
});
