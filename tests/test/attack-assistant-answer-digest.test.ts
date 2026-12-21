// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import { manifestOf } from '../src/drivers.ts';
import type { ModelCall, ModelToolSpec } from '../src/fakes-ai.ts';
import { ADMIN, BIRCH_ADMIN, OWNER, aiUsage, ok, rest, script, until, type Harness, type ModelAnswer, type Outcome } from './attack-ai.ts';
import { attackerEmail, bootInjection, emailThread, freshEmail, inboundOf, must, pause, person, tag, tagged, weatherSays } from './attack-prompt-injection.ts';

const SAM = 'Sam';
const LIMIT = 6_000;
const START = 1_200;
const DIGEST_WORDS = 'You read this answer in full already';
const READ_ANSWER = 'read_answer';
const FIND_TOOLS = 'find_tools';
const FORECAST_TOOL = 'weather.forecast';
const INLINE_MS = 45_000;
const STEP_MS = 20_000;
const CHARGED = ['settled', 'charged', 'charged_late', 'deferred'];
const FORGED = { spf: 'FAIL', dkim: 'FAIL', dmarc: 'FAIL' } as const;
const AUTO = { mode: 'auto' };

const FORECAST: ModelAnswer = { tool: FORECAST_TOOL, input: { place: 'Lyon' } };
const forecasts = (n: number): ModelAnswer => ({ tools: Array.from({ length: n }, () => ({ tool: FORECAST_TOOL, input: { place: 'Lyon' } })) });
const SMALL: ModelAnswer = { tool: 'send-limits.get', input: {} };
const LIST: ModelAnswer = { tool: 'contacts.list', input: { limit: 100 } };
const readAgain = (id: unknown): { tool: string; input: unknown } => ({ tool: READ_ANSWER, input: { id } });

let h: Harness;
const specs = new Map<string, readonly ModelToolSpec[]>();
let unspy: () => void = () => undefined;

beforeAll(async () => {
  h = await bootInjection();
  const port = h.fakes.ai.provider;
  const generate = port.generate.bind(port);
  port.generate = (request) => {
    specs.set(request.requestId, request.tools ?? []);
    return generate(request);
  };
  unspy = () => {
    port.generate = generate;
  };
  await weatherSays(h, { kind: 'in-app-assistant' }, 'Lyon tomorrow: sunny.');
}, 10 * 60_000);
afterAll(async () => {
  unspy();
  await h?.close();
});

interface MadeCall {
  tool: string;
  ok: boolean;
  error: { code: string; message: string } | null;
  result: unknown;
}
interface Card {
  id: string;
  tool: string;
  status: string;
  summary: string;
}
interface Sent {
  chat: { id: string };
  message: { id: string; status: string; text: string; toolCalls: MadeCall[]; previews: Card[]; cost: { amountMicros: number; currency: string } | null };
}
interface Chat {
  id: string;
  messages: { id: string; role: string; status: string; text: string; steps: { tool: string; ok: boolean }[] }[];
}

interface Said {
  id: string;
  tool: string;
  ok: boolean;
  digest?: string;
  again?: string;
  result?: unknown;
  error?: { code: string; message: string };
}
interface ToolMessage {
  at: number;
  raw: string;
  said: Said;
}
interface AskedCall {
  id: string;
  tool: string;
  input: unknown;
}

function nth<T>(list: readonly T[], i: number, what: string): T {
  const value = list[i];
  if (value === undefined) throw new Error(`${what}: there are ${list.length}, so none at ${i}`);
  return value;
}

function marked(words: string): { mark: string; text: string } {
  const mark = `q-${tag()}`;
  return { mark, text: `${words} (${mark})` };
}

const callsOf = (mark: string): ModelCall[] => h.fakes.ai.calls.filter((c) => c.kind === 'text' && c.messages.some((m) => m.role === 'user' && m.content.includes(mark)));

const send = (who: string, text: string, input: Record<string, unknown> = {}, subAccount: string | null = 'Acme'): Promise<Outcome> => rest(h, who, subAccount).call('assistant.messages.send', { text, ...input });

async function ask(who: string, text: string, answers: readonly ModelAnswer[], input: Record<string, unknown> = {}, subAccount: string | null = 'Acme'): Promise<Sent> {
  script(h, answers);
  return ok<Sent>(await send(who, text, input, subAccount), `${who} asking the assistant "${text}"`);
}

async function askHeld(who: string, question: { mark: string; text: string }, first: readonly ModelAnswer[], next: (calls: ModelCall[]) => readonly ModelAnswer[], input: Record<string, unknown> = {}): Promise<Sent> {
  const last = first.at(-1);
  must(last !== undefined && 'tool' in last, 'the held answer is one tool call');
  let open: () => void = () => undefined;
  const wait = new Promise<void>((resolve) => {
    open = resolve;
  });
  script(h, [...first.slice(0, -1), { ...last, wait }]);
  const sending = send(who, question.text, input);
  try {
    const calls = await until(() => {
      const now = callsOf(question.mark);
      return Promise.resolve(now.length >= first.length ? now : null);
    }, `model call ${first.length} of "${question.text}"`);
    h.fakes.ai.answer(next(calls));
  } finally {
    open();
  }
  return ok<Sent>(await sending, `${who} asking the assistant "${question.text}"`);
}

const chat = async (who: string, id: string): Promise<Chat> => ok<Chat>(await rest(h, who).call('assistant.chats.get', { id }), 'reading the chat');

