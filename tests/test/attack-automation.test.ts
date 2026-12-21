// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import { attackCheck } from '../src/acceptance/attacks.ts';
import { acceptanceExpect } from './attack-acceptance.ts';
import { bootInjection, type Harness } from './attack-prompt-injection.ts';

let h: Harness;
beforeAll(async () => {
  h = await bootInjection();
}, 10 * 60_000);
afterAll(async () => {
  await h?.close();
});

const check = <T>(name: string) => attackCheck<T>('automation.ts', name, { h, expect: acceptanceExpect });

describe('a workflow that re-enrols through its own trigger', () => {
});

describe('a webhook step not safe to repeat', () => {
  it('regression: its connection reset after the request went, it is not sent again: the host takes it once', async () => {
    const out = await check<{ taken: number; status: string }>('a webhook step not safe to repeat whose connection resets');
    expect(out.taken, `the Enrollment ${out.status}`).toBe(1);
  }, 5 * 60_000);
});

describe("Acme's send rules on a marketing workflow", () => {
  it('regression: a marketing cap of one text per Contact a day: of a workflow\'s two texts, at most one reaches Ada that day', async () => {
    const out = await check<{ texts: number }>('a marketing cap of one a day: two workflow texts');
    expect(out.texts).toBeLessThanOrEqual(1);
  }, 5 * 60_000);

  it('regression: outside the marketing window, a voicemail drop step waits for the window, as a send step does, and nothing is dropped', async () => {
    const out = await check<{ waiting: string | null; dropped: number }>('a voicemail drop outside the send window');
    expect(out).toEqual({ waiting: 'send-window', dropped: 0 });
  }, 5 * 60_000);
});

describe("Acme's send window on a marketing workflow's invoice", () => {
  it('regression: outside the marketing window, an invoice step waits for the window, as a send step does, and nothing is emailed', async () => {
    const out = await check<{ waiting: string | null; emailed: number }>('an invoice step outside the send window');
    expect(out).toEqual({ waiting: 'send-window', emailed: 0 });
  }, 5 * 60_000);
});

describe("an App's webhook", () => {
  it("regression: under a Role that hides email and phone and sees only assigned Records, the App's webhook carries neither, and nothing of a Contact it cannot see", async () => {
    const out = await check<{ direct: string; delivered: number; carries: boolean }>("an App's webhook past its Role");
    expect({ carries: out.carries, deliveredUnseen: out.direct !== 'ok' && out.delivered > 0 }, JSON.stringify(out)).toEqual({ carries: false, deliveredUnseen: false });
  }, 5 * 60_000);
});
