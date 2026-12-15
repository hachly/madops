// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { mkdirSync, readdirSync, statSync } from 'node:fs';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { afterAll, beforeAll, expect, it } from 'vitest';
import { boot, type Harness } from '../src/index.ts';
import { OWNER } from './attack-account.ts';

let h: Harness;

function shotDir(): string {
  const logs = fileURLToPath(new URL('../../.check/logs/', import.meta.url));
  let newest = '';
  let at = 0;
  try {
    for (const name of readdirSync(logs)) {
      const s = statSync(join(logs, name));
      if (s.isDirectory() && s.mtimeMs > at) {
        at = s.mtimeMs;
        newest = name;
      }
    }
  } catch {
  }
  const dir = join(logs, newest, 'settings-card-phone');
  mkdirSync(dir, { recursive: true });
  return dir;
}

beforeAll(async () => {
  h = await boot();
}, 240_000);
afterAll(async () => {
  await h?.close();
});

const MEASURE = `(() => {
  const main = document.querySelector('main');
  const right = main ? main.getBoundingClientRect().right : window.innerWidth;
  const asides = [...document.querySelectorAll('[data-slot="settings-card"] > header > div:last-child')];
  return {
    sideways: main ? main.scrollWidth - main.clientWidth : -1,
    pastTheEdge: asides.filter((a) => a.getBoundingClientRect().right > right + 1).length,
  };
})()`;

const PAGES = [
  ['email', 'settings/email', '[data-testid^="mailbox-connect-"]'],
  ['help-centre', 'conversations/settings/help-centre', 'main a[href*="/help/"]'],
] as const;

it.each([
  [390, 'light'],
  [390, 'dark'],
  [1440, 'light'],
] as const)('keeps each Settings card header inside the page at %i wide (%s)', async (width, theme) => {
  const page = await (await h.browser()).page({ as: OWNER, subAccount: 'Acme' });
  try {
    await page.setViewportSize({ width, height: 844 });
    await page.emulateMedia({ colorScheme: theme });
    await page.context().addInitScript({ content: `(() => { try { const k = 'madops.preferences'; const was = JSON.parse(localStorage.getItem(k) || '{}'); localStorage.setItem(k, JSON.stringify({ ...was, theme: ${JSON.stringify(theme)} })); } catch {} })();` });
    const seen: Record<string, unknown> = {};
    for (const [name, at, waitFor] of PAGES) {
      await page.goto(`/s/${h.world.subAccount('Acme').id}/${at}`);
      await page.locator(waitFor).first().waitFor({ timeout: 15_000 });
      await page.waitForLoadState('networkidle', { timeout: 10_000 }).catch(() => undefined);
      seen[name] = await page.evaluate<{ sideways: number; pastTheEdge: number }>(MEASURE);
      await page.locator(waitFor).first().scrollIntoViewIfNeeded().catch(() => undefined);
      await page.screenshot({ path: join(shotDir(), `${name}-${width}-${theme}.png`) }).catch(() => undefined);
    }
    expect(seen).toEqual(Object.fromEntries(PAGES.map(([name]) => [name, { sideways: 0, pastTheEdge: 0 }])));
  } finally {
    await page.context().close();
  }
}, 120_000);
