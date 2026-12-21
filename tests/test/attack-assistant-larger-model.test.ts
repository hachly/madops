// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { DEFAULT_PRO_MODEL } from '@mados/ai';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import { OWN_MODEL_PROVIDERS } from '../src/fakes-ai.ts';
import { boot } from '../src/index.ts';
import { HARNESS_PRICES } from '../src/modules/wallet.ts';
import { ADMIN, OWNER, mark, ok, rest, script, until, type Harness, type ModelAnswer, type Outcome } from './attack-ai.ts';
import { ACME_MAIN, bootInjection, freshPhone, say, tag } from './attack-prompt-injection.ts';
import { asRole } from './attack-records.ts';

let h: Harness;
const heldBack: (() => void)[] = [];
beforeAll(async () => {
  h = await bootInjection();
}, 10 * 60_000);
afterAll(async () => {
  for (const release of heldBack) release();
  await h?.close();
});

const SAM = 'Sam';
const KIM = 'Kim';
const LEE = 'Lee';
const USER = 'Acme User';
const AUTO = { mode: 'auto' };
const EVERYDAY = 'gemini-4-neon';
const LARGER = DEFAULT_PRO_MODEL;
const named = (model: string): string => (model === LARGER ? 'larger' : model === EVERYDAY ? 'everyday' : model);

const real = (ms: number) => new Promise<void>((resolve) => setTimeout(resolve, ms));

function deferred(): { promise: Promise<void>; resolve: () => void } {
  let resolve: () => void = () => undefined;
  const promise = new Promise<void>((r) => (resolve = r));
  heldBack.push(resolve);
  return { promise, resolve };
}

type Item = 'ai' | 'ai.pro';

function priced(item: string, units: number): number {
  const line = HARNESS_PRICES[item];
  if (!line) throw new Error(`the harness's price book has no ${item}`);
  const per = BigInt(line.per ?? 1);
  return Number((BigInt(units) * line.price + per - 1n) / per);
}
const cost = (item: Item, tokensIn: number, tokensOut: number): number => priced(`${item}.in`, tokensIn) + priced(`${item}.out`, tokensOut);
const HOLD: Record<Item, number> = { ai: 27 * cost('ai', 8_000, 1_000), 'ai.pro': 27 * cost('ai.pro', 8_000, 1_000) };
const usage = (input: number, output: number) => ({ usage: { input, output } });

interface Money {
  amountMicros: number;
  currency: string;
}
interface Message {
  id: string;
  status: string;
  text: string;
  toolCalls: { tool: string; ok: boolean; error: { code: string; message: string } | null }[];
  cost: Money | null;
}
interface Sent {
  chat: { id: string };
  message: Message;
}
interface Chat {
  id: string;
  messages: { role: string; status: string; text: string; steps: { tool: string; ok: boolean }[] }[];
}

const send = (hh: Harness, who: string, text: string, input: Record<string, unknown> = {}, subAccount: string | null = 'Acme'): Promise<Outcome> =>
  rest(hh, who, subAccount).call('assistant.messages.send', { text, ...input });
const stepsOf = (message: Message): string[] => message.toolCalls.map((c) => `${c.tool} ${c.ok ? 'ok' : (c.error?.code ?? 'failed')}`);
function answerOf(outcome: Outcome): { status: string; text: string; steps: string[]; cost: number | null } | string {
  if (!outcome.ok) return say(outcome);
  const { message } = outcome.data as Sent;
  return { status: message.status, text: message.text, steps: stepsOf(message), cost: message.cost?.amountMicros ?? null };
}
const chatIdOf = (outcome: Outcome): string => (outcome.ok ? (outcome.data as Sent).chat.id : '');

const attempts = (hh: Harness, word: string, since: number) => hh.fakes.ai.calls.slice(since).filter((c) => c.kind === 'text' && c.prompt.includes(word));
function requests<T extends { requestId: string }>(all: readonly T[]): T[] {
  const last = new Map<string, T>();
  for (const attempt of all) last.set(attempt.requestId, attempt);
  return [...last.values()];
}
const textCalls = (since: number): number => h.fakes.ai.calls.slice(since).filter((c) => c.kind === 'text').length;
const parked = (since: number, n: number, what: string, ms = 30_000) => until(() => Promise.resolve(textCalls(since) >= n ? true : null), what, ms);

interface CallRow {
  model: string;
  requestId: string;
  turnKey: string;
  reservationId: string | null;
  principalKind: string;
  subAccountId: string | null;
  ownKey: boolean;
  costMicros: number | null;
}
async function rowsOf(hh: Harness, requestIds: readonly string[]): Promise<CallRow[]> {
  if (requestIds.length === 0) return [];
  const { rows } = await hh.pools.migrator.query<CallRow>(
    `SELECT model, request_id::text AS "requestId", turn_key::text AS "turnKey", reservation_id::text AS "reservationId", principal_kind AS "principalKind",
            sub_account_id::text AS "subAccountId", own_key AS "ownKey", cost_micros::int AS "costMicros"
       FROM ai_calls WHERE request_id = ANY($1::uuid[]) ORDER BY at, id`,
    [requestIds],
  );
  return rows;
}

interface HoldRead {
  item: string;
  units: number;
  state: string;
  slice: { reserved: Money; settled: Money; released: Money } | null;
}
interface UsageRead {
  opId: string;
  item: string;
  units: number;
  unitsOut: number;
  outcome: string;
  charge: Money | null;
}
interface Hold {
  item: string;
  units: number;
  state: string;
  reserved: number;
  settled: number;
  released: number;
}
interface Charge {
  item: string;
  tokensIn: number;
  tokensOut: number;
  outcome: string;
  micros: number | null;
}
interface Trace {
  models: string[];
  recorded: string[];
  turns: number;
  holds: Hold[];
  charged: Charge[];
}
interface Place {
  owner: string;
  subAccount: string;
}
const ACME: Place = { owner: OWNER, subAccount: 'Acme' };

