// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { execFile } from 'node:child_process';
import { createReadStream, existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, statSync } from 'node:fs';
import { createServer, type Server } from 'node:http';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { promisify } from 'node:util';
import type { Browser, Page } from '@playwright/test';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import { WEB_ROOT } from '../src/web-build.ts';

const SHOTS = fileURLToPath(new URL('../.check/screens/', import.meta.url));
const MINUTE = 60_000;
const SIGN_IN_FILES = 45;
const TYPES: Record<string, string> = { '.js': 'text/javascript', '.mjs': 'text/javascript', '.css': 'text/css', '.html': 'text/html', '.svg': 'image/svg+xml', '.json': 'application/json', '.woff2': 'font/woff2', '.woff': 'font/woff', '.png': 'image/png', '.ico': 'image/x-icon', '.wasm': 'application/wasm' };

interface Attributed {
  getAttribute(name: string): string | null;
}

interface ManifestChunk {
  file: string;
  imports?: string[];
  dynamicImports?: string[];
  isEntry?: boolean;
}

async function build(mode: 'production' | 'test', folder: string): Promise<string> {
  const outDir = path.join(folder, mode);
  const vite = path.join(WEB_ROOT, 'node_modules', 'vite', 'bin', 'vite.js');
  await promisify(execFile)(process.execPath, [vite, 'build', '--mode', mode, '--outDir', outDir, '--emptyOutDir', '--manifest', '--sourcemap', 'false', '--logLevel', 'error'], {
    cwd: WEB_ROOT,
    env: { ...process.env, NODE_ENV: 'production' },
    maxBuffer: 16 * 1024 * 1024,
  });
  return outDir;
}

async function serveStatic(root: string): Promise<{ server: Server; origin: string }> {
  const server = createServer((req, res) => {
    const url = new URL(req.url ?? '/', 'http://static');
    if (url.pathname.startsWith('/api/')) {
      res.writeHead(404, { 'content-type': 'application/json' }).end(JSON.stringify({ error: { code: 'not_found', message: 'No API here.' } }));
      return;
    }
    let file = path.join(root, decodeURIComponent(url.pathname));
    if (!file.startsWith(root) || !existsSync(file) || statSync(file).isDirectory()) file = path.join(root, 'index.html');
    res.writeHead(200, { 'content-type': TYPES[path.extname(file)] ?? 'application/octet-stream' });
    createReadStream(file).pipe(res);
  });
  await new Promise<void>((resolve) => server.listen(0, '127.0.0.1', resolve));
  const address = server.address();
  return { server, origin: `http://127.0.0.1:${typeof address === 'object' && address !== null ? address.port : 0}` };
}

function staticCycles(manifest: Record<string, ManifestChunk>): string[][] {
  const cycles: string[][] = [];
  let index = 0;
  const stack: string[] = [];
  const onStack = new Set<string>();
  const order = new Map<string, number>();
  const low = new Map<string, number>();
  const visit = (key: string) => {
    order.set(key, index);
    low.set(key, index);
    index++;
    stack.push(key);
    onStack.add(key);
    for (const next of manifest[key]?.imports ?? []) {
      if (!order.has(next)) {
        visit(next);
        low.set(key, Math.min(low.get(key) ?? 0, low.get(next) ?? 0));
      } else if (onStack.has(next)) low.set(key, Math.min(low.get(key) ?? 0, order.get(next) ?? 0));
    }
    if (low.get(key) === order.get(key)) {
      const part: string[] = [];
      let top: string | undefined;
      do {
        top = stack.pop();
        if (top === undefined) break;
        onStack.delete(top);
        part.push(top);
      } while (top !== key);
      if (part.length > 1 || (manifest[key]?.imports ?? []).includes(key)) cycles.push(part.map((k) => manifest[k]?.file ?? k));
    }
  };
  for (const key of Object.keys(manifest)) if (!order.has(key)) visit(key);
  return cycles;
}

function watch(page: Page) {
  const errors: string[] = [];
  const scripts = new Set<string>();
  let loads = 0;
  page.on('pageerror', (error) => errors.push(`page error: ${error.message}`));
  page.on('console', (message) => {
    if (message.type() === 'error' && /dynamically imported module|importing a module script failed|before initiali[sz]ation|is not defined|reading 'map'/i.test(message.text())) errors.push(`console: ${message.text()}`);
  });
  page.on('request', (request) => {
    const url = new URL(request.url());
    if (/\.m?js$/.test(url.pathname)) scripts.add(url.pathname);
  });
  page.on('requestfailed', (request) => {
    if (/\.m?js$/.test(new URL(request.url()).pathname)) errors.push(`file failed: ${request.url()} ${request.failure()?.errorText ?? ''}`);
  });
  page.on('load', () => loads++);
  return { errors, scripts, loads: () => loads };
}

async function broken(page: Page): Promise<string | null> {
  if (await page.getByTestId('broken-page').count()) return `broken-page: ${(await page.getByTestId('broken-page').innerText()).replace(/\s+/g, ' ')}`;
  const reloaded = await page.evaluate(() => (globalThis as unknown as { sessionStorage: { getItem(key: string): string | null } }).sessionStorage.getItem('madops.reloaded-for-update'));
  return reloaded === null ? null : 'the app reloaded itself for a part that failed to load';
}

let folder = '';
let browser: Browser;
const servers: Server[] = [];
let production = '';
let testBuild = '';
let productionOrigin = '';
let testOrigin = '';

