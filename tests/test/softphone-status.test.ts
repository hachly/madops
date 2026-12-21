// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { randomUUID } from 'node:crypto';
import { afterAll, beforeAll, expect, it } from 'vitest';
import { boot, type Harness } from '../src/index.ts';
import type { BrowserPage, HarnessBrowser } from '../src/browser.ts';
import { fresh } from './attack-phone.ts';
import { ok, rest } from './attack-records.ts';

const MINUTE = 60_000;
const ADDRESS = { lines: ['1 Main Street'], city: 'Washington', region: 'DC', postalCode: '20001', country: 'US' };

let h: Harness;
let browser: HarnessBrowser;
beforeAll(async () => {
  h = await boot({ relay: { softphone: true } });
  browser = await h.browser();
}, 10 * MINUTE);
afterAll(async () => {
  await h?.close();
});

interface Line {
  answered: string;
  state: string | null;
  words: string | null;
  console: string[];
  sockets: string[];
}

async function statusLine(as: string, subAccount: string, wait: number): Promise<Line> {
  const page: BrowserPage = await browser.page({ as, subAccount });
  const said: string[] = [];
  const sockets: string[] = [];
  page.on('console', (message) => said.push(`${message.type()}: ${message.text()}`));
  page.on('websocket', (socket) => {
    sockets.push(`open ${socket.url()}`);
    socket.on('framereceived', (frame) => sockets.push(`received ${String(frame.payload).slice(0, 300)}`));
    socket.on('socketerror', (error) => sockets.push(`error ${error}`));
    socket.on('close', () => sockets.push(`closed ${socket.url()}`));
  });
  const token = page.waitForResponse((response) => response.url().includes('/calls/softphone-token'), { timeout: 2 * MINUTE });
  await page.goto(browser.path(subAccount, 'home'));
  const answered = await (await token).text();
  await page.getByTestId('softphone-toggle').click();
  const line = page.getByTestId('softphone-voice');
  await page.locator('[data-testid="softphone-voice"]:not([data-state="starting"])').waitFor({ timeout: wait }).catch(() => undefined);
  const shown = (await line.count()) > 0;
  return {
    answered: answered.replace(/"token":"[^"]*"/, '"token":"…"'),
    state: shown ? await line.getAttribute('data-state') : null,
    words: shown ? (await line.innerText()).trim() : null,
    console: said,
    sockets,
  };
}

it('in a Sub-account with no number, the softphone says calls are not set up there', async () => {
  const line = await statusLine('Birch Admin', 'Birch', 15_000);
  expect(line.answered, 'calls.softphone-token as the page asked it').toContain('"available":false');
  expect({ state: line.state, words: line.words }, JSON.stringify(line.console)).toEqual({
    state: 'unavailable',
    words: 'No phone number takes calls yet',
  });
}, 5 * MINUTE);

const sdkCode = (said: readonly string[]): string | null =>
  said.map((line) => /\[TwilioVoice\]\[Device\] Received error:.*?\((\d{5})\)/.exec(line)?.[1]).find((code) => code !== undefined) ?? null;

it("regression: in a Sub-account with a number, a token the Voice SDK refuses shows its code and meaning", async () => {
  ok(await rest(h, 'Owner of Harbor', null).call('wallet.topups.create', { amount: { amountMicros: 100_000_000, currency: 'USD' } }, { operationId: randomUUID() }), "topping up Harbor's Wallet");
  const number = fresh();
  h.fakes.carrier.offer([{ number, country: 'US', type: 'local', abilities: ['sms', 'voice'] }]);
  ok(await rest(h, 'Acme Admin').call('phone-numbers.buy', { number, name: `Line ${number}`, emergencyAddress: ADDRESS }), 'buying a number');
  const line = await statusLine('Acme Admin', 'Acme', 2 * MINUTE);
  expect(line.answered, 'calls.softphone-token as the page asked it').toContain('"available":true');
  const code = sdkCode(line.console);
  const why = JSON.stringify({ sdk: line.console.filter((said) => said.includes('TwilioVoice')), sockets: line.sockets });
  expect(code, `the SDK logged no coded error, so Twilio's signalling host was most likely not reached from this runner: ${why}`).toMatch(/^\d+$/);
  expect(line.state, why).toBe('failed');
  expect(line.words ?? '', why).toMatch(new RegExp(`^Could not connect the phone: ${code} \\(.+\\)$`));
}, 5 * MINUTE);