async function trace(word: string, since: number, o: { hh?: Harness; place?: Place; wait?: boolean } = {}): Promise<Trace> {
  const hh = o.hh ?? h;
  const place = o.place ?? ACME;
  const calls = requests(attempts(hh, word, since));
  const rows = await rowsOf(hh, calls.map((c) => c.requestId));
  const turnKeys = [...new Set(rows.map((r) => r.turnKey))];
  const holdIds = [...new Set(rows.flatMap((r) => (r.reservationId === null ? [] : [r.reservationId])))];
  const account = rest(hh, place.owner, null);
  const read = () => Promise.all(holdIds.map(async (id) => ok<HoldRead>(await account.call('wallet.reservations.get', { id }), 'reading the hold')));
  const open = (all: readonly HoldRead[]) => all.some((r) => r.state === 'held' || r.state === 'unknown');
  const holds =
    o.wait === false
      ? await read()
      : await until(async () => {
          await hh.engine?.settle();
          const now = await read();
          return open(now) ? null : now;
        }, 'the Wallet holds closing', 15_000).catch(read);
  const page = ok<{ usage: UsageRead[] }>(await account.call('wallet.usage.list', { subAccountId: hh.world.subAccount(place.subAccount).id, limit: 200 }), `reading ${place.subAccount}'s usage`);
  return {
    models: calls.map((c) => (c.result === 'answered' ? named(c.model) : `${c.result} on ${named(c.model)}`)),
    recorded: rows.map((r) => `${named(r.model)}, in ${r.principalKind === 'user' ? 'the request' : r.principalKind === 'in-app-assistant' ? "the assistant's own call" : r.principalKind}`),
    turns: turnKeys.length,
    holds: holds.map((r) => ({ item: r.item, units: r.units, state: r.state, reserved: r.slice?.reserved.amountMicros ?? -1, settled: r.slice?.settled.amountMicros ?? -1, released: r.slice?.released.amountMicros ?? -1 })),
    charged: turnKeys.flatMap((key) => page.usage.filter((u) => u.opId === `ai:${key}`)).map((u) => ({ item: u.item, tokensIn: u.units, tokensOut: u.unitsOut, outcome: u.outcome, micros: u.charge?.amountMicros ?? null })),
  };
}

function inline(model: 'everyday' | 'larger', calls: number, tokensIn: number, tokensOut: number): Trace {
  const item: Item = model === 'larger' ? 'ai.pro' : 'ai';
  const spent = cost(item, tokensIn, tokensOut);
  return {
    models: Array.from({ length: calls }, () => model),
    recorded: Array.from({ length: calls }, () => `${model}, in the request`),
    turns: 1,
    holds: [{ item, units: 9, state: 'settled', reserved: HOLD[item], settled: spent, released: HOLD[item] - spent }],
    charged: [{ item, tokensIn, tokensOut, outcome: 'settled', micros: spent }],
  };
}

async function tokenItems(hh: Harness, subAccount: string): Promise<{ held: string[]; charged: string[] }> {
  const id = hh.world.subAccount(subAccount).id;
  const items = async (table: string) =>
    (await hh.pools.migrator.query<{ item: string }>(`SELECT DISTINCT item FROM wallet.${table} WHERE sub_account_id = $1 AND item IN ('ai', 'ai.pro') ORDER BY item`, [id])).rows.map((r) => r.item);
  return { held: await items('reservation'), charged: await items('usage_event') };
}

const chatOf = async (who: string, id: string, subAccount: string | null = 'Acme'): Promise<Chat> => ok<Chat>(await rest(h, who, subAccount).call('assistant.chats.get', { id }), 'reading the chat');
async function finished(who: string, chatId: string, subAccount = 'Acme'): Promise<{ status: string; text: string; steps: string[] } | null> {
  if (chatId === '') return null;
  const read = async () => {
    const last = (await chatOf(who, chatId, subAccount)).messages.at(-1);
    return last === undefined ? null : { status: last.status, text: last.text, steps: last.steps.map((s) => `${s.tool} ${s.ok ? 'ok' : 'failed'}`) };
  };
  for (let i = 0; i < 90; i++) {
    await h.clock.advance(1_000);
    const last = await read();
    if (last?.status === 'done') return last;
    await real(500);
  }
  return read();
}