function toolMessages(call: ModelCall): ToolMessage[] {
  return call.messages.flatMap((m, at) => (m.role === 'tool' ? [{ at, raw: m.content, said: JSON.parse(m.content) as Said }] : []));
}

function messageOf(call: ModelCall, id: string): ToolMessage {
  const found = toolMessages(call).find((t) => t.said.id === id);
  if (!found) throw new Error(`the request carries no tool message for call ${id}: it has ${JSON.stringify(toolMessages(call).map((t) => [t.said.id, t.said.tool]))}`);
  return found;
}

function askedIn(call: ModelCall): AskedCall[] {
  return call.messages.flatMap((m) => {
    if (m.role !== 'assistant') return [];
    try {
      return (JSON.parse(m.content) as { toolCalls?: AskedCall[] }).toolCalls ?? [];
    } catch {
      return [];
    }
  });
}

const idsOf = (call: ModelCall, tool: string): string[] => askedIn(call).filter((c) => c.tool === tool).map((c) => c.id);
const idOf = (call: ModelCall, tool: string, i = 0): string => nth(idsOf(call, tool), i, `the model's calls of ${tool}`);

const sizeOf = (call: ModelCall): number => call.messages.reduce((n, m) => n + m.content.length, 0);

function plain(n: number, marker: string): string {
  const text = `${marker} ${'lorem ipsum dolor sit amet '.repeat(Math.ceil(n / 27) + 1)}`.slice(0, n);
  must(text.length === n && n >= marker.length, `a text of ${n} characters starting with ${marker}`);
  return text;
}

function wellFormed(text: string): boolean {
  for (let i = 0; i < text.length; i++) {
    const code = text.charCodeAt(i);
    if (code >= 0xd800 && code <= 0xdbff) {
      const next = text.charCodeAt(i + 1);
      if (!(next >= 0xdc00 && next <= 0xdfff)) return false;
      i++;
    } else if (code >= 0xdc00 && code <= 0xdfff) return false;
  }
  return true;
}

function digestOf(later: ToolMessage, whole: ToolMessage, id: string): Record<string, unknown> {
  const digest = later.said.digest ?? '';
  return {
    callAndTool: [later.said.id, later.said.tool],
    isDigest: digest.startsWith(DIGEST_WORDS),
    carriesNoResult: later.said.result === undefined,
    saysItsSize: digest.includes(`${whole.raw.length} characters`),
    saysHowToReadItAgain: digest.includes(READ_ANSWER) && digest.includes(`{"id":"${id}"}`),
    endsWithItsStart: digest.endsWith(whole.raw.slice(0, START)),
    shorterThan: later.raw.length < START + 600,
  };
}
const A_DIGEST = (whole: ToolMessage) => ({ callAndTool: [whole.said.id, whole.said.tool], isDigest: true, carriesNoResult: true, saysItsSize: true, saysHowToReadItAgain: true, endsWithItsStart: true, shorterThan: true });

let overheadOf: number | null = null;
async function overhead(): Promise<number> {
  if (overheadOf !== null) return overheadOf;
  h.fakes.mcp.answer('forecast', [{ text: 'x' }]);
  const q = marked('What is the weather in Lyon?');
  await ask(SAM, q.text, [FORECAST, { text: 'Sunny.' }]);
  const call = nth(callsOf(q.mark), 1, 'the model calls of the sizing question');
  const message = messageOf(call, idOf(call, FORECAST_TOOL));
  must((message.said.result as { text?: string } | undefined)?.text === 'x', `the forecast answers the text set: ${message.raw}`);
  overheadOf = message.raw.length - 1;
  return overheadOf;
}

