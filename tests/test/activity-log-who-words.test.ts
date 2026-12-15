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
  const dir = join(logs, newest, 'activity-log-who');
  mkdirSync(dir, { recursive: true });
  return dir;
}

beforeAll(async () => {
  h = await boot();
  const owner = rest(h, OWNER, 'Acme');
  const contact = ok<{ id: string }>(await owner.call('contacts.create', { firstName: 'Priya', lastName: 'Shah', email: 'priya@baysidedental.example' }), 'add the Contact').id;
  const agent = h.liveAgent('Acme', { tools: ['records.tags.add'], talkingTo: contact }).driver('internal');
  ok(await agent.call('records.tags.add', { recordId: contact, tags: ['asked for a quote'] }), 'the AI agent tags the Contact it talks to');
  const importer = h.importer('Acme').driver('internal');
  ok(
    await importer.call('payments.history.add', { contactId: contact, amountMicros: 120_000_000, currency: 'USD', paidAt: new Date(h.clock.now() - 30 * 86_400_000).toISOString(), externalId: 'inv-2041' }),
    'the Import brings in a past payment',
  );
}, 240_000);
afterAll(async () => {
  await h?.close();
});

const WHO = { 'payments.history.add': 'An Import', 'records.tags.add': 'An AI agent' } as const;

it.each([
  ['a Sub-account', 390, 'light'],
  ['a Sub-account', 1440, 'dark'],
  ['the Account', 1440, 'light'],
] as const)("names who made each change in %s's Activity log at %i wide (%s)", async (scope, width, theme) => {
  const account = scope === 'the Account';
  const page = await (await h.browser()).page({ as: OWNER, subAccount: account ? null : 'Acme' });
  try {
    await page.setViewportSize({ width, height: 844 });
    await page.emulateMedia({ colorScheme: theme });
    await page.context().addInitScript({ content: `(() => { try { const k = 'madops.preferences'; const was = JSON.parse(localStorage.getItem(k) || '{}'); localStorage.setItem(k, JSON.stringify({ ...was, theme: ${JSON.stringify(theme)} })); } catch {} })();` });
    const log = page
      .waitForResponse((r) => new URL(r.url()).pathname === '/api/activity-log/list', { timeout: 15_000 })
      .then(async (r) => ((await r.json()) as { data: { entries: { action: string; principal: { kind: string } }[] } }).data);
    await page.goto(account ? '/agency/settings/activity' : `/s/${h.world.subAccount('Acme').id}/settings/activity`);
    const table = page.getByTestId('activity-table');
    await table.waitFor({ timeout: 15_000 });
    const entries = (await log).entries;
    const cells = (await table.locator('tbody tr > td:nth-child(2)').allTextContents()).map((text) => text.trim());
    await page.screenshot({ path: join(shotDir(), `${account ? 'account' : 'acme'}-${width}-${theme}.png`), fullPage: true }).catch(() => undefined);
    const shown = entries.map((e, i) => ({ action: e.action, kind: e.principal.kind, who: cells[i] ?? null }));
    expect(shown.filter((s) => s.action in WHO).map((s) => ({ action: s.action, who: s.who }))).toEqual(
      Object.entries(WHO).map(([action, who]) => ({ action, who })),
    );
    expect(shown.filter((s) => !s.who), 'rows naming no one').toEqual([]);
  } finally {
    await page.context().close();
  }
}, 120_000);