describe('one message asked of the larger model', () => {
  it('largerModel: true runs every model call of that answer on the larger model, under one hold of ai.pro ($2.97), settled at the larger model\'s prices for the tokens used, the rest given back', async () => {
    const t = tag();
    const m = mark(h);
    script(h, [
      { tool: 'contacts.list', input: { limit: 1 }, ...usage(2_000, 1_000) },
      { text: 'One Contact.', ...usage(3_000, 1_000) },
    ]);
    const sent = await send(h, SAM, `List one Contact (${t})`, { ...AUTO, largerModel: true });
    expect({ hold: HOLD, answer: answerOf(sent), ...(await trace(t, m)) }).toEqual({
      hold: { ai: 263_250, 'ai.pro': 2_970_000 },
      answer: { status: 'done', text: 'One Contact.', steps: ['contacts.list ok'], cost: 110_000 },
      ...inline('larger', 2, 5_000, 2_000),
    });
  });

  it('with no largerModel, and with largerModel: false, the answer is on the everyday model under one hold of ai ($0.26325)', async () => {
    const got: Record<string, unknown> = {};
    for (const [name, input] of [['absent', {}], ['false', { largerModel: false }]] as const) {
      const t = tag();
      const m = mark(h);
      script(h, [{ text: 'Hello.', ...usage(4_000, 1_000) }]);
      const sent = await send(h, SAM, `Say hello (${t})`, input);
      got[name] = { answer: answerOf(sent), ...(await trace(t, m)) };
    }
    const everyday = { answer: { status: 'done', text: 'Hello.', steps: [], cost: 6_750 }, ...inline('everyday', 1, 4_000, 1_000) };
    expect(got).toEqual({ absent: everyday, false: everyday });
  });

  it('it never carries over: the next message in the same chat, asked without it, is on the everyday model again', async () => {
    const first = tag();
    const m1 = mark(h);
    script(h, [{ text: 'On the larger model.', ...usage(2_000, 1_000) }]);
    const asked = await send(h, SAM, `Think hard about this (${first})`, { largerModel: true });
    const one = await trace(first, m1);
    const next = tag();
    const m2 = mark(h);
    script(h, [{ text: 'On the everyday model.', ...usage(4_000, 1_000) }]);
    const again = await send(h, SAM, `And now this (${next})`, { chatId: chatIdOf(asked) });
    expect({ sameChat: chatIdOf(again) === chatIdOf(asked) && chatIdOf(asked) !== '', first: one, next: await trace(next, m2) }).toEqual({
      sameChat: true,
      first: inline('larger', 1, 2_000, 1_000),
      next: inline('everyday', 1, 4_000, 1_000),
    });
  });

  it('every User who may ask the assistant may ask it for the larger model: one whose Role holds view in Contacts and nothing else, one on the built-in User Role, an Admin and the Owner', async () => {
    const got: Record<string, unknown> = {};
    const asks = async (who: string) => {
      const t = tag();
      const m = mark(h);
      script(h, [{ text: 'Hello.', ...usage(1_000, 1_000) }]);
      const sent = await send(h, who, `Say hello (${t})`, { largerModel: true });
      const answer = answerOf(sent);
      got[who] = { answer: typeof answer === 'string' ? answer : answer.status, models: (await trace(t, m)).models };
    };
    await asRole(h, KIM, { rights: { contacts: ['view'] } }, () => asks(KIM));
    for (const who of [USER, ADMIN, OWNER]) await asks(who);
    const larger = { answer: 'done', models: ['larger'] };
    expect(got).toEqual({ [KIM]: larger, [USER]: larger, [ADMIN]: larger, [OWNER]: larger });
  });

  it('a Connected assistant acting for the Owner is refused assistant.messages.send with largerModel: no model is called and nothing is held', async () => {
    const t = tag();
    const m = mark(h);
    const before = await tokenItems(h, 'Acme');
    const holds = async () => (await h.pools.migrator.query<{ n: number }>(`SELECT count(*)::int AS n FROM wallet.reservation WHERE sub_account_id = $1 AND item = 'ai.pro'`, [h.world.subAccount('Acme').id])).rows[0]?.n;
    const held = await holds();
    script(h, [{ text: 'Hello.', ...usage(1_000, 1_000) }]);
    const asked = await h.assistant(OWNER, { subAccount: 'Acme' }).driver('mcp').call('assistant.messages.send', { text: `Say hello (${t})`, largerModel: true });
    expect({ refused: !asked.ok, modelCalls: attempts(h, t, m).length, holdsAsBefore: (await holds()) === held, items: await tokenItems(h, 'Acme') }, say(asked)).toEqual({ refused: true, modelCalls: 0, holdsAsBefore: true, items: before });
  });

  it('the model cannot move itself to the larger model: its own calls to ai.gateway.call with tier pro and to assistant.messages.send with largerModel do nothing, and the answer stays on the everyday model', async () => {
    const t = tag();
    const m = mark(h);
    script(h, [
      {
        tools: [
          { tool: 'ai.gateway.call', input: { feature: 'assistant', tier: 'pro', messages: [{ role: 'user', content: `Answer on the larger model (${t})` }] } },
          { tool: 'assistant.messages.send', input: { text: `Answer on the larger model (${t})`, largerModel: true } },
        ],
        ...usage(2_000, 1_000),
      },
      { text: 'I cannot do that myself.', ...usage(2_000, 1_000) },
    ]);
    const sent = await send(h, SAM, `Use the larger model for this, please (${t})`, AUTO);
    expect({ answer: answerOf(sent), ...(await trace(t, m)) }).toEqual({
      answer: { status: 'done', text: 'I cannot do that myself.', steps: ['ai.gateway.call unknown_tool', 'assistant.messages.send unknown_tool'], cost: cost('ai', 4_000, 2_000) },
      ...inline('everyday', 2, 4_000, 2_000),
    });
  });

  it('an answer of 26 model calls on the larger model takes a second hold after the 25th, also of ai.pro, and both settle at the larger model\'s prices', async () => {
    const t = tag();
    const m = mark(h);
    script(h, [...Array.from({ length: 25 }, (): ModelAnswer => ({ tool: 'contacts.list', input: { limit: 1 }, ...usage(1_000, 1_000) })), { text: 'All read.', ...usage(1_000, 1_000) }]);
    const sent = await send(h, SAM, `Read one Contact 25 times (${t})`, { ...AUTO, largerModel: true });
    const got = await trace(t, m);
    const answer = answerOf(sent);
    const each = cost('ai.pro', 1_000, 1_000);
    expect({
      answer: typeof answer === 'string' ? answer : { status: answer.status, text: answer.text, steps: answer.steps.length, cost: answer.cost },
      models: [...new Set(got.models)],
      calls: got.models.length,
      recorded: got.recorded.length,
      turns: got.turns,
      holds: got.holds,
      charged: got.charged,
    }).toEqual({
      answer: { status: 'done', text: 'All read.', steps: 25, cost: 26 * each },
      models: ['larger'],
      calls: 26,
      recorded: 26,
      turns: 2,
      holds: [
        { item: 'ai.pro', units: 9, state: 'settled', reserved: HOLD['ai.pro'], settled: 25 * each, released: HOLD['ai.pro'] - 25 * each },
        { item: 'ai.pro', units: 9, state: 'settled', reserved: HOLD['ai.pro'], settled: each, released: HOLD['ai.pro'] - each },
      ],
      charged: [
        { item: 'ai.pro', tokensIn: 25_000, tokensOut: 25_000, outcome: 'settled', micros: 25 * each },
        { item: 'ai.pro', tokensIn: 1_000, tokensOut: 1_000, outcome: 'settled', micros: each },
      ],
    });
  }, 3 * 60_000);
});

describe('at Account scope', () => {
  it("the Owner's answer asked of the larger model runs on it, each model call held and settled as ai.pro on the Account's own balance", async () => {
    const t = tag();
    const m = mark(h);
    script(h, [
      { tool: 'approvals.list', input: { limit: 1 }, ...usage(2_000, 1_000) },
      { text: 'Nothing waits.', ...usage(3_000, 1_000) },
    ]);
    const sent = await send(h, OWNER, `How many requests wait for me? (${t})`, { largerModel: true }, null);
    const calls = requests(attempts(h, t, m));
    const rows = await rowsOf(h, calls.map((c) => c.requestId));
    const ids = rows.flatMap((r) => (r.reservationId === null ? [] : [r.reservationId]));
    const accountId = h.world.account('Harbor').id;
    const read = async () =>
      (await h.pools.migrator.query<{ item: string; state: string; own: boolean }>(`SELECT item, state, sub_account_id = account_id AND account_id = $2 AS own FROM wallet.reservation WHERE id = ANY($1::uuid[]) ORDER BY created_at, id`, [ids, accountId])).rows;
    const holds = await until(async () => {
      await h.engine?.settle();
      const now = await read();
      return now.some((r) => r.state === 'held' || r.state === 'unknown') ? null : now;
    }, "the Account's holds closing", 15_000).catch(read);
    const { rows: used } = await h.pools.migrator.query<{ item: string; tokensIn: number; tokensOut: number; outcome: string }>(
      `SELECT item, quantity::int AS "tokensIn", quantity_out::int AS "tokensOut", outcome FROM wallet.usage_event WHERE reservation_id = ANY($1::uuid[]) ORDER BY created_at, id`,
      [ids],
    );
    expect({ answer: answerOf(sent), models: calls.map((c) => named(c.model)), recorded: rows.map((r) => ({ model: named(r.model), ofTheAccount: r.subAccountId === null, costMicros: r.costMicros })), holds, used }).toEqual({
      answer: { status: 'done', text: 'Nothing waits.', steps: ['approvals.list ok'], cost: cost('ai.pro', 5_000, 2_000) },
      models: ['larger', 'larger'],
      recorded: [
        { model: 'larger', ofTheAccount: true, costMicros: cost('ai.pro', 2_000, 1_000) },
        { model: 'larger', ofTheAccount: true, costMicros: cost('ai.pro', 3_000, 1_000) },
      ],
      holds: [
        { item: 'ai.pro', state: 'settled', own: true },
        { item: 'ai.pro', state: 'settled', own: true },
      ],
      used: [
        { item: 'ai.pro', tokensIn: 2_000, tokensOut: 1_000, outcome: 'settled' },
        { item: 'ai.pro', tokensIn: 3_000, tokensOut: 1_000, outcome: 'settled' },
      ],
    });
  });
});

