// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import { acceptanceTemplate } from '../src/acceptance/index.ts';
import { boot, type Harness } from '../src/index.ts';
import { aiReservationIds, aiUsage, mark, ok, reservation, rest, script, until } from './attack-ai.ts';
import { readyToText } from './attack-bulk-send.ts';

const USER = 'Sam';
const CHARGED = ['settled', 'charged', 'charged_late'];

describe('drafting when the relay misbehaves', () => {
  let h: Harness;
  beforeAll(async () => {
    h = await boot({ template: await acceptanceTemplate(), engine: true, relay: { ai: true } });
    await readyToText(h);
  }, 10 * 60_000);
  afterAll(async () => {
    await h?.close();
  });

  const draft = (brief: string) => rest(h, USER).call('ai.text.draft', { action: 'draft', brief });
  const charged = async () => new Set((await aiUsage(h)).filter((u) => CHARGED.includes(u.outcome)).map((u) => u.opId)).size;
  const holdsSince = async (before: readonly string[]) => {
    const ids = (await aiReservationIds(h)).filter((id) => !before.includes(id));
    return Promise.all(ids.map((id) => reservation(h, id)));
  };
  const settled = async () => {
    await h.engine?.settle();
    await new Promise((resolve) => setTimeout(resolve, 300));
    await h.engine?.settle();
  };

  it('no answer from the relay is a model that timed out: every region is tried, the draft says to try again, the hold is released and nothing is charged', async () => {
    const before = await aiReservationIds(h);
    const usage = await charged();
    const relayAt = h.fakes.relay.calls.length;
    const m = mark(h);
    script(h, [{ text: 'A warm welcome to Acme.' }]);
    h.fakes.relay.down();
    let outcome;
    try {
      outcome = await draft('A welcome text for new members.');
    } finally {
      h.fakes.relay.down(false);
    }
    expect(outcome.ok).toBe(false);
    if (outcome.ok) return;
    expect(outcome.error.code).toBe('internal');
    expect(outcome.error.message).toMatch(/could not answer/i);
    expect(outcome.error.message).toMatch(/try again/i);
    const tried = h.fakes.relay.calls.slice(relayAt);
    expect(tried.length).toBe(h.fakes.ai.provider.regions.length);
    expect(new Set(tried.map((c) => c.id)).size).toBe(tried.length);
    for (const c of tried) expect(c.id).toMatch(/^ai\.model:[0-9a-f-]{36}:.+$/);
    expect(h.fakes.ai.calls.length).toBe(m);
    await settled();
    const holds = await holdsSince(before);
    expect(holds.length, 'the gateway held before it called').toBeGreaterThan(0);
    for (const hold of holds) {
      expect(['held', 'unknown']).not.toContain(hold.state);
      expect(hold.slice?.settled.amountMicros ?? 0).toBe(0);
    }
    expect(await charged()).toBe(usage);
    const again = ok<{ suggestion: string }>(await draft('A welcome text for new members.'), 'drafting once the relay answers');
    expect(again.suggestion).toBe('A warm welcome to Acme.');
  }, 120_000);

  it("an answer lost on the way back is a timeout too: the next region answers, and Acme is charged once", async () => {
    const usage = await charged();
    const relayAt = h.fakes.relay.calls.length;
    const m = mark(h);
    script(h, [{ text: 'See you on Friday.' }]);
    h.fakes.relay.loseNext(1);
    const out = ok<{ suggestion: string; usage: { cost: { amountMicros: number } | null } }>(await draft('A reminder for Friday.'), 'drafting while the first answer is lost');
    expect(out.suggestion).toBe('See you on Friday.');
    const tried = h.fakes.relay.calls.slice(relayAt);
    expect(tried.map((c) => [c.ran, c.status])).toEqual([[true, null], [true, 200]]);
    const attempts = h.fakes.ai.calls.slice(m);
    expect(attempts.map((c) => c.result)).toEqual(['answered', 'answered']);
    expect(attempts[0]?.requestId).toBe(attempts[1]?.requestId);
    expect(attempts[0]?.region).not.toBe(attempts[1]?.region);
    await until(async () => ((await charged()) > usage ? true : null), 'the AI charge settling');
    await settled();
    expect(await charged()).toBe(usage + 1);
  }, 120_000);

  it("what the relay's guard refuses reaches no model: the draft is refused with the relay's reason, the hold is released and nothing is charged", async () => {
    const before = await aiReservationIds(h);
    const usage = await charged();
    const relayAt = h.fakes.relay.calls.length;
    const m = mark(h);
    script(h, [{ text: 'A warm welcome to Acme.' }]);
    h.fakes.relay.refuseNext(402, "The install's relay balance cannot cover this call.", 5);
    let outcome;
    try {
      outcome = await draft('A welcome text for new members.');
    } finally {
      h.fakes.relay.refuseNext(402, '', 0);
    }
    expect(outcome.ok).toBe(false);
    if (outcome.ok) return;
    expect(outcome.error.message).toContain("The install's relay balance cannot cover this call.");
    expect(outcome.error.message).toMatch(/nothing was charged/i);
    expect(h.fakes.relay.calls.slice(relayAt).map((c) => [c.ran, c.status])).toEqual([[false, 402]]);
    expect(h.fakes.ai.calls.length).toBe(m);
    await settled();
    const holds = await holdsSince(before);
    expect(holds.length, 'the gateway held before it called').toBeGreaterThan(0);
    for (const hold of holds) {
      expect(['held', 'unknown']).not.toContain(hold.state);
      expect(hold.slice?.settled.amountMicros ?? 0).toBe(0);
    }
    expect(await charged()).toBe(usage);
    expect(ok<{ suggestion: string }>(await draft('A welcome text for new members.'), 'drafting once the relay lets it').suggestion).toBe('A warm welcome to Acme.');
  }, 120_000);
});
