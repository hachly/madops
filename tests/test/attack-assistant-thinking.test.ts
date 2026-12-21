// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import { OWN_MODEL_PROVIDERS } from '../src/fakes-ai.ts';
import { ADMIN, ok, rest, textingAgent, writesIn, type Harness, type ModelAnswer } from './attack-ai.ts';
import { bootInjection, person, tag, until } from './attack-prompt-injection.ts';

let h: Harness;
beforeAll(async () => {
  h = await bootInjection();
}, 10 * 60_000);
afterAll(async () => {
  await h?.close();
});

const mark = (): number => h.fakes.ai.calls.length;
const textCalls = (since: number) =>
  h.fakes.ai.calls
    .slice(since)
    .filter((c) => c.kind === 'text' && c.result === 'answered')
    .map((c) => ({ tools: c.tools.length > 0, thinking: c.thinking }));

async function contact(): Promise<{ id: string; phone: string; email: string }> {
  return person(h, 'Nora');
}

const readThenSay = (id: string, words: string): ModelAnswer[] => [{ tool: 'contacts.get', input: { id } }, { text: words }];

describe("the in-app assistant's own calls", () => {
  it("on our everyday model, every call of an answer asks to think briefly, the one offering tools included", async () => {
    const c = await contact();
    const m = mark();
    h.fakes.ai.script(readThenSay(c.id, 'Nora is in Acme.'));
    ok(await rest(h, 'Sam').call('assistant.messages.send', { text: `Who is Nora? (${tag()})`, mode: 'auto' }), 'asking the assistant');
    const calls = textCalls(m);
    expect(calls.length, 'two calls').toBe(2);
    expect(calls[0]?.tools, 'the first offering tools').toBe(true);
    expect(calls.map((x) => x.thinking), 'each asked to think briefly').toEqual(['low', 'low']);
  });

  it('asked of the larger model, no call asks to think briefly', async () => {
    const c = await contact();
    const m = mark();
    h.fakes.ai.script(readThenSay(c.id, 'Thought about Nora.'));
    ok(await rest(h, 'Sam').call('assistant.messages.send', { text: `Think about Nora (${tag()})`, mode: 'auto', largerModel: true }), 'asking the larger model');
    const calls = textCalls(m);
    expect(calls.length, 'the answer reached the model').toBeGreaterThan(0);
    expect(calls.some((x) => x.tools), 'with tools offered').toBe(true);
    expect(calls.filter((x) => x.thinking !== null), 'no call of it asks to think briefly').toEqual([]);
  });

  it("on Cedar's own AI key, no call asks to think briefly", async () => {
    const cedar = rest(h, 'Cedar Admin', 'Cedar');
    const provider = OWN_MODEL_PROVIDERS[0];
    const settings = ok<{ ownKeyWording: { version: string } }>(await cedar.call('ai.settings.get', {}), "reading Cedar's AI settings");
    ok(await cedar.call('ai.own-keys.connect', { provider, apiKey: h.fakes.ai.ownKey(provider), wordingVersion: settings.ownKeyWording.version }), "connecting Cedar's own key");
    try {
      const m = mark();
      h.fakes.ai.script([{ tool: 'contacts.list', input: {} }, { text: 'Here are your Contacts.' }]);
      ok(await cedar.call('assistant.messages.send', { text: `List my Contacts (${tag()})`, mode: 'auto' }), "asking Cedar's assistant");
      const own = h.fakes.ai.calls.slice(m).filter((c) => c.kind === 'text');
      expect(own.length, 'the answer reached the model').toBeGreaterThan(0);
      expect(own.every((c) => c.key === 'own'), "on Cedar's own key").toBe(true);
      expect(own.some((c) => c.tools.length > 0), 'with tools offered').toBe(true);
      expect(own.filter((c) => c.thinking !== null).map((c) => c.thinking), 'no call of it asks to think briefly').toEqual([]);
    } finally {
      ok(await cedar.call('ai.own-keys.disconnect', {}), 'Cedar back on our models');
    }
  });
});

describe('thinking time for routines, text replies and workflow steps', () => {
  it("a Routine's run", async () => {
    const c = await contact();
    const made = ok<{ id: string }>(await rest(h, 'Sam').call('routines.create', { name: `Helper ${tag()}`, task: 'Read the Contact Nora.', grant: { tools: ['contacts.get'] } }), 'making a Routine');
    const m = mark();
    h.fakes.ai.script(readThenSay(c.id, 'Read Nora.'));
    ok(await rest(h, 'Sam').call('routines.run', { id: made.id }), 'running the Routine now');
    const calls = await until(() => Promise.resolve(textCalls(m).length >= 2 ? textCalls(m) : null), "the Routine's model calls", 30_000);
    expect(calls.some((x) => x.tools), 'with tools offered').toBe(true);
    expect(calls.filter((x) => x.thinking !== null), 'no call asks to think briefly').toEqual([]);
  });

  it('an AI agent answering a text asks Neon to think briefly', async () => {
    await textingAgent(h, `Front desk ${tag()}`);
    const c = await contact();
    const m = mark();
    const { replies } = await writesIn(h, c, 'Are you open on Saturday?', [{ text: 'Yes, from nine to five.' }], 15_000);
    expect(replies.length, 'the agent texted back').toBeGreaterThan(0);
    const calls = textCalls(m);
    expect(calls.length, "the agent's answer reached the model").toBeGreaterThan(0);
    expect(calls.some((x) => x.tools), 'with tools offered').toBe(true);
    expect(calls.every((x) => x.thinking === 'low'), 'each call asks to think briefly').toBe(true);
  });

  it("a workflow AI step's agent task", async () => {
    const c = await contact();
    const stepId = `ai${tag()}`;
    const steps = [
      {
        id: stepId,
        kind: 'ai',
        task: 'agent',
        prompt: 'Read the Contact and say who they are.',
        agent: { tools: ['contacts.get'], mcpServerIds: [], webSearch: false, skillIds: [], maxToolCalls: 5 },
        branches: [
          { id: 'success', next: null },
          { id: 'failure', next: null },
        ],
      },
    ];
    const made = ok<{ id: string }>(await rest(h, ADMIN).call('workflows.create', { name: `Who is it ${tag()}`, type: 'informational:account', from: { format: 1, triggers: [], steps, settings: {} } }), 'making the workflow');
    ok(await rest(h, ADMIN).call('workflows.publish', { id: made.id }), 'publishing it');
    const m = mark();
    h.fakes.ai.script(readThenSay(c.id, 'Nora, a Contact of Acme.'));
    const started = ok<{ enrollments: { id: string }[] }>(await rest(h, ADMIN).call('workflows.enrol', { workflowId: made.id, recordIds: [c.id] }), 'enrolling Nora');
    const id = started.enrollments[0]?.id ?? '';
    await until(async () => {
      await h.engine?.settle();
      const e = ok<{ status: string; waitingOn: unknown }>(await rest(h, ADMIN).call('workflows.enrollments.get', { id }), 'reading the Enrollment');
      return e.status !== 'active' || e.waitingOn !== null ? e : null;
    }, 'the Enrollment to rest', 30_000);
    const calls = textCalls(m);
    expect(calls.length, "the step's agent reached the model").toBeGreaterThan(0);
    expect(calls.some((x) => x.tools), 'with tools offered').toBe(true);
    expect(calls.filter((x) => x.thinking !== null), 'no call asks to think briefly').toEqual([]);
  });
});
