// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { rustServerBinary } from '../../tests/src/rust-server.ts';
import { spawn, type ChildProcess } from 'node:child_process';
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { request } from 'node:http';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { createInterface } from 'node:readline';
import { fileURLToPath } from 'node:url';
import type { AttackChecks } from '../../tests/src/acceptance/attacks.ts';
import type { Harness } from '../../tests/src/boot.ts';
import * as R from '../contracts/records.ts';
import { draft as invoiceDraft } from '../_support/payments.ts';
import { form, preview, project, publish, publishForm } from '../_support/sites.ts';
import { ada, done, rest } from '../_support/steps.ts';

const MARKER = 'mados-web-app-index-7f3a';
const HOOK_BASE = 'https://hooks.mados.test';
const FILE_ORIGIN = 'https://files.mados.localhost';
const NEUTRAL_DOMAIN = 'brand-host.net';
const ROOT = fileURLToPath(new URL('../../', import.meta.url));

export function browse(port: number, url: string, accept = 'text/html,application/xhtml+xml'): Promise<{ status: number; body: string; type: string; headers: Record<string, string> }> {
  const target = new URL(url);
  return new Promise((resolve, reject) => {
    const req = request({ host: '127.0.0.1', port, method: 'GET', path: `${target.pathname}${target.search}`, headers: { host: target.host, accept, 'user-agent': 'Mozilla/5.0 (Macintosh; Intel Mac OS X 14_5) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.5 Safari/605.1.15' } }, (res) => {
      const chunks: Buffer[] = [];
      res.on('data', (c: Buffer) => chunks.push(c));
      res.on('end', () => resolve({ status: res.statusCode ?? 0, body: Buffer.concat(chunks).toString('utf8'), type: String(res.headers['content-type'] ?? ''), headers: Object.fromEntries(Object.entries(res.headers).map(([k, v]) => [k, Array.isArray(v) ? v.join(', ') : String(v ?? '')])) }));
    });
    req.on('error', reject);
    req.setTimeout(20_000, () => req.destroy(new Error(`GET ${url} timed out`)));
    req.end();
  });
}

export async function startServer(h: Harness, webRoot: string): Promise<{ port: number; child: ChildProcess; output: () => string }> {
  let output = '';
  const child = spawn(rustServerBinary(), ['api'], {
    cwd: ROOT,
    env: {
      ...process.env,
      PORT: '0',
      MADOS_ENVIRONMENT: 'local',
      DATABASE_APP_URL: h.database.app,
      DATABASE_MIGRATOR_URL: h.database.migrator,
      MADOS_WEB_ROOT: webRoot,
      MADOS_NEUTRAL_DOMAIN: NEUTRAL_DOMAIN,
      MADOS_HOOK_BASE: HOOK_BASE,
      MADOS_FILE_ORIGIN: FILE_ORIGIN,
      MADOS_FIRST_RUN_AGENCY: '',
      MADOS_FIRST_OPERATOR_EMAIL: '',
    },
    stdio: ['ignore', 'pipe', 'pipe'],
  });
  child.stdout?.on('data', (c: Buffer) => (output += c.toString('utf8')));
  child.stderr?.on('data', (c: Buffer) => (output += c.toString('utf8')));
  let port: number | undefined;
  let startupError: Error | undefined;
  child.once('error', (error) => { startupError = error; });
  const lines = createInterface({ input: child.stdout });
  lines.on('line', (line) => {
    let event: Record<string, unknown> | null;
    try {
      event = JSON.parse(line) as Record<string, unknown> | null;
    } catch {
      return;
    }
    if (event?.['message'] === 'listening' && event['role'] === 'api') {
      const bound = event['port'];
      if (typeof bound === 'number' && Number.isInteger(bound) && bound > 0 && bound <= 65_535) port = bound;
    }
  });
  const until = Date.now() + 120_000;
  try {
    while (Date.now() < until) {
      if (startupError) throw startupError;
      if (child.exitCode !== null || child.signalCode !== null) throw new Error(`the API exited with ${child.exitCode ?? child.signalCode} before it was ready: ${output.slice(-2000)}`);
      if (port !== undefined) {
        try {
          const health = await browse(port, `http://127.0.0.1:${port}/health`, 'application/json');
          if (health.status === 200) return { port, child, output: () => output };
        } catch {
        }
      }
      await new Promise((resolve) => setTimeout(resolve, 100));
    }
    throw new Error(`the API did not answer /health in 2 minutes: ${output.slice(-2000)}`);
  } catch (error) {
    child.kill('SIGTERM');
    throw error;
  } finally {
    lines.close();
    child.stdout.resume();
  }
}