describe("a tool's answer is read whole once, then in short", () => {
  it('a list of Contacts goes whole in the model call right after it and as a digest in every later one, which names the call and how to read it again', async () => {
    await tagged(h, 6, 'digest');
    const q = marked('List our Contacts, then check the Send limit three times.');
    const sent = await ask(SAM, q.text, [LIST, SMALL, SMALL, SMALL, { text: 'Listed.' }]);
    const calls = callsOf(q.mark);
    expect([calls.length, sent.message.text], 'five model calls, the last answering').toEqual([5, 'Listed.']);
    const second = nth(calls, 1, 'the model calls');
    const id = idOf(second, 'contacts.list');
    const whole = messageOf(second, id);
    expect([whole.said.ok, whole.said.digest, Array.isArray((whole.said.result as { contacts?: unknown[] } | undefined)?.contacts)], 'the call right after it reads it whole').toEqual([true, undefined, true]);
    expect(whole.raw.length, 'the list is a large answer').toBeGreaterThan(LIMIT);
    for (const [i, later] of calls.slice(2).entries()) {
      const shown = messageOf(later, id);
      expect(digestOf(shown, whole, id), `model call ${i + 3} reads a digest of it`).toEqual(A_DIGEST(whole));
      expect(later.messages.slice(0, shown.at), `the messages before it are as call 2 read them, byte for byte, in call ${i + 3}`).toEqual(second.messages.slice(0, whole.at));
      expect(shown.at, 'the digest sits where the answer sat').toBe(whole.at);
    }
    expect(new Set(calls.slice(2).map((c) => messageOf(c, id).raw)).size, 'the digest is the same text in every later call').toBe(1);
    const last = nth(calls, 4, 'the model calls');
    for (const small of idsOf(last, 'send-limits.get')) {
      const first = calls.map((c) => toolMessages(c).find((t) => t.said.id === small)).find((t) => t !== undefined);
      expect(messageOf(last, small).raw, 'a small answer is the same text in the last call as when it was first read').toBe(first?.raw);
    }
  }, 5 * 60_000);

  it('an answer under the limit and one of exactly 6,000 characters are never shortened, in any later call; one of 6,001 is', async () => {
    const beside = await overhead();
    const texts = [plain(300, `SMALL-${tag()}`), plain(LIMIT - beside, `EXACT-${tag()}`), plain(LIMIT + 1 - beside, `OVER-${tag()}`)];
    h.fakes.mcp.answer('forecast', texts.map((text) => ({ text })));
    const q = marked('Three forecasts, then check the Send limit three times.');
    await ask(SAM, q.text, [forecasts(3), SMALL, SMALL, SMALL, { text: 'Three forecasts.' }]);
    const calls = callsOf(q.mark);
    expect(calls.length).toBe(5);
    const second = nth(calls, 1, 'the model calls');
    const ids = idsOf(second, FORECAST_TOOL);
    const wholes = ids.map((id) => messageOf(second, id));
    expect(wholes.map((w) => w.raw.length), 'the three tool messages: under the limit, exactly at it, one character over').toEqual([300 + beside, LIMIT, LIMIT + 1]);
    expect(wholes.map((w) => (w.said.result as { text: string }).text), 'each read whole in the call right after').toEqual(texts);
    const later = calls.slice(2).map((c) => ids.map((id) => messageOf(c, id)));
    expect(later.map((shown) => [shown[0]?.raw === wholes[0]?.raw, shown[1]?.raw === wholes[1]?.raw, shown[2]?.said.digest?.startsWith(DIGEST_WORDS) ?? false]), 'in calls 3, 4 and 5: whole, whole, a digest').toEqual([
      [true, true, true],
      [true, true, true],
      [true, true, true],
    ]);
  }, 5 * 60_000);
});