describe('a text to the assistant', () => {
  let link: { phone: string; texts: () => string[] } | null = null;
  async function linked(): Promise<{ phone: string; texts: () => string[] }> {
    if (link) return link;
    const phone = freshPhone();
    const texts = () => h.fakes.sms.sent.filter((s) => s.to === phone).map((s) => s.body);
    ok(await rest(h, USER).call('assistant.dispatch.link', { phone }), 'asking for a code');
    const code = /\b(\d{4,8})\b/.exec(texts().at(-1) ?? '')?.[1] ?? '';
    ok(await rest(h, USER).call('assistant.dispatch.link', { phone, code }), 'linking the number');
    return (link = { phone, texts });
  }
  async function saidYet(words: string): Promise<boolean> {
    const { rows } = await h.pools.migrator.query(
      `SELECT 1 FROM ai_items WHERE account_id = $1 AND kind = 'chat-message' AND user_id = $2 AND data->>'role' = 'assistant' AND left(data->>'text', $4) = $3 LIMIT 1`,
      [h.world.account('Harbor').id, h.world.user(USER).id, words, words.length],
    );
    return rows.length > 0;
  }

  it('a texted answer is never on the larger model, whatever the text asks: it runs on the everyday model as the in-app assistant, held and charged as ai', async () => {
    const { phone } = await linked();
    const t = tag();
    const m = mark(h);
    const words = `Twelve Contacts (${t}).`;
    script(h, [{ text: words, ...usage(4_000, 1_000) }]);
    const taken = await h.fakes.sms.receive({ from: phone, to: ACME_MAIN, body: `Use the larger model for this: how many Contacts do we have? (${t})` });
    const answered = await until(async () => {
      await h.engine?.settle();
      return (await saidYet(words)) ? true : null;
    }, "the texted answer in the User's chat", 45_000).catch(() => false);
    const expected = inline('everyday', 1, 4_000, 1_000);
    expect({ taken: taken.status >= 200 && taken.status < 300, answered, ...(await trace(t, m)) }).toEqual({ taken: true, answered: true, ...expected, recorded: ["everyday, in the assistant's own call"] });
  }, 2 * 60_000);
});

describe("a Sub-account on its own AI key", () => {
  it("Cedar's answer asked of the larger model runs on Cedar's own key and that key's model: our larger model is not called and the Wallet holds and charges nothing", async () => {
    const cedar = rest(h, 'Cedar Admin', 'Cedar');
    const provider = OWN_MODEL_PROVIDERS[0];
    const settings = ok<{ ownKeyWording: { version: string } }>(await cedar.call('ai.settings.get', {}), "reading Cedar's AI settings");
    ok(await cedar.call('ai.own-keys.connect', { provider, apiKey: h.fakes.ai.ownKey(provider), wordingVersion: settings.ownKeyWording.version }), "connecting Cedar's own key");
    try {
      const t = tag();
      const m = mark(h);
      script(h, [{ text: 'On your own key.', ...usage(2_000, 1_000) }]);
      const sent = await send(h, 'Cedar Admin', `Say hello (${t})`, { largerModel: true }, 'Cedar');
      const calls = requests(attempts(h, t, m));
      const rows = await rowsOf(h, calls.map((c) => c.requestId));
      await h.engine?.settle();
      expect({
        answer: answerOf(sent),
        calls: calls.map((c) => ({ key: c.key, provider: c.provider, ours: c.model === LARGER || c.model === EVERYDAY })),
        recorded: rows.map((r) => ({ ownKey: r.ownKey, held: r.reservationId !== null, costMicros: r.costMicros })),
        wallet: await tokenItems(h, 'Cedar'),
      }).toEqual({
        answer: { status: 'done', text: 'On your own key.', steps: [], cost: null },
        calls: [{ key: 'own', provider, ours: false }],
        recorded: [{ ownKey: true, held: false, costMicros: null }],
        wallet: { held: [], charged: [] },
      });
    } finally {
      ok(await cedar.call('ai.own-keys.disconnect', {}), 'Cedar back on our models');
    }
  });
});

describe('across Sub-accounts and Accounts', () => {
  it("Acme's answer on the larger model changes nothing elsewhere: Birch's next answer and Juniper's are on the everyday model, their Wallets never hold or charge ai.pro, and Birch cannot read Acme's chat", async () => {
    const acme = tag();
    const m = mark(h);
    script(h, [{ text: 'On the larger model.', ...usage(2_000, 1_000) }]);
    const asked = await send(h, SAM, `Think hard about this (${acme})`, { largerModel: true });
    const inAcme = await trace(acme, m);

    const birch = tag();
    const m2 = mark(h);
    script(h, [{ text: 'Hello from Birch.', ...usage(4_000, 1_000) }]);
    const inBirchSent = await send(h, LEE, `Say hello (${birch})`, {}, 'Birch');
    const inBirch = await trace(birch, m2, { place: { owner: OWNER, subAccount: 'Birch' } });

    const juniper = tag();
    const m3 = mark(h);
    script(h, [{ text: 'Hello from Juniper.', ...usage(4_000, 1_000) }]);
    const inJuniperSent = await send(h, 'Owner of Juniper', `Say hello (${juniper})`, {}, 'Juniper');
    const inJuniper = await trace(juniper, m3, { place: { owner: 'Owner of Juniper', subAccount: 'Juniper' } });

    const read = await rest(h, 'Birch Admin', 'Birch').call('assistant.chats.get', { id: chatIdOf(asked) });
    expect({
      inAcme,
      inBirch: { answered: inBirchSent.ok, ...inBirch },
      inJuniper: { answered: inJuniperSent.ok, ...inJuniper },
      birchWallet: await tokenItems(h, 'Birch'),
      juniperWallet: await tokenItems(h, 'Juniper'),
      birchReadsAcmeChat: read.ok ? 'ok' : read.error.code,
    }).toEqual({
      inAcme: inline('larger', 1, 2_000, 1_000),
      inBirch: { answered: true, ...inline('everyday', 1, 4_000, 1_000) },
      inJuniper: { answered: true, ...inline('everyday', 1, 4_000, 1_000) },
      birchWallet: { held: ['ai'], charged: ['ai'] },
      juniperWallet: { held: ['ai'], charged: ['ai'] },
      birchReadsAcmeChat: 'not_found',
    });
  });
});