beforeAll(async () => {
  folder = mkdtempSync(path.join(tmpdir(), 'mados-web-budget-'));
  [production, testBuild] = await Promise.all([build('production', folder), build('test', folder)]);
  const served = await Promise.all([serveStatic(production), serveStatic(testBuild)]);
  servers.push(...served.map((s) => s.server));
  productionOrigin = served[0]?.origin ?? '';
  testOrigin = served[1]?.origin ?? '';
  const { chromium } = await import('@playwright/test');
  const channel = process.env['PLAYWRIGHT_CHANNEL'] ?? (process.platform === 'darwin' ? 'chrome' : undefined);
  browser = await chromium.launch({ headless: true, ...(channel ? { channel } : {}) });
  mkdirSync(SHOTS, { recursive: true });
}, 10 * MINUTE);

afterAll(async () => {
  await browser?.close();
  for (const server of servers) server.close();
  if (folder) rmSync(folder, { recursive: true, force: true });
});

describe('the web build as it ships', () => {
  it('no chunk imports itself back through a cycle of static imports, in the production build or the test build', () => {
    for (const built of [production, testBuild]) {
      const manifest = JSON.parse(readFileSync(path.join(built, '.vite', 'manifest.json'), 'utf8')) as Record<string, ManifestChunk>;
      expect(Object.values(manifest).filter((c) => c.isEntry).length, `${built}: one entry`).toBeGreaterThan(0);
      expect(staticCycles(manifest), `${built}: chunks in a cycle of static imports`).toEqual([]);
    }
  });

  for (const theme of ['light', 'dark'] as const) {
    it(`the sign-in page asks for at most ${SIGN_IN_FILES} JavaScript files, with no page error, for a person who chose the ${theme} theme (a public page shows light)`, async () => {
      const context = await browser.newContext({ viewport: { width: 1280, height: 800 }, colorScheme: theme, locale: 'en-GB' });
      try {
        await context.addInitScript({ content: `window.localStorage.setItem('madops.preferences', JSON.stringify({ theme: '${theme}' }));` });
        const page = await context.newPage();
        const seen = watch(page);
        await page.goto(`${productionOrigin}/sign-in`, { waitUntil: 'networkidle' });
        await expect.poll(() => page.getByRole('heading', { level: 1, name: 'Sign in' }).isVisible(), { timeout: 30_000 }).toBe(true);
        await page.waitForLoadState('networkidle');
        await page.screenshot({ path: path.join(SHOTS, `web-build-budget-sign-in-${theme}.png`), fullPage: true });
        expect(seen.errors).toEqual([]);
        expect(await broken(page)).toBeNull();
        expect(await page.locator('html').getAttribute('class')).toMatch(/\blight\b/);
        expect(seen.scripts.size, `the sign-in page's JavaScript files: ${[...seen.scripts].join(', ')}`).toBeLessThanOrEqual(SIGN_IN_FILES);
      } finally {
        await context.close();
      }
    }, 3 * MINUTE);
  }

  it('every page the menu lists, Settings with each of its sections, and a record page load in the test build, by a navigation in the app and by a load of their address: no page error, no part that fails to load, no reload', async () => {
    const context = await browser.newContext({ viewport: { width: 1440, height: 900 }, locale: 'en-GB' });
    try {
      const page = await context.newPage();
      const seen = watch(page);
      await page.goto(`${testOrigin}/s/preview/home`, { waitUntil: 'networkidle' });
      await page.getByTestId('menu-view-all').click();
      const keys = await page.locator('[data-all-page]').evaluateAll((rows: Attributed[]) => rows.map((row) => row.getAttribute('data-all-page') ?? ''));
      await page.keyboard.press('Escape');
      expect(keys.length, 'View all lists the pages').toBeGreaterThan(40);
      const problems: string[] = [];
      const addresses = new Set<string>();
      for (const key of keys) {
        const before = seen.errors.length;
        if (!(await page.getByTestId('menu-view-all').isVisible())) await page.goto(`${testOrigin}/s/preview/home`, { waitUntil: 'networkidle' });
        await page.getByTestId('menu-view-all').click();
        await page.locator(`[data-all-page="${key}"]`).click();
        await page.waitForLoadState('networkidle');
        const address = new URL(page.url());
        addresses.add(`${address.pathname}${address.search}`);
        const shown = await broken(page);
        if (shown !== null || seen.errors.length > before) problems.push(`${key} (${address.pathname}${address.search}), opened in the app: ${[shown, ...seen.errors.slice(before)].filter(Boolean).join('; ')}`);
      }
      await page.goto(`${testOrigin}/s/preview/settings`, { waitUntil: 'networkidle' });
      const sections = await page.locator('a[href^="/s/preview/settings/"]').evaluateAll((links: Attributed[]) => [...new Set(links.map((a) => a.getAttribute('href') ?? ''))]);
      expect(sections.length, 'Settings lists its sections').toBeGreaterThan(2);
      for (const section of ['/s/preview/settings', ...sections, '/s/preview/contacts/00000000-0000-4000-8000-000000000001']) addresses.add(section);
      for (const address of addresses) {
        const before = seen.errors.length;
        const loadsBefore = seen.loads();
        await page.goto(`${testOrigin}${address}`, { waitUntil: 'networkidle' });
        await page.waitForTimeout(200);
        const shown = await broken(page);
        const reloads = seen.loads() - loadsBefore - 1;
        if (shown !== null || seen.errors.length > before || reloads > 0) problems.push(`${address}, loaded: ${[shown, reloads > 0 ? `${reloads} more loads` : null, ...seen.errors.slice(before)].filter(Boolean).join('; ')}`);
      }
      expect(problems, `${addresses.size} addresses`).toEqual([]);
      expect(addresses.size).toBeGreaterThan(keys.length / 2);
    } finally {
      await context.close();
    }
  }, 15 * MINUTE);
});