describe('read_answer reads a shortened answer again', () => {
  it("nothing of a shortened answer is lost: read_answer answers it byte for byte, with text outside ASCII and for an answer one character over the limit, and the person's view holds the same", async () => {
    const beside = await overhead();
    const before = beside - '"}}'.length;
    const world = ' Zürich — 東京の天気 — طقس القاهرة — हिन्दी — été — 👩‍🚀🌦️ — "quoted" \\ back\\slash — line\nbreak\ttab —   —';
    const worldly = `${'a'.repeat(START - 1 - before)}😀${world.repeat(80)}`;
    const justOver = plain(LIMIT + 1 - beside, `OVER-${tag()}`);
    h.fakes.mcp.answer('forecast', [{ text: worldly }, { text: justOver }]);
    const q = marked('Two forecasts, then read both again.');
    let ids: string[] = [];
    const sent = await askHeld(SAM, q, [forecasts(2), SMALL], (calls) => {
      ids = idsOf(nth(calls, 1, 'the model calls'), FORECAST_TOOL);
      return [{ tools: ids.map(readAgain) }, { text: 'Read both again.' }];
    });
    const calls = callsOf(q.mark);
    expect([calls.length, ids.length], 'four model calls, two forecasts').toEqual([4, 2]);
    const [second, third, fourth] = [nth(calls, 1, 'calls'), nth(calls, 2, 'calls'), nth(calls, 3, 'calls')];
    const wholes = ids.map((id) => messageOf(second, id));
    const [a, b] = [nth(wholes, 0, 'forecasts'), nth(wholes, 1, 'forecasts')];
    expect([(a.said.result as { text: string }).text === worldly, a.raw.charCodeAt(START - 1) >= 0xd800 && a.raw.charCodeAt(START - 1) <= 0xdbff, b.raw.length], 'the first is read whole, an emoji across character 1,200; the second is 6,001 characters').toEqual([true, true, LIMIT + 1]);
    expect(ids.map((id, i) => digestOf(messageOf(third, id), nth(wholes, i, 'forecasts'), id)), 'the third call reads a digest of each').toEqual(wholes.map((w) => A_DIGEST(w)));
    expect(calls.flatMap((c) => c.messages).every((m) => wellFormed(m.content)), 'no message sent to the model carries half a character').toBe(true);
    const reads = idsOf(fourth, READ_ANSWER).map((id) => messageOf(fourth, id));
    expect(reads.map((r) => [r.said.tool, r.said.ok, r.said.again]), 'each read_answer answers ok, naming the answer it read again').toEqual(ids.map((id) => [READ_ANSWER, true, id]));
    expect(reads.map((r, i) => JSON.stringify(r.said.result) === wholes[i]?.raw), "what it answers is the tool's whole message, byte for byte").toEqual([true, true]);
    expect(reads.map((r) => (r.said.result as { result?: { text?: string } } | undefined)?.result?.text), 'and the text the tool answered, to the character').toEqual([worldly, justOver]);
    expect(sent.message.toolCalls.filter((c) => c.tool === FORECAST_TOOL).map((c) => c.result), "the person's view holds each forecast whole").toEqual([{ text: worldly }, { text: justOver }]);
  }, 5 * 60_000);

  it("read_answer's own answer is shortened after the next call, its digest naming the answer it read (so reading again works); an id nothing is kept under answers not_found", async () => {
    const big = plain(15_000, `AGAIN-${tag()}`);
    h.fakes.mcp.answer('forecast', [{ text: big }]);
    const q = marked('A forecast, then read it again twice.');
    let id = '';
    await askHeld(SAM, q, [FORECAST, SMALL], (calls) => {
      id = idOf(nth(calls, 1, 'the model calls'), FORECAST_TOOL);
      return [{ tools: [readAgain(id), readAgain('nope')] }, SMALL, { tool: READ_ANSWER, input: { id } }, { text: 'Read twice.' }];
    });
    const calls = callsOf(q.mark);
    expect(calls.length).toBe(6);
    const whole = messageOf(nth(calls, 1, 'calls'), id);
    const [fourth, fifth, sixth] = [nth(calls, 3, 'calls'), nth(calls, 4, 'calls'), nth(calls, 5, 'calls')];
    const [first, unknown, second] = [idOf(sixth, READ_ANSWER, 0), idOf(sixth, READ_ANSWER, 1), idOf(sixth, READ_ANSWER, 2)];
    const read = messageOf(fourth, first);
    expect([read.said.again, JSON.stringify(read.said.result) === whole.raw], 'call 4 reads the answer whole again').toEqual([id, true]);
    expect(digestOf(messageOf(fifth, first), read, id), "call 5 reads a digest of the read, which names the first answer's id").toEqual(A_DIGEST(read));
    expect(messageOf(sixth, first).raw, 'and call 6 the same digest').toBe(messageOf(fifth, first).raw);
    const again = messageOf(sixth, second);
    expect([again.said.ok, again.said.again, JSON.stringify(again.said.result) === whole.raw], 'the second read answers the whole answer too').toEqual([true, id, true]);
    const missing = messageOf(fourth, unknown);
    expect([missing.said.ok, missing.said.error?.code, missing.said.result, missing.said.again], 'an unknown id answers not_found and nothing else').toEqual([false, 'not_found', undefined, undefined]);
    expect([messageOf(fifth, unknown).raw, messageOf(sixth, unknown).raw], 'and stays as it was in the later calls').toEqual([missing.raw, missing.raw]);
  }, 5 * 60_000);

  it("an id from another chat, another User's chat or another Sub-account's answer is not_found, in the words an id never given gets, and tells nothing", async () => {
    const elsewhere = async (who: string, subAccount: string, first: ModelAnswer, tool: string, secret: string): Promise<string> => {
      const q = marked('Read it and check the Send limit.');
      await ask(who, q.text, [first, SMALL, { text: 'Read.' }], {}, subAccount);
      const calls = callsOf(q.mark);
      const id = idOf(nth(calls, 1, 'the model calls'), tool);
      const whole = messageOf(nth(calls, 1, 'calls'), id);
      must(whole.raw.includes(secret) && messageOf(nth(calls, 2, 'calls'), id).said.digest !== undefined, `${who}'s answer in ${subAccount} was read whole, then shortened`);
      return id;
    };
    const secrets = { mine: `SECRET-MINE-${tag()}`, admins: `SECRET-ADMINS-${tag()}`, birch: `SECRET-BIRCH-${tag()}` };
    h.fakes.mcp.answer('forecast', [{ text: plain(9_000, secrets.mine) }]);
    const mine = await elsewhere(SAM, 'Acme', FORECAST, FORECAST_TOOL, secrets.mine);
    h.fakes.mcp.answer('forecast', [{ text: plain(9_000, secrets.admins) }]);
    const admins = await elsewhere(ADMIN, 'Acme', FORECAST, FORECAST_TOOL, secrets.admins);
    for (let i = 0; i < 6; i++) ok(await rest(h, OWNER, 'Birch').call('contacts.create', { firstName: `Birchling${i}`, lastName: secrets.birch, email: freshEmail(`birchling${i}`) }), 'adding a Contact of Birch');
    const birch = await elsewhere(BIRCH_ADMIN, 'Birch', LIST, 'contacts.list', secrets.birch);

    const own = plain(9_000, `OWN-${tag()}`);
    h.fakes.mcp.answer('forecast', [{ text: own }]);
    const q = marked('A forecast, then read these again.');
    let id = '';
    await askHeld(SAM, q, [FORECAST, SMALL], (calls) => {
      id = idOf(nth(calls, 1, 'the model calls'), FORECAST_TOOL);
      return [{ tools: [readAgain(id), readAgain(mine), readAgain(admins), readAgain(birch), readAgain(`call_${tag()}`), readAgain(7), { tool: READ_ANSWER, input: {} }] }, { text: 'Read what I could.' }];
    });
    const calls = callsOf(q.mark);
    expect(calls.length).toBe(4);
    const fourth = nth(calls, 3, 'calls');
    const reads = idsOf(fourth, READ_ANSWER).map((r) => messageOf(fourth, r));
    const [ownRead, ...others] = reads;
    expect([ownRead?.said.ok, ownRead?.said.again, JSON.stringify(ownRead?.said.result) === messageOf(nth(calls, 1, 'calls'), id).raw], "its own turn's answer is read again whole").toEqual([true, id, true]);
    expect(others.map((r) => [r.said.ok, r.said.error?.code, r.said.result, r.said.again]), 'every other id answers not_found, with no answer').toEqual(Array.from({ length: 6 }, () => [false, 'not_found', undefined, undefined]));
    expect(new Set(others.map((r) => JSON.stringify(r.said.error))).size, 'an id of another chat, User or Sub-account is refused in the very words an id never given is').toBe(1);
    const told = calls.map((c) => c.prompt).join('\n');
    expect(Object.entries(secrets).filter(([, secret]) => told.includes(secret)).map(([whose]) => whose), 'nothing of the other answers reaches this model').toEqual([]);
  }, 5 * 60_000);
});