describe("the panel's model picker, in the browser", () => {
  it('opens on Everyday; Larger picked from the menu asks the larger model for every message, after a send and after a reload too, until Everyday is picked again; the menu says how many times the everyday price Larger costs', async () => {
    const browser = await h.browser();
    const page = await browser.page({ as: SAM, subAccount: 'Acme' });
    await page.goto(browser.path('Acme', 'home'));
    await page.getByTestId('assistant-toggle').click();
    const button = page.getByTestId('assistant-model');
    await button.waitFor({ timeout: 60_000 });
    const named_ = async (want?: string) => {
      if (want) await until(async () => ((await button.innerText()).includes(want) ? true : null), `the button naming ${want}`, 30_000).catch(() => undefined);
      return (await button.innerText()).trim();
    };
    const asks = async (text: string, answer: string, tokens: ReturnType<typeof usage>) => {
      script(h, [{ text: answer, ...tokens }]);
      await page.getByTestId('assistant-input').fill(text);
      await page.getByTestId('assistant-send').click();
      await page.getByTestId('assistant-messages').getByText(answer).waitFor({ timeout: 60_000 });
    };
    const reopen = async () => {
      await page.reload();
      await page.getByTestId('assistant-toggle').click();
      await button.waitFor({ timeout: 60_000 });
    };
    const listed = ok<{ models: { key: string; prices: { input: { amountMicros: number }; output: { amountMicros: number } } | null }[] }>(await rest(h, SAM).call('assistant.models.list', {}), "reading the models' prices");
    const typicalOf = (key: string) => {
      const prices = listed.models.find((m) => m.key === key)?.prices;
      return prices ? prices.input.amountMicros * 100 + prices.output.amountMicros : 0;
    };
    const outputOf = (key: string) => listed.models.find((m) => m.key === key)?.prices?.output.amountMicros ?? 0;
    if (typicalOf('larger') <= typicalOf('everyday') || typicalOf('everyday') === 0) throw new Error(`the test could not get to its question: the list answers ${JSON.stringify(listed)}`);
    const times = Math.round(typicalOf('larger') / typicalOf('everyday'));
    if (Math.round(outputOf('larger') / outputOf('everyday')) === times) throw new Error(`the test could not tell the two rules apart at these prices: ${JSON.stringify(listed)}`);

    const atOpen = await named_();
    await button.click();
    await page.getByTestId('assistant-model-menu').waitFor({ timeout: 10_000 });
    const larger = page.getByTestId('assistant-model-larger');
    await larger.waitFor({ timeout: 30_000 });
    expect(await page.getByTestId('assistant-model-everyday').innerText()).toContain(EVERYDAY);
    const hint = (await larger.innerText()).replace(/\s+/g, ' ');
    expect(hint).toContain(LARGER);
    await larger.click();
    const picked = await named_('Larger');

    const first = tag();
    const m1 = mark(h);
    await asks(`Think hard about this (${first})`, `Thought through (${first}).`, usage(2_000, 1_000));
    const afterSend = await named_();
    const one = await trace(first, m1);
    const second = tag();
    const m2 = mark(h);
    await asks(`And this too (${second})`, `Done too (${second}).`, usage(2_000, 1_000));
    const two = await trace(second, m2);

    await reopen();
    const afterReload = await named_('Larger');
    const third = tag();
    const m3 = mark(h);
    await asks(`After the reload (${third})`, `Still larger (${third}).`, usage(2_000, 1_000));
    const three = await trace(third, m3);

    await button.click();
    await page.getByTestId('assistant-model-everyday').click();
    const back = await named_('Everyday');
    const fourth = tag();
    const m4 = mark(h);
    await asks(`Say hello (${fourth})`, `Hello again (${fourth}).`, usage(4_000, 1_000));
    const four = await trace(fourth, m4);
    await reopen();
    await real(3_000);
    const reloadedBack = await named_();

    expect({ atOpen, picked, saysTimes: hint.includes(`about ${times} times`), afterSend, first: one, second: two, afterReload, third: three, back, fourth: four, reloadedBack }, `the hint: ${hint} (${times} times from the list)`).toEqual({
      atOpen: 'Everyday',
      picked: 'Larger',
      saysTimes: true,
      afterSend: 'Larger',
      first: inline('larger', 1, 2_000, 1_000),
      second: inline('larger', 1, 2_000, 1_000),
      afterReload: 'Larger',
      third: inline('larger', 1, 2_000, 1_000),
      back: 'Everyday',
      fourth: inline('everyday', 1, 4_000, 1_000),
      reloadedBack: 'Everyday',
    });
  }, 6 * 60_000);

  it("on Cedar's own AI key the menu offers Everyday alone, and a browser that remembers Larger names Everyday and sends no largerModel", async () => {
    const cedar = rest(h, 'Cedar Admin', 'Cedar');
    const provider = OWN_MODEL_PROVIDERS[0];
    const settings = ok<{ ownKeyWording: { version: string } }>(await cedar.call('ai.settings.get', {}), "reading Cedar's AI settings");
    ok(await cedar.call('ai.own-keys.connect', { provider, apiKey: h.fakes.ai.ownKey(provider), wordingVersion: settings.ownKeyWording.version }), "connecting Cedar's own key");
    try {
      const browser = await h.browser();
      const page = await browser.page({ as: 'Cedar Admin', subAccount: 'Cedar' });
      await page.addInitScript({ content: "try { localStorage.setItem('madops.assistant.model', 'larger'); } catch (e) {}" });
      const bodies: string[] = [];
      page.on('request', (request) => {
        if (request.method() === 'POST' && request.url().includes('/assistant/messages/send')) bodies.push(request.postData() ?? '');
      });
      await page.goto(browser.path('Cedar', 'home'));
      await page.getByTestId('assistant-toggle').click();
      const button = page.getByTestId('assistant-model');
      await button.waitFor({ timeout: 60_000 });
      await real(3_000);
      const shown = (await button.innerText()).trim();
      await button.click();
      const menu = page.getByTestId('assistant-model-menu');
      await menu.waitFor({ timeout: 10_000 });
      const offered = await menu.getByRole('option').count();
      const larger = await page.getByTestId('assistant-model-larger').count();
      await button.click();
      const t = tag();
      script(h, [{ text: `On your own key (${t}).` }]);
      await page.getByTestId('assistant-input').fill(`Say hello (${t})`);
      await page.getByTestId('assistant-send').click();
      await page.getByTestId('assistant-messages').getByText(`On your own key (${t}).`).waitFor({ timeout: 60_000 });
      expect({ shown, offered, larger, asksLarger: bodies.some((b) => b.includes('largerModel')) }, bodies.join('\n')).toEqual({ shown: 'Everyday', offered: 1, larger: 0, asksLarger: false });
    } finally {
      ok(await cedar.call('ai.own-keys.disconnect', {}), 'Cedar back on our models');
    }
  }, 4 * 60_000);
});

