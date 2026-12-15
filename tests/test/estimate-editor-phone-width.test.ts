// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { mkdirSync, readdirSync, statSync } from 'node:fs';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { afterAll, beforeAll, expect, it } from 'vitest';
import { boot, type Harness } from '../src/index.ts';
import { OWNER, ok, rest } from './attack-account.ts';

let h: Harness;
let estimateId: string;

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
  const dir = join(logs, newest, 'estimate-editor-phone');
  mkdirSync(dir, { recursive: true });
  return dir;
}

beforeAll(async () => {
  h = await boot();
  const owner = rest(h, OWNER, 'Acme');
  const contact = ok<{ id: string }>(await owner.call('contacts.create', { firstName: 'Maya', lastName: 'Patel', email: 'maya@baysidedental.example' }), 'add the Contact').id;
  estimateId = ok<{ id: string }>(
    await owner.call('payments.estimates.create', { contactIds: [contact], lines: [{ description: 'Whitening, two sessions', unitAmount: { amountMicros: 480_000_000, currency: 'USD' }, quantity: 1 }], expiresOn: '2099-01-15' }),
    'draft the estimate',
  ).id;
}, 240_000);
afterAll(async () => {
  await h?.close();
});

const MEASURE = `(() => {
  const main = document.querySelector('main');
  const send = document.querySelector('[data-testid="estimate-send"]');
  const box = send ? send.getBoundingClientRect() : null;
  return { sideways: main ? main.scrollWidth - main.clientWidth : -1, sendOnScreen: box !== null && box.left >= 0 && box.right <= document.documentElement.clientWidth };
})()`;

it.each([
  [390, 'light'],
  [390, 'dark'],
  [1440, 'light'],
] as const)("fits the estimate's header on the screen at %i wide (%s)", async (width, theme) => {
  const page = await (await h.browser()).page({ as: OWNER, subAccount: 'Acme' });
  try {
    await page.setViewportSize({ width, height: 844 });
    await page.emulateMedia({ colorScheme: theme });
    await page.context().addInitScript({ content: `(() => { try { const k = 'madops.preferences'; const was = JSON.parse(localStorage.getItem(k) || '{}'); localStorage.setItem(k, JSON.stringify({ ...was, theme: ${JSON.stringify(theme)} })); } catch {} })();` });
    await page.goto(`/s/${h.world.subAccount('Acme').id}/payments/estimates/${estimateId}`);
    await page.getByTestId('estimate-send').waitFor({ timeout: 15_000 });
    await page.waitForLoadState('networkidle', { timeout: 10_000 }).catch(() => undefined);
    const seen = await page.evaluate<{ sideways: number; sendOnScreen: boolean }>(MEASURE);
    await page.screenshot({ path: join(shotDir(), `estimate-${width}-${theme}.png`) }).catch(() => undefined);
    const names = await Promise.all(['estimate-save-template', 'estimate-save', 'estimate-send'].map(async (id) => ((await page.getByTestId(id).textContent()) ?? '').trim()));
    expect({ ...seen, names }).toEqual({ sideways: 0, sendOnScreen: true, names: ['Save as template', 'Save draft', 'Send'] });
  } finally {
    await page.context().close();
  }
}, 120_000);