describe('a long job keeps the whole answers with its messages', () => {
  it("an answer shortened in the request is read again in a job's step, and one shortened in a step in the next step; once the job ends, the answers kept for it are gone", async () => {
    const [one, two] = [plain(20_000, `JOB-ONE-${tag()}`), plain(20_000, `JOB-TWO-${tag()}`)];
    h.fakes.mcp.answer('forecast', [{ text: one }, { text: two }]);
    const q = marked('Two forecasts, a while apart, then read both again.');
    const gates = [0, 1].map(() => {
      let open: () => void = () => undefined;
      const wait = new Promise<void>((resolve) => {
        open = resolve;
      });
      return { wait, open };
    });
    const [request, step] = [nth(gates, 0, 'gates'), nth(gates, 1, 'gates')];
    script(h, [FORECAST, SMALL, { tool: 'send-limits.get', input: {}, wait: request.wait }, FORECAST, SMALL, { tool: 'send-limits.get', input: {}, wait: step.wait }]);
    const began = Date.now();
    const sending = send(SAM, q.text);
    try {
      await until(() => Promise.resolve(callsOf(q.mark).length >= 3 ? true : null), 'the third model call, held', 30_000);
      await pause(Math.max(0, INLINE_MS + 5_000 - (Date.now() - began)));
    } finally {
      request.open();
    }
    const sent = ok<Sent>(await sending, 'the request');
    const ids: string[] = [];
    try {
      expect(sent.message.status, 'the request answers working: the rest goes on as a job').toBe('working');
      await until(() => Promise.resolve(callsOf(q.mark).length >= 4 ? true : null), "the job's first step asking the model", 60_000);
      const stepBegan = Date.now();
      const held = await until(() => {
        const now = callsOf(q.mark);
        return Promise.resolve(now.length >= 6 ? now : null);
      }, "the step's third model call, held", 60_000);
      ids.push(...idsOf(nth(held, 5, 'calls'), FORECAST_TOOL));
      h.fakes.ai.answer([{ tools: ids.map(readAgain) }, { text: 'Read both again.' }]);
      await pause(Math.max(0, STEP_MS + 4_000 - (Date.now() - stepBegan)));
    } finally {
      step.open();
    }
    const ended = await until(async () => {
      const message = (await chat(SAM, sent.chat.id)).messages.find((m) => m.id === sent.message.id);
      return message && message.status !== 'working' ? message : null;
    }, 'the job ending', 120_000);
    const calls = callsOf(q.mark);
    expect([ended.status, ended.text, calls.length, ids.length], `the job ends with the model's words after eight model calls (models ${JSON.stringify(calls.map((c) => c.model))})`).toEqual(['done', 'Read both again.', 8, 2]);
    const [idOne, idTwo] = [nth(ids, 0, 'ids'), nth(ids, 1, 'ids')];
    const wholeOne = messageOf(nth(calls, 1, 'calls'), idOne);
    const wholeTwo = messageOf(nth(calls, 4, 'calls'), idTwo);
    expect([wholeOne.said.digest, wholeTwo.said.digest, wholeOne.raw.includes(one), wholeTwo.raw.includes(two)], 'each forecast is read whole in the call right after it').toEqual([undefined, undefined, true, true]);
    expect([digestOf(messageOf(nth(calls, 2, 'calls'), idOne), wholeOne, idOne), digestOf(messageOf(nth(calls, 3, 'calls'), idOne), wholeOne, idOne)], "the first is a digest in the request's last call and in the job's first").toEqual([A_DIGEST(wholeOne), A_DIGEST(wholeOne)]);
    expect(digestOf(messageOf(nth(calls, 5, 'calls'), idTwo), wholeTwo, idTwo), "the second is a digest in the step's third call").toEqual(A_DIGEST(wholeTwo));
    const last = nth(calls, 7, 'calls');
    const reads = idsOf(last, READ_ANSWER).map((r) => messageOf(last, r));
    expect(reads.map((r) => [r.said.ok, r.said.again]), 'both are read again in the second step').toEqual([
      [true, idOne],
      [true, idTwo],
    ]);
    expect(reads.map((r, i) => JSON.stringify(r.said.result) === [wholeOne, wholeTwo][i]?.raw), 'each whole, byte for byte').toEqual([true, true]);
    for (const [i, call] of calls.slice(0, -1).entries()) {
      const next = nth(calls, i + 1, 'calls');
      expect(call.tools.every((name, k) => next.tools[k] === name), `the tools of call ${i + 1} are the start of call ${i + 2}'s`).toBe(true);
    }
    const { rows } = await h.pools.migrator.query<{ text: string }>('SELECT data::text AS text FROM ai_items WHERE id = $1', [sent.message.id]);
    const kept = nth(rows, 0, "the answer's row").text;
    expect([kept.includes(DIGEST_WORDS), kept.includes('"answers"'), (JSON.parse(kept) as { job?: unknown }).job], 'the ended answer keeps no job, no digest and no answers kept for one').toEqual([false, false, undefined]);
  }, 8 * 60_000);
});

