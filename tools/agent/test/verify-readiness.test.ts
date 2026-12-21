// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: MIT

import { writeServerFixture } from '../vitest-plan.mjs';
import { execFileSync, spawn } from 'node:child_process';
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { createServer } from 'node:http';
import type { AddressInfo } from 'node:net';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { expect, it } from 'vitest';

const script = path.resolve(import.meta.dirname, '../verify/up.mjs');
const gitEnv = Object.fromEntries(Object.entries(process.env).filter(([key]) => !key.startsWith('GIT_')));

async function fixture(apiSource: string) {
  const root = mkdtempSync(path.join(tmpdir(), 'verify-readiness-'));
  writeServerFixture(root);
  writeFileSync(path.join(root, 'package.json'), JSON.stringify({ type: 'commonjs' }));
  execFileSync('git', ['init', '-q'], { cwd: root, env: gitEnv });
  const web = createServer((_req, res) => res.end('test app'));
  await new Promise<void>(resolve => web.listen(0, '127.0.0.1', resolve));
  const port = (web.address() as AddressInfo).port;
  writeFileSync(path.join(root, '.env.worktree'), 'DATABASE_URL=postgres://localhost/test\nPORT_API=1\nPORT_FAKES=2\nPORT_WEB=' + port);
  mkdirSync(path.join(root, 'tests/src/cli'), { recursive: true });
  const webBin = path.join(root, 'apps/web/node_modules/vite/bin');
  mkdirSync(webBin, { recursive: true });
  writeFileSync(path.join(webBin, 'vite.js'), "require('node:fs').writeFileSync('../../web.pid', String(process.pid)); setInterval(() => {}, 1000);");
  writeFileSync(path.join(root, 'tests/src/cli/up.ts'), [
    "const fs = require('node:fs');",
    "fs.writeFileSync('api.pid', String(process.pid));",
    "process.on('SIGINT', () => { fs.writeFileSync('api.stopped', 'graceful'); process.exit(0); });",
    apiSource,
  ].join('\n'));
  const child = spawn(process.execPath, [script, '--server', 'rust'], { cwd: root, env: gitEnv, stdio: ['ignore', 'pipe', 'pipe'] });
  let stdout = '';
  let stderr = '';
  child.stdout.on('data', chunk => { stdout += String(chunk); });
  child.stderr.on('data', chunk => { stderr += String(chunk); });
  const exit = new Promise<number | null>(resolve => child.once('exit', code => resolve(code)));
  return {
    root, child, exit, stdout: () => stdout, stderr: () => stderr,
    async close() {
      if (child.exitCode === null && child.signalCode === null) child.kill('SIGTERM');
      await exit;
      for (const file of ['api.pid', 'web.pid']) {
        const p = path.join(root, file);
        if (existsSync(p)) {
          try { process.kill(Number(readFileSync(p, 'utf8')), 'SIGTERM'); } catch (error) {
            if ((error as NodeJS.ErrnoException).code !== 'ESRCH') throw error;
          }
        }
      }
      await new Promise<void>((resolve, reject) => web.close(error => error ? reject(error) : resolve()));
      rmSync(root, { recursive: true, force: true });
    },
  };
}

it('waits for a complete API announcement and preserves a host name split within its UTF-8 bytes', async () => {
  const api = await fixture(`
    const announcement = {up:true,api:'http://localhost:1',fakes:'http://localhost:2',database:'sample',hosts:{'Café':'example.test'},tools:['plans.list']};
    const bytes=Buffer.from(JSON.stringify(announcement)+'\\n');
    const split=bytes.indexOf(Buffer.from('é'))+1;
    process.stdout.write('Preparing local data\\n');
    process.stdout.write(bytes.subarray(0,split));
    const timer=setInterval(() => {
      if (!fs.existsSync('continue')) return;
      clearInterval(timer);
      process.stdout.write(bytes.subarray(split));
      setInterval(() => {},1000);
    },10);
  `);
  try {
    const log = path.join(api.root, '.verify/up.log');
    await expect.poll(() => api.child.exitCode !== null || (existsSync(log) && readFileSync(log, 'utf8').includes('"up":true')), { timeout: 5000 }).toBe(true);
    expect(api.child.exitCode, api.stderr()).toBeNull();
    expect(existsSync(path.join(api.root, '.verify/up.json'))).toBe(false);
    writeFileSync(path.join(api.root, 'continue'), '');
    await expect.poll(() => api.stdout().includes('"up":true') || api.child.exitCode !== null, { timeout: 5000 }).toBe(true);
    const line = api.stdout().trim();
    expect(line, api.stderr()).toContain('"up":true');
    const state = JSON.parse(readFileSync(path.join(api.root, '.verify/up.json'), 'utf8')) as Record<string, unknown>;
    expect(JSON.parse(line)).toMatchObject({ up: true, hosts: { 'Café': 'example.test' }, database: 'sample', tools: ['plans.list'] });
    expect(JSON.parse(line)).toMatchObject(state);
    api.child.kill('SIGTERM');
    expect(await api.exit).toBe(0);
    expect(existsSync(path.join(api.root, 'api.stopped'))).toBe(true);
    expect(existsSync(path.join(api.root, '.verify/up.json'))).toBe(false);
  } finally { await api.close(); }
}, 15_000);

it('reports an API that exits before readiness without starting the web app', async () => {
  const api = await fixture("console.log('Preparing local data'); process.exit(7);");
  try {
    expect(await api.exit).toBe(3);
    expect(api.stdout()).toContain('api stopped (exit 7)');
    expect(existsSync(path.join(api.root, 'web.pid'))).toBe(false);
    expect(existsSync(path.join(api.root, '.verify/up.json'))).toBe(false);
  } finally { await api.close(); }
});

it.each([
  ['malformed JSON', '{"up":true,"database":"private-example",}\n'],
  ['truncated JSON at EOF', '{"up":true,"database":"private-example'],
  ['an incomplete opening key at EOF', '{"u'],
  ['valid JSON without its final newline', '{"up":true,"database":"private-example"}'],
])('gracefully stops its API on %s without publishing partial configuration', async (_name, output) => {
  const api = await fixture('process.stdout.end(' + JSON.stringify(output) + '); setInterval(() => {}, 1000);');
  try {
    await expect.poll(() => api.child.exitCode, { timeout: 3000 }).toBe(3);
    expect(api.stdout()).toMatch(/ERROR env .*readiness/i);
    expect(api.stdout() + api.stderr()).not.toContain('private-example');
    expect(existsSync(path.join(api.root, 'api.stopped'))).toBe(true);
    expect(existsSync(path.join(api.root, 'web.pid'))).toBe(false);
    expect(existsSync(path.join(api.root, '.verify/up.json'))).toBe(false);
  } finally { await api.close(); }
}, 12_000);