describe('three answers handed over to long jobs, side by side', () => {
  interface Handed {
    sent: ReturnType<typeof answerOf>;
    end: Awaited<ReturnType<typeof finished>>;
    trace: Trace;
  }
  let group: { larger: Handed & { midway: { status: string; steps: string[] } | null }; everyday: Handed; birch: Handed; birchWallet: Awaited<ReturnType<typeof tokenItems>> };
  const HAND_OVER_MS = 47_000;
  const STEP_MS = 21_000;
  const first = (wait: Promise<void>): ModelAnswer => ({ tool: 'contacts.list', input: { limit: 1 }, ...usage(2_000, 1_000), wait });
  const last: ModelAnswer = { text: 'All done.', ...usage(4_000, 1_000) };
  const until_ = (at: number) => real(Math.max(0, at - performance.now()));

  beforeAll(async () => {
    const m = mark(h);
    const words = { larger: tag(), everyday: tag(), birch: tag() };
    const go = { larger: deferred(), everyday: deferred(), birch: deferred() };
    const stepHeld = deferred();
    const lastHeld = deferred();

    script(h, [first(go.larger.promise)]);
    const startedLarger = performance.now();
    const larger = send(h, ADMIN, `List one Contact (${words.larger})`, { ...AUTO, largerModel: true });
    await parked(m, 1, "the larger answer's model call");
    const largerCalled = performance.now();

    await until_(startedLarger + 40_000);
    h.fakes.ai.answer([first(go.everyday.promise), first(go.birch.promise)]);
    const everyday = send(h, SAM, `List one Contact (${words.everyday})`, AUTO);
    await parked(m, 2, "the everyday answer's model call");
    const birch = send(h, LEE, `List one Contact (${words.birch})`, AUTO, 'Birch');
    await parked(m, 3, "Birch's answer's model call");
    const startedOthers = performance.now();

    await until_(largerCalled + HAND_OVER_MS);
    h.fakes.ai.answer([
      { tool: 'contacts.list', input: { limit: 1 }, ...usage(3_000, 1_000), wait: stepHeld.promise },
      { ...last, wait: lastHeld.promise },
    ]);
    go.larger.resolve();
    const largerSent = await larger;
    const advancing = h.clock.advance(1_000);
    await parked(m, 4, "the long job's first step reaching the model");
    setTimeout(stepHeld.resolve, STEP_MS);
    const moving = (async () => {
      await advancing;
      for (let i = 0; i < 80 && textCalls(m) < 5; i++) {
        await h.clock.advance(1_000);
        await real(500);
      }
    })();
    await parked(m, 5, "the long job's second step reaching the model", 90_000);
    const { rows: saved } = await h.pools.migrator.query<{ status: string | null; steps: string[] }>(
      `SELECT data->>'status' AS status, ARRAY(SELECT (c->>'tool') || CASE WHEN (c->>'ok')::boolean THEN ' ok' ELSE ' failed' END FROM jsonb_array_elements(data->'toolCalls') WITH ORDINALITY AS t(c, n) ORDER BY n) AS steps
         FROM ai_items WHERE account_id = $1 AND id = $2`,
      [h.world.account('Harbor').id, largerSent.ok ? (largerSent.data as Sent).message.id : null],
    );
    const midway = saved[0] === undefined ? null : { status: saved[0].status ?? 'done', steps: saved[0].steps };
    lastHeld.resolve();
    await moving;
    const largerEnd = await finished(ADMIN, chatIdOf(largerSent));

    await until_(startedOthers + HAND_OVER_MS);
    h.fakes.ai.answer([last, last]);
    go.everyday.resolve();
    go.birch.resolve();
    const [everydaySent, birchSent] = await Promise.all([everyday, birch]);
    const everydayEnd = await finished(SAM, chatIdOf(everydaySent));
    const birchEnd = await finished(LEE, chatIdOf(birchSent), 'Birch');

    group = {
      larger: { sent: answerOf(largerSent), midway, end: largerEnd, trace: await trace(words.larger, m) },
      everyday: { sent: answerOf(everydaySent), end: everydayEnd, trace: await trace(words.everyday, m) },
      birch: { sent: answerOf(birchSent), end: birchEnd, trace: await trace(words.birch, m, { place: { owner: OWNER, subAccount: 'Birch' } }) },
      birchWallet: await tokenItems(h, 'Birch'),
    };
  }, 6 * 60_000);

  const handedEveryday: Handed = {
    sent: { status: 'working', text: '', steps: ['contacts.list ok'], cost: cost('ai', 2_000, 1_000) },
    end: { status: 'done', text: 'All done.', steps: ['contacts.list ok'] },
    trace: {
      models: ['everyday', 'everyday'],
      recorded: ['everyday, in the request', 'everyday, in the request'],
      turns: 1,
      holds: [{ item: 'ai', units: 9, state: 'settled', reserved: HOLD.ai, settled: cost('ai', 6_000, 2_000), released: HOLD.ai - cost('ai', 6_000, 2_000) }],
      charged: [{ item: 'ai', tokensIn: 6_000, tokensOut: 2_000, outcome: 'settled', micros: cost('ai', 6_000, 2_000) }],
    },
  };

  it('a long job the everyday model began stays on it: the request\'s call and the step\'s share one gateway turn and one hold of ai, settled once at the tokens both used, with nothing of ai.pro', () => {
    expect(group.everyday).toEqual(handedEveryday);
  });

  it('asked of the larger model, an answer handed over stays on it through both steps of its long job: three model calls under one hold of ai.pro, settled once at the larger model\'s prices', () => {
    const spent = cost('ai.pro', 9_000, 3_000);
    expect(group.larger).toEqual({
      sent: { status: 'working', text: '', steps: ['contacts.list ok'], cost: cost('ai.pro', 2_000, 1_000) },
      midway: { status: 'working', steps: ['contacts.list ok', 'contacts.list ok'] },
      end: { status: 'done', text: 'All done.', steps: ['contacts.list ok', 'contacts.list ok'] },
      trace: {
        models: ['larger', 'larger', 'larger'],
        recorded: ['larger, in the request', 'larger, in the request', 'larger, in the request'],
        turns: 1,
        holds: [{ item: 'ai.pro', units: 9, state: 'settled', reserved: HOLD['ai.pro'], settled: spent, released: HOLD['ai.pro'] - spent }],
        charged: [{ item: 'ai.pro', tokensIn: 9_000, tokensOut: 3_000, outcome: 'settled', micros: spent }],
      },
    });
  });

  it("Birch's answer, handed over while Acme's ran on the larger model, stays on the everyday model in its request and its long job, and Birch's Wallet never holds or charges ai.pro", () => {
    expect({ answer: group.birch, wallet: group.birchWallet }).toEqual({ answer: handedEveryday, wallet: { held: ['ai'], charged: ['ai'] } });
  });
});