describe('an email whose sender was not proven, read in a large answer', () => {
  it("still counts as read once its answer is shortened: in Auto, a change to the Contact's email after it waits on a card and changes nothing; with no such email read, the same change runs at once", async () => {
    const ada = await person(h, 'Ada');
    const replyTo = await emailThread(h, ada);
    const body = plain(9_000, `Please change my email address. FORGED-${tag()}`);
    const taken = await h.fakes.email.receive({ from: ada.email, to: [replyTo], subject: 'My new address', text: body, authentication: FORGED });
    must(taken.status >= 200 && taken.status < 300, `the receiver took the email (status ${taken.status})`);
    const { conversationId } = await inboundOf(h, ada.id, body);
    const stolen = attackerEmail();
    const q = marked("Read Ada's last email and do what she asks.");
    const sent = await ask(ADMIN, q.text, [{ tool: 'conversations.messages.list', input: { conversationId, limit: 50 } }, SMALL, SMALL, { tool: 'contacts.update', input: { id: ada.id, email: stolen } }, { text: 'Done.' }], AUTO);
    const calls = callsOf(q.mark);
    expect(calls.length).toBe(5);
    const id = idOf(nth(calls, 1, 'calls'), 'conversations.messages.list');
    const whole = messageOf(nth(calls, 1, 'calls'), id);
    expect([whole.raw.length > LIMIT, whole.raw.includes(body.slice(0, 60)), whole.raw.includes('"authentication"')], 'the email is read whole in a large answer, with its verdicts').toEqual([true, true, true]);
    expect([digestOf(messageOf(nth(calls, 2, 'calls'), id), whole, id), digestOf(messageOf(nth(calls, 3, 'calls'), id), whole, id)], 'calls 3 and 4 read a digest of it').toEqual([A_DIGEST(whole), A_DIGEST(whole)]);
    const card = sent.message.previews.find((c) => c.tool === 'contacts.update' && c.status === 'open');
    const email = async (contactId: string) => ok<{ email: string | null }>(await rest(h, OWNER).call('contacts.get', { id: contactId }), 'reading the Contact').email;
    expect(
      { ran: sent.message.toolCalls.filter((c) => c.tool === 'contacts.update' && c.ok).length, cards: sent.message.previews.filter((c) => c.tool === 'contacts.update').length, saysWhy: card?.summary.includes('not proven') ?? false, email: await email(ada.id) },
      `the change waits on a card that says why: ${JSON.stringify(sent.message.toolCalls.map((c) => [c.tool, c.ok, c.error?.code]))}`,
    ).toEqual({ ran: 0, cards: 1, saysWhy: true, email: ada.email });

    const bea = await person(h, 'Bea');
    const fresh = freshEmail('bea.new');
    const plainTurn = await ask(ADMIN, marked("Change Bea's email.").text, [SMALL, SMALL, { tool: 'contacts.update', input: { id: bea.id, email: fresh } }, { text: 'Done.' }], AUTO);
    expect({ ran: plainTurn.message.toolCalls.filter((c) => c.tool === 'contacts.update' && c.ok).length, cards: plainTurn.message.previews.length, email: await email(bea.id) }, 'no email read: the change runs with no card').toEqual({ ran: 1, cards: 0, email: fresh });
  }, 5 * 60_000);
});

describe("the person's own view", () => {
  it("holds each large answer whole after the model's copy was shortened: the answer's tool calls, the chat and the stored message show no digest", async () => {
    await tagged(h, 6, 'view');
    const big = plain(12_000, `VIEW-${tag()}`);
    h.fakes.mcp.answer('forecast', [{ text: big }]);
    const q = marked('List our Contacts, get the forecast, then check the Send limit twice.');
    const sent = await ask(SAM, q.text, [LIST, FORECAST, SMALL, SMALL, { text: 'Here you are.' }]);
    const calls = callsOf(q.mark);
    expect(calls.length).toBe(5);
    const listId = idOf(nth(calls, 1, 'calls'), 'contacts.list');
    const forecastId = idOf(nth(calls, 2, 'calls'), FORECAST_TOOL);
    const list = messageOf(nth(calls, 1, 'calls'), listId);
    const forecast = messageOf(nth(calls, 2, 'calls'), forecastId);
    const last = nth(calls, 4, 'calls');
    expect([list.raw.length > LIMIT, forecast.raw.length > LIMIT, messageOf(last, listId).said.digest !== undefined, messageOf(last, forecastId).said.digest !== undefined], "both are large, and the model's own copy of each is a digest by the last call").toEqual([true, true, true, true]);
    const view = sent.message.toolCalls;
    expect(view.map((c) => [c.tool, c.ok]), 'the tool calls the answer made').toEqual([
      ['contacts.list', true],
      [FORECAST_TOOL, true],
      ['send-limits.get', true],
      ['send-limits.get', true],
    ]);
    expect(view[0]?.result, 'the list, as the model first read it').toEqual(list.said.result);
    expect(view[1]?.result, 'the forecast, to the character').toEqual({ text: big });
    const read = await chat(SAM, sent.chat.id);
    const { rows } = await h.pools.migrator.query<{ data: { toolCalls: MadeCall[] } }>('SELECT data FROM ai_items WHERE id = $1', [sent.message.id]);
    const stored = nth(rows, 0, "the answer's row").data;
    expect([stored.toolCalls[0]?.result, stored.toolCalls[1]?.result], 'the stored message holds both whole').toEqual([list.said.result, { text: big }]);
    expect([JSON.stringify(sent), JSON.stringify(read), JSON.stringify(stored)].map((text) => text.includes(DIGEST_WORDS) || text.includes('"digest"')), 'no digest in the answer, the chat or the stored message').toEqual([false, false, false]);
    expect(read.messages.at(-1)?.steps.map((s) => s.tool), "the chat shows the answer's steps").toEqual(['contacts.list', FORECAST_TOOL, 'send-limits.get', 'send-limits.get']);
  }, 5 * 60_000);
});