const checks: AttackChecks = {
  "a module's own addresses never get the web app's page, while the app host does": async ({ h, expect }) => {
    const stamp = Date.now().toString(36);
    const site = await publish(h, expect, await project(h, expect, 'website', `Web root ${stamp}`));
    const shown = await preview(h, expect, site);
    const hosted = await publishForm(h, expect, await form(h, expect, `Web root form ${stamp}`, [{ key: 'email', label: 'Email', type: 'email', mapTo: 'contact.email', required: true }]));
    const a = await ada(h, expect);
    const file = await done(expect, rest(h, 'Sam'), R.FileUpload, { recordId: a.id, name: 'notes.txt', contentType: 'text/plain', contentBase64: Buffer.from(`notes ${stamp}`).toString('base64') }, "adding a file to Ada's Contact");
    const fileLink = await done(expect, rest(h, 'Sam'), R.FileLink, { fileId: file.id }, 'a link to the file');
    const invoice = await invoiceDraft(h, expect, a.id);
    const harbor = h.world.brand('Harbor Digital');
    if (!hosted.url) throw new Error(`the published form has no hosted link: ${JSON.stringify(hosted).slice(0, 300)}`);

    const webRoot = mkdtempSync(path.join(tmpdir(), 'mados-web-root-'));
    mkdirSync(path.join(webRoot, 'assets'));
    writeFileSync(path.join(webRoot, 'index.html'), `<!doctype html><html><head><title>${MARKER}</title></head><body><div id="root">${MARKER}</div></body></html>`);
    writeFileSync(path.join(webRoot, 'assets', 'app.js'), `console.log('${MARKER}');`);
    const server = await startServer(h, webRoot);
    try {
      const addresses: [string, string][] = [
        ["the published site's page on its host", site.live.url],
        ['the preview', shown.url],
        ['the hosted form', hosted.url],
        ['the file link', fileLink.url],
        ['the social sign-in callback on the hook host', `${HOOK_BASE}/social/callback/instagram?code=web-root-code&state=web-root-state`],
      ];
      const answered: string[] = [];
      for (const [what, url] of addresses) {
        const got = await browse(server.port, url);
        answered.push(`${what}: ${got.body.includes(MARKER) ? "the web app's page" : `its own (${got.status} ${got.type.split(';')[0]})`}`);
      }
      expect.equal(answered.filter((line) => line.endsWith("the web app's page")), [], `each module's address gets its module's answer, not the web app's page (${answered.join('; ')})`);
      const page = await browse(server.port, site.live.url);
      const own = await h.fetch(site.live.url, { method: 'GET', headers: { accept: 'text/html' } });
      expect.equal(page.status, own.status, `the site's page answers as the harness's own front answers it (${page.body.slice(0, 200)})`);
      expect.ok(page.status === 200 && page.body.includes('<'), `the published site's page is served (${page.status})`);
      const app = await browse(server.port, `https://${harbor.host}/contacts`);
      expect.ok(app.status === 200 && app.body.includes(MARKER), `the Brand's app host still serves the web app for its own pages (${app.status}: ${app.body.slice(0, 200)})`);
      const pay = await browse(server.port, invoice.payUrl);
      expect.ok(pay.status === 200 && pay.body.includes(MARKER), `the invoice's payment page is the web app's page (${pay.status}: ${pay.body.slice(0, 200)})`);
    } finally {
      server.child.kill('SIGTERM');
      rmSync(webRoot, { recursive: true, force: true });
    }
  },
};

export default checks;