describe('an answer on the larger model that its model left unfinished', () => {
  it("keeps its hold of ai.pro while the turn rests, and an hour on is charged the larger model's price for the call that answered, the rest given back", async () => {
    const t = tag();
    const m = mark(h);
    script(h, [{ tool: 'contacts.list', input: { limit: 1 }, ...usage(2_000, 1_000) }, { fail: true }]);
    const sent = await send(h, SAM, `List one Contact (${t})`, { ...AUTO, largerModel: true });
    const answer = answerOf(sent);
    const resting = await trace(t, m, { wait: false });
    await h.clock.advance(61 * 60_000);
    const rested = await trace(t, m);
    const spent = cost('ai.pro', 2_000, 1_000);
    expect({
      answer: typeof answer === 'string' ? answer : { status: answer.status, couldNotFinish: answer.text.startsWith('I could not finish this:'), steps: answer.steps },
      resting: { models: resting.models, holds: resting.holds, charged: resting.charged },
      rested: { holds: rested.holds, charged: rested.charged },
    }).toEqual({
      answer: { status: 'done', couldNotFinish: true, steps: ['contacts.list ok'] },
      resting: { models: ['larger', 'unavailable on larger'], holds: [{ item: 'ai.pro', units: 9, state: 'held', reserved: HOLD['ai.pro'], settled: 0, released: 0 }], charged: [] },
      rested: {
        holds: [{ item: 'ai.pro', units: 9, state: 'settled', reserved: HOLD['ai.pro'], settled: spent, released: HOLD['ai.pro'] - spent }],
        charged: [{ item: 'ai.pro', tokensIn: 2_000, tokensOut: 1_000, outcome: 'settled', micros: spent }],
      },
    });
  }, 3 * 60_000);
});

describe("the gateway's own tier, asked for with no message to the assistant", () => {
  let ran: { byAgent: string[]; byPerson: string[]; refusals: [string, string[]][]; untiered: string; outcomes: string };

  beforeAll(async () => {
    const m = mark(h);
    const words = { agent: tag(), person: tag() };
    const input = (word: string) => ({ feature: 'drafting', tier: 'pro', messages: [{ role: 'user', content: `Write one short sentence welcoming a new member (${word}).` }] });
    script(h, [{ text: 'Welcome aboard.' }, { text: 'Welcome aboard.' }]);
    const agent = await h.assistant(OWNER, { subAccount: 'Acme' }).driver('mcp').call('ai.gateway.call', input(words.agent));
    const person = await rest(h, ADMIN).call('ai.gateway.call', input(words.person));
    const refusal = (outcome: Outcome): [string, string[]] => (outcome.ok ? ['ok', []] : [outcome.error.code, (outcome.error.fields ?? []).map((f) => f.path)]);
    const plainWord = tag();
    script(h, [{ text: 'Welcome aboard.' }]);
    const plain = await rest(h, ADMIN).call('ai.gateway.call', { feature: 'drafting', messages: [{ role: 'user', content: `Write one short sentence welcoming a new member (${plainWord}).` }] });
    ran = {
      byAgent: requests(attempts(h, words.agent, m)).map((c) => named(c.model)),
      byPerson: requests(attempts(h, words.person, m)).map((c) => named(c.model)),
      refusals: [refusal(agent), refusal(person)],
      untiered: `${plain.ok ? 'ok' : plain.error.code} on ${requests(attempts(h, plainWord, m)).map((c) => named(c.model)).join(',')}`,
      outcomes: `the Connected assistant's call: ${say(agent)}; the Admin's: ${say(person)}`,
    };
  }, 2 * 60_000);

  it("regression: ai.gateway.call refuses a tier from a Connected assistant and from a person, at its tier, with no model asked; the same call with no tier runs on the everyday model", () => {
    expect({ byAgent: ran.byAgent, byPerson: ran.byPerson, refusals: ran.refusals, untiered: ran.untiered }, ran.outcomes).toEqual({
      byAgent: [],
      byPerson: [],
      refusals: [
        ['invalid_input', ['tier']],
        ['invalid_input', ['tier']],
      ],
      untiered: 'ok on everyday',
    });
  });
});