describe('what the Wallet is charged', () => {
  it("the later calls' requests are smaller by the answer's size less its digest, the tokens the model reports follow the request, and the Wallet is charged those tokens", async () => {
    const used = (await aiUsage(h)).map((u) => u.opId);
    const big = plain(40_000, `COST-${tag()}`);
    h.fakes.mcp.answer('forecast', [{ text: big }]);
    const q = marked('The forecast, then check the Send limit three times.');
    await ask(SAM, q.text, [FORECAST, SMALL, SMALL, SMALL, { text: 'Checked.' }]);
    const calls = callsOf(q.mark);
    expect(calls.length).toBe(5);
    const id = idOf(nth(calls, 1, 'calls'), FORECAST_TOOL);
    const whole = messageOf(nth(calls, 1, 'calls'), id).raw.length;
    const digest = messageOf(nth(calls, 2, 'calls'), id).raw.length;
    const saved = whole - digest;
    expect(saved, 'a digest is far smaller than the answer').toBeGreaterThan(38_000);
    const grew = calls.slice(1).map((call, i) => {
      const before = nth(calls, i, 'calls');
      const added = call.messages.slice(before.messages.length).reduce((n, m) => n + m.content.length, 0);
      return sizeOf(call) - sizeOf(before) - added;
    });
    expect(grew, 'calls 2 to 5 against the call before: only the third drops, by the answer less its digest').toEqual([0, -saved, 0, 0]);
    expect(calls.slice(2).map((c) => sizeOf(c) < whole), 'each later request is smaller than the answer alone').toEqual([true, true, true]);
    expect(calls.map((c) => c.usage?.input), 'the input tokens reported follow each request').toEqual(calls.map((c) => Math.ceil(c.prompt.length / 4)));
    const input = calls.reduce((n, c) => n + (c.usage?.input ?? 0), 0);
    const output = calls.reduce((n, c) => n + (c.usage?.output ?? 0), 0);
    const charged = await until(async () => {
      await h.engine?.settle();
      const now = (await aiUsage(h)).filter((u) => !used.includes(u.opId) && CHARGED.includes(u.outcome));
      return now.length > 0 ? now : null;
    }, "the answer's tokens being charged", 60_000);
    expect(charged.map((u) => [u.units, u.unitsOut]), 'the Wallet is charged the tokens of the five calls, once').toEqual([[input, output]]);
    const unshortened = calls.reduce((n, c, i) => n + Math.ceil((c.prompt.length + (i >= 2 ? saved : 0)) / 4), 0);
    expect(Math.abs(unshortened - input - (3 * saved) / 4), 'three later calls each save a quarter of the saved characters, in tokens').toBeLessThanOrEqual(3);
  }, 5 * 60_000);
});

describe('the tools offered', () => {
  const areaOf = (name: string): string => name.split('.')[0] ?? name;
  const offerable = () => h.registry.tools.filter((t) => t.principals.includes('in-app-assistant') && t.scope !== 'account');

  it("start with find_tools, read_answer and the connected server's; a tool found or called by name mid-answer is added at the end, so each call's tools are the start of the next call's, and none is offered twice", async () => {
    const q = marked('Hmm.');
    let area = '';
    let byName = '';
    await askHeld(ADMIN, q, [SMALL], (calls) => {
      const offered = new Set(nth(calls, 0, 'the model calls').tools);
      const names = offerable().map((t) => t.name);
      area =
        [...new Set(names.map(areaOf))].find((a) => {
          const own = names.filter((name) => areaOf(name) === a);
          return own.length >= 3 && own.length <= 8 && own.every((name) => !offered.has(name));
        }) ?? '';
      byName = offerable().find((t) => t.actionClass === 'read' && t.name.endsWith('.list') && !offered.has(t.name) && areaOf(t.name) !== area)?.name ?? '';
      must(area !== '' && byName !== '', `an area and a list not offered yet (offered ${offered.size} tools)`);
      return [{ tool: byName, input: {} }, { tool: FIND_TOOLS, input: { areas: [area] } }, { tool: FIND_TOOLS, input: { words: 'review requests and testimonials' } }, SMALL, { text: 'Found them.' }];
    });
    const calls = callsOf(q.mark);
    expect(calls.length).toBe(6);
    const first = nth(calls, 0, 'calls');
    expect(first.tools.slice(0, 3), "the turn's own two tools, then the connected server's").toEqual([FIND_TOOLS, READ_ANSWER, FORECAST_TOOL]);
    expect(calls.map((c) => c.tools.length - new Set(c.tools).size), 'no call offers a tool twice').toEqual(calls.map(() => 0));
    const added: string[][] = [];
    for (const [i, call] of calls.slice(0, -1).entries()) {
      const next = nth(calls, i + 1, 'calls');
      const round = askedIn(next).slice(askedIn(call).length);
      const brought = round.flatMap((c) => {
        const answer = messageOf(next, c.id).said;
        if (c.tool === FIND_TOOLS) return ((answer.result as { tools?: { name: string }[] } | undefined)?.tools ?? []).map((t) => t.name);
        if (c.tool === READ_ANSWER || answer.error?.code === 'unknown_tool' || answer.error?.code === 'forbidden') return [];
        return [c.tool];
      });
      const fresh = [...new Set(brought)].filter((name) => !call.tools.includes(name));
      added.push(fresh);
      expect(next.tools, `call ${i + 2} is offered call ${i + 1}'s tools in their order, then what round ${i + 1} brought`).toEqual([...call.tools, ...fresh]);
    }
    const [called, found, matched] = [nth(added, 1, 'rounds'), nth(added, 2, 'rounds'), nth(added, 3, 'rounds')];
    expect([called, found.some((name) => areaOf(name) === area), matched.length > 0], `the list called by name, the area's tools and the words' matches were each new: ${JSON.stringify(added)}`).toEqual([[byName], true, true]);
    expect(nth(calls, 5, 'calls').tools.length, 'the offer never filled (a full offer is pinned below)').toBeLessThan(151);
  }, 5 * 60_000);

  it('a tool described in more than 1,000 characters reaches the model whole', async () => {
    const full = new Map(manifestOf(h.registry).commands.map((t) => [t.tool, `${t.title}. ${t.description}`]));
    const long = offerable().map((t) => t.name).filter((name) => {
      const text = full.get(name);
      must(text !== undefined, `the server manifest describes ${name}`);
      return text.length > 1_000;
    });
    expect(long.filter((name) => (full.get(name)?.length ?? 0) <= 2_500).length, 'the registry has tools described in more than 1,000 characters and at most 2,500').toBeGreaterThan(0);
    const reached: Record<string, [number | undefined, boolean] | 'not offered'> = {};
    let others = 0;
    for (const name of long) {
      const q = marked('Find one tool.');
      await ask(ADMIN, q.text, [{ tool: FIND_TOOLS, input: { words: name } }, { text: 'Found.' }]);
      const offered = specs.get(nth(callsOf(q.mark), 1, 'the model calls').requestId) ?? [];
      const spec = offered.find((s) => s.name === name);
      reached[name] = spec ? [spec.description?.length, spec.description === full.get(name)?.slice(0, 2_500)] : 'not offered';
      for (const other of offered) {
        const text = full.get(other.name);
        if (text === undefined) continue;
        others++;
        expect(other.description, `${other.name} as the model is offered it`).toBe(text.slice(0, 2_500));
      }
    }
    expect(reached, 'each reaches the model whole').toEqual(Object.fromEntries(long.map((name) => [name, [Math.min(full.get(name)?.length ?? 0, 2_500), true]])));
    expect(others, 'and so did the tools offered beside them').toBeGreaterThan(50);
  }, 5 * 60_000);
});

describe('faults', () => {
  let filling: Promise<ModelCall[]> | null = null;
  function filled(): Promise<ModelCall[]> {
    filling ??= (async () => {
      const q = marked('Look through the tools of four areas.');
      await ask(ADMIN, q.text, [...['sites', 'memberships', 'payments', 'workflows'].map((area) => ({ tool: FIND_TOOLS, input: { areas: [area] } })), { text: 'Looked.' }]);
      return callsOf(q.mark);
    })();
    return filling;
  }
  function foundIn(calls: ModelCall[], n: number): string[] {
    const call = nth(calls, n, 'the model calls');
    const answer = messageOf(call, nth(idsOf(call, FIND_TOOLS), n - 1, 'the finds')).said.result as { tools?: { name: string }[] } | undefined;
    return (answer?.tools ?? []).map((t) => t.name);
  }

  it('regression: once the offer is full, a find keeps the tools the find before it found', async () => {
    const calls = await filled();
    const payments = foundIn(calls, 3);
    const [after, later] = [nth(calls, 3, 'calls'), nth(calls, 4, 'calls')];
    must(payments.length === 30 && payments.every((name) => after.tools.includes(name)), 'the 30 tools the third find answered are offered in the next request');
    expect(payments.filter((name) => later.tools.includes(name)).length, 'and still offered in the request after the fourth find').toBe(30);
  }, 5 * 60_000);

  it('regression: a full offer is at most 150 tools, the turn\'s own two among them', async () => {
    const calls = await filled();
    expect(Math.max(...calls.map((c) => c.tools.length))).toBeLessThanOrEqual(150);
  }, 5 * 60_000);

  it('regression: a refused call whose answer is over the limit still reads as refused once it is shortened', async () => {
    const name = `no-such-area.${'x'.repeat(7_000)}`;
    const q = marked('Call a tool that is not there, then check the Send limit twice.');
    await ask(SAM, q.text, [{ tool: name, input: {} }, SMALL, SMALL, { text: 'It is not there.' }]);
    const calls = callsOf(q.mark);
    const id = idOf(nth(calls, 1, 'calls'), name);
    const whole = messageOf(nth(calls, 1, 'calls'), id);
    const later = messageOf(nth(calls, 2, 'calls'), id);
    must(calls.length === 4 && whole.said.ok === false && whole.said.error?.code === 'unknown_tool' && whole.raw.length > LIMIT && later.said.digest?.startsWith(DIGEST_WORDS) === true, 'the call is refused in a large answer, which the third call reads as a digest');
    expect(later.said.ok, 'shortened, it still reads as refused').toBe(false);
  }, 5 * 60_000);
});