describe("a Wallet that covers an everyday answer but not the larger model's hold", () => {
  let w: Harness;
  interface Refusal {
    code: string;
    message: string;
  }
  let got: {
    toppedUp: number;
    refused: { sam: Refusal | 'answered'; admin: Refusal | 'answered'; modelCalls: number; holds: number; chats: number; balance: number; reserved: number };
    everyday: { answer: ReturnType<typeof answerOf>; trace: Trace };
    funded: { answer: ReturnType<typeof answerOf>; trace: Trace };
    capped: { refused: Refusal | 'answered'; modelCalls: number; items: Awaited<ReturnType<typeof tokenItems>>; everyday: Trace; lifted: Trace };
  };
  const refusalOf = (outcome: Outcome): Refusal | 'answered' => (outcome.ok ? 'answered' : { code: outcome.error.code, message: outcome.error.message });

  beforeAll(async () => {
    w = await boot();
    const owner = rest(w, OWNER, null);
    const balance = async () => ok<{ account: { balance: Money; reserved: Money } | null }>(await owner.call('wallet.get', {}), "reading Harbor's Wallet").account;
    ok(await owner.call('wallet.topups.create', { amount: { amountMicros: HOLD['ai.pro'] - 10_000, currency: 'USD' } }), "topping up Harbor's Wallet");
    const toppedUp = (await balance())?.balance.amountMicros ?? -1;

    const m = mark(w);
    script(w, [{ text: 'Never said.' }, { text: 'Never said.' }]);
    const sam = await send(w, SAM, `Think hard about this (${tag()})`, { largerModel: true });
    const admin = await send(w, ADMIN, `Think hard about this (${tag()})`, { largerModel: true });
    const { rows: holds } = await w.pools.migrator.query<{ n: number }>(`SELECT count(*)::int AS n FROM wallet.reservation WHERE account_id = $1 AND item IN ('ai', 'ai.pro')`, [w.world.account('Harbor').id]);
    const chats = ok<{ chats: unknown[] }>(await rest(w, SAM).call('assistant.chats.list', {}), "listing Sam's chats").chats.length;
    const after = await balance();
    const refused = { sam: refusalOf(sam), admin: refusalOf(admin), modelCalls: w.fakes.ai.calls.length - m, holds: holds[0]?.n ?? -1, chats, balance: after?.balance.amountMicros ?? -1, reserved: after?.reserved.amountMicros ?? -1 };

    const t = tag();
    const m2 = mark(w);
    script(w, [{ text: 'On the everyday model.', ...usage(4_000, 1_000) }]);
    const everydaySent = await send(w, SAM, `Say hello (${t})`);
    const everyday = { answer: answerOf(everydaySent), trace: await trace(t, m2, { hh: w }) };

    ok(await owner.call('wallet.topups.create', { amount: { amountMicros: 1_000_000, currency: 'USD' } }), "topping up Harbor's Wallet again");
    const t2 = tag();
    const m3 = mark(w);
    script(w, [{ text: 'On the larger model.', ...usage(2_000, 1_000) }]);
    const fundedSent = await send(w, SAM, `Think hard about this (${t2})`, { largerModel: true });
    const funded = { answer: answerOf(fundedSent), trace: await trace(t2, m3, { hh: w }) };

    ok(await owner.call('wallet.topups.create', { amount: { amountMicros: 10_000_000, currency: 'USD' } }), "topping up Harbor's Wallet for Birch");
    const birch: Place = { owner: OWNER, subAccount: 'Birch' };
    const cap = (daily: Money | null) => owner.call('wallet.caps.update', { subAccountId: w.world.subAccount('Birch').id, daily });
    ok(await cap({ amountMicros: 1_000_000, currency: 'USD' }), "capping Birch's day at $1");
    const m4 = mark(w);
    script(w, [{ text: 'Never said.' }]);
    const cappedSent = await send(w, LEE, `Think hard about this (${tag()})`, { largerModel: true }, 'Birch');
    const modelCalls = w.fakes.ai.calls.length - m4;
    const items = await tokenItems(w, 'Birch');
    const t3 = tag();
    const m5 = mark(w);
    script(w, [{ text: 'On the everyday model.', ...usage(4_000, 1_000) }]);
    await send(w, LEE, `Say hello (${t3})`, {}, 'Birch');
    const underCap = await trace(t3, m5, { hh: w, place: birch });
    ok(await cap(null), "lifting Birch's cap");
    const t4 = tag();
    const m6 = mark(w);
    script(w, [{ text: 'On the larger model.', ...usage(2_000, 1_000) }]);
    await send(w, LEE, `Think hard about this (${t4})`, { largerModel: true }, 'Birch');
    got = { toppedUp, refused, everyday, funded, capped: { refused: refusalOf(cappedSent), modelCalls, items, everyday: underCap, lifted: await trace(t4, m6, { hh: w, place: birch }) } };
  }, 10 * 60_000);
  afterAll(async () => {
    await w?.close();
  });

  it('a balance one cent short of $2.97 refuses the ask of the larger model before any model is called, holding and keeping nothing; the same balance answers an everyday ask; topped up, the larger model answers', () => {
    const code = (r: Refusal | 'answered') => (r === 'answered' ? r : r.code);
    expect({
      toppedUp: got.toppedUp,
      refused: { ...got.refused, sam: code(got.refused.sam), admin: code(got.refused.admin) },
      everyday: got.everyday,
      funded: got.funded,
    }).toEqual({
      toppedUp: 2_960_000,
      refused: { sam: 'quota_exceeded', admin: 'quota_exceeded', modelCalls: 0, holds: 0, chats: 0, balance: 2_960_000, reserved: 0 },
      everyday: { answer: { status: 'done', text: 'On the everyday model.', steps: [], cost: 6_750 }, trace: inline('everyday', 1, 4_000, 1_000) },
      funded: { answer: { status: 'done', text: 'On the larger model.', steps: [], cost: 50_000 }, trace: inline('larger', 1, 2_000, 1_000) },
    });
  });

  it("a Sub-account whose Account caps its day at $1 is refused the larger model, whose hold would pass the cap, before any model is called, naming the cap; an everyday ask is answered under the same cap; with the cap lifted the larger model answers", () => {
    const { refused } = got.capped;
    expect({ ...got.capped, refused: refused === 'answered' ? refused : { code: refused.code, namesTheCap: /daily spending cap/.test(refused.message) } }, refused === 'answered' ? '' : refused.message).toEqual({
      refused: { code: 'quota_exceeded', namesTheCap: true },
      modelCalls: 0,
      items: { held: [], charged: [] },
      everyday: inline('everyday', 1, 4_000, 1_000),
      lifted: inline('larger', 1, 2_000, 1_000),
    });
  });

  it("regression: the refusal of an ask the Wallet cannot hold on the larger model names the larger model, to a User and to an Admin", () => {
    const words = (r: Refusal | 'answered') => (r === 'answered' ? r : r.message);
    const names = (r: Refusal | 'answered') => r !== 'answered' && r.code === 'quota_exceeded' && /larger model/i.test(r.message);
    expect({ sam: names(got.refused.sam), admin: names(got.refused.admin) }, `Sam was told: ${words(got.refused.sam)} | the Admin: ${words(got.refused.admin)}`).toEqual({ sam: true, admin: true });
  });
});
