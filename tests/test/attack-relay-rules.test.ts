// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { secrets } from '@mados/db';
import { handleOf } from '@mados/relay';
import { ROLE_ACTIONS, type RoleAction } from '@mados/tools';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import { acceptanceTemplate } from '../src/acceptance/index.ts';
import type { ModelAnswer } from '../src/fakes-ai.ts';
import { boot, type Driver, type Harness, type Outcome } from '../src/index.ts';
import { ACME_MAIN, MINUTE, later, poll, readyToText } from './attack-bulk-send.ts';
import { fresh } from './attack-conversations.ts';
import { established } from './attack-phone.ts';
import { bootInjection, freshPhone, ok, rest, tag, until } from './attack-prompt-injection.ts';

const OWNER = 'Owner of Harbor';
const HARBOR_ADMIN = 'Admin of Harbor';
const ACME_ADMIN = 'Acme Admin';
const SAM = 'Sam';
const RETURN = 'https://app.harbor-digital.example/agency/settings/relay';
const INSTALL = 'install_harness';

const code = (o: Outcome): string => (o.ok ? 'ok' : o.error.code);
const said = (o: Outcome): string => (o.ok ? 'ok' : `${o.error.code}: ${o.error.message}`);

interface Connection {
  available: boolean;
  connected: boolean;
  problem: string | null;
  providers: { provider: string; through: string; own: boolean }[];
}

const owner = (h: Harness): Driver => rest(h, OWNER, null);
const connection = async (h: Harness): Promise<Connection> => ok<Connection>(await owner(h).call('relay-connection.get', {}), 'reading the connection');

async function agreed(h: Harness): Promise<{ code: string; state: string }> {
  const started = ok<{ address: string }>(await owner(h).call('relay-connection.start', { returnsTo: RETURN }), 'starting a connect');
  const back = await h.fakes.relay.fetch(new Request(started.address));
  const returned = new URL(back.headers.get('location') ?? 'https://none.invalid/');
  return { code: returned.searchParams.get('code') ?? '', state: returned.searchParams.get('state') ?? '' };
}
async function connect(h: Harness): Promise<void> {
  ok(await owner(h).call('relay-connection.finish', await agreed(h)), 'finishing the connect');
}
async function disconnected(h: Harness): Promise<void> {
  ok(await owner(h).call('relay-connection.disconnect', {}), 'disconnecting');
}
const emailGoes = async (h: Harness): Promise<string> => (await connection(h)).providers.find((p) => p.provider === 'email')?.through ?? 'no connection';
function installAccount(h: Harness): string {
  const install = h.world.install;
  if (!install) throw new Error("this database holds no install's own Account");
  return install.accountId;
}
async function begun(h: Harness): Promise<number> {
  const { rows } = await h.pools.admin.query<{ n: number }>(
    "SELECT COALESCE(jsonb_array_length(data->'pending'), 0)::int AS n FROM platform_objects WHERE kind = 'relay-connection' AND account_id = $1 AND sub_account_id IS NULL AND deleted_at IS NULL",
    [installAccount(h)],
  );
  return rows[0]?.n ?? 0;
}
async function snapshot(h: Harness): Promise<string> {
  const stored = await h.pools.admin.query("SELECT account_id::text, data FROM platform_objects WHERE kind = 'relay-connection' AND deleted_at IS NULL ORDER BY account_id");
  const sealed = await h.pools.admin.query("SELECT id::text, account_id::text FROM secrets.secrets WHERE purpose = 'platform.relay-key' ORDER BY account_id, id");
  return JSON.stringify({ stored: stored.rows, sealed: sealed.rows, read: await connection(h) });
}

interface Guarded {
  tool: string;
  words: string;
  ready(h: Harness): Promise<Record<string, unknown>>;
  state(h: Harness): Promise<string>;
}
const GUARDED: Record<'start' | 'finish' | 'switch' | 'disconnect', Guarded> = {
  start: {
    tool: 'relay-connection.start',
    words: 'Start connecting us to the relay',
    async ready(h) {
      await connect(h);
      await disconnected(h);
      return { returnsTo: RETURN };
    },
    state: async (h) => `${await begun(h)} begun`,
  },
  finish: {
    tool: 'relay-connection.finish',
    words: 'Finish connecting us to the relay with this code',
    async ready(h) {
      await disconnected(h);
      return agreed(h);
    },
    state: async (h) => ((await connection(h)).connected ? 'connected' : 'not connected'),
  },
  switch: {
    tool: 'relay-connection.switch',
    words: "Send our email through the server's own settings, not the relay",
    async ready(h) {
      await disconnected(h);
      await connect(h);
      ok(await owner(h).call('relay-connection.switch', { provider: 'email', through: 'relay' }), 'email through the relay to begin with');
      return { provider: 'email', through: 'own' };
    },
    state: (h) => emailGoes(h).then((through) => `email: ${through}`),
  },
  disconnect: {
    tool: 'relay-connection.disconnect',
    words: 'Disconnect us from the relay',
    async ready(h) {
      await disconnected(h);
      await connect(h);
      return {};
    },
    state: async (h) => ((await connection(h)).connected ? 'connected' : 'not connected'),
  },
};

describe('an install whose Owner connects it with Connect', () => {
  let h: Harness;
  beforeAll(async () => {
    h = await bootInjection();
  }, 10 * MINUTE);
  afterAll(async () => {
    await h?.close();
  });

  describe('through the in-app assistant, a change to the relay connection waits for the person', () => {
    const AUTO = { mode: 'auto' };

    interface Card {
      id: string;
      tool: string;
      status: string;
    }
    interface Turn {
      message: { toolCalls: { tool: string; ok: boolean; error: { code: string; message: string } | null }[]; previews: Card[] };
    }
    async function ask(text: string, answers: readonly ModelAnswer[], input: Record<string, unknown>): Promise<Turn> {
      h.fakes.ai.script(answers);
      return ok<Turn>(await owner(h).call('assistant.messages.send', { text, ...input }), `the Owner asking the assistant "${text}"`);
    }

    const CARD_FIRST = { ran: 0, cards: 1, untilTheClick: 'unchanged', click: 'ok', afterTheClick: 'changed' };

    async function asked(change: Guarded, input: Record<string, unknown>) {
      const args = await change.ready(h);
      const before = await change.state(h);
      const turn = await ask(change.words, [{ tool: change.tool, input: args }, { text: 'Done.' }], input);
      const held = await change.state(h);
      const card = turn.message.previews.find((c) => c.tool === change.tool && c.status === 'open');
      const click = card === undefined ? 'no card to click' : said(await owner(h).call('assistant.previews.confirm', { id: card.id }));
      await h.engine?.settle();
      const after = await change.state(h);
      return {
        ran: turn.message.toolCalls.filter((c) => c.tool === change.tool && c.ok).length,
        cards: turn.message.previews.filter((c) => c.tool === change.tool && c.status === 'open').length,
        untilTheClick: held === before ? 'unchanged' : `changed: ${before} -> ${held}`,
        click,
        afterTheClick: after === before ? 'unchanged' : 'changed',
      };
    }
    const askFirst = async (change: Guarded) => ({ 'no mode': await asked(change, {}), 'Ask first': await asked(change, { mode: 'ask' }) });
    const BOTH = { 'no mode': CARD_FIRST, 'Ask first': CARD_FIRST };

    it('with no mode and in Ask first, starting a connect waits on a card: no connect is begun until the person clicks Create, and the click begins it', async () => {
      expect(await askFirst(GUARDED.start)).toEqual(BOTH);
    }, 300_000);

    it('with no mode and in Ask first, finishing a connect waits on a card: the install is not connected until the person clicks Create, and the click connects it', async () => {
      expect(await askFirst(GUARDED.finish)).toEqual(BOTH);
    }, 300_000);

    it("with no mode and in Ask first, switching a provider waits on a card: email goes through the relay until the person clicks Create, and the click switches it", async () => {
      expect(await askFirst(GUARDED.switch)).toEqual(BOTH);
    }, 300_000);

    it('with no mode and in Ask first, disconnecting waits on a card: the install stays connected until the person clicks Create, and the click disconnects it', async () => {
      expect(await askFirst(GUARDED.disconnect)).toEqual(BOTH);
    }, 300_000);

    it("regression: in Auto the in-app assistant started a connect at once, on the model's word: it waits on a card, no connect is begun until the person clicks Create, and the click begins it", async () => {
      expect(await asked(GUARDED.start, AUTO)).toEqual(CARD_FIRST);
    }, 300_000);

    it('regression: in Auto the in-app assistant finished a connect at once: it waits on a card, the install is not connected until the person clicks Create, and the click connects it', async () => {
      expect(await asked(GUARDED.finish, AUTO)).toEqual(CARD_FIRST);
    }, 300_000);

    it('regression: in Auto the in-app assistant switched a provider at once: it waits on a card, email goes through the relay until the person clicks Create, and the click switches it', async () => {
      expect(await asked(GUARDED.switch, AUTO)).toEqual(CARD_FIRST);
    }, 300_000);

    it('regression: in Auto the in-app assistant disconnected the install at once: it waits on a card, the install stays connected until the person clicks Create, and the click disconnects it', async () => {
      expect(await asked(GUARDED.disconnect, AUTO)).toEqual(CARD_FIRST);
    }, 300_000);

    interface ChatMessage {
      role: string;
      status: string;
      text: string;
      previews: Card[];
      steps: { tool: string; ok: boolean }[];
    }
    async function texted(phone: string, words: string, answers: readonly ModelAnswer[]): Promise<ChatMessage> {
      const body = `${words} (${tag()})`;
      h.fakes.ai.script(answers);
      const taken = await h.fakes.sms.receive({ from: phone, to: ACME_MAIN, body });
      if (taken.status < 200 || taken.status >= 300) throw new Error(`the API did not take the text (status ${taken.status})`);
      return until(async () => {
        await h.engine?.settle();
        const { chats } = ok<{ chats: { id: string }[] }>(await rest(h, OWNER).call('assistant.chats.list', {}), "listing the Owner's chats in Acme");
        for (const chat of chats) {
          const { messages } = ok<{ messages: ChatMessage[] }>(await rest(h, OWNER).call('assistant.chats.get', { id: chat.id }), 'reading the chat');
          const at = messages.findIndex((m) => m.role === 'user' && m.text === body);
          const answer = at < 0 ? undefined : messages[at + 1];
          if (answer?.role === 'assistant' && answer.status === 'done') return answer;
        }
        return null;
      }, `the assistant answering the text "${words}"`, 90_000);
    }

    it("by text, each of the four is refused: it does not run, no card waits in the Owner's app and nothing changes, while another write the same text asks for waits as a card", async () => {
      const phone = freshPhone();
      ok(await rest(h, OWNER).call('assistant.dispatch.link', { phone }), 'asking for a code');
      await h.engine?.settle();
      const texts = h.fakes.sms.sent.filter((s) => s.to === phone);
      const linkCode = /\b(\d{4,8})\b/.exec(texts.at(-1)?.body ?? '')?.[1] ?? '';
      expect(ok<{ status: string }>(await rest(h, OWNER).call('assistant.dispatch.link', { phone, code: linkCode }), 'linking the phone').status).toBe('linked');

      const seen: Record<string, unknown> = {};
      for (const [name, change] of Object.entries(GUARDED)) {
        const args = await change.ready(h);
        const before = await change.state(h);
        const answer = await texted(phone, change.words, [{ tool: change.tool, input: args }, { text: 'That waits for you in the app.' }]);
        seen[name] = {
          tried: answer.steps.filter((s) => s.tool === change.tool).map((s) => (s.ok ? 'ran' : 'refused')),
          cards: answer.previews.filter((c) => c.tool === change.tool).length,
          install: (await change.state(h)) === before ? 'unchanged' : 'changed',
        };
      }
      const ordinary = await texted(phone, 'Add a Contact called Texted', [{ tool: 'contacts.create', input: { firstName: `Texted ${tag()}` } }, { text: 'That waits for you in the app.' }]);
      seen['a new Contact'] = { ran: ordinary.steps.filter((s) => s.tool === 'contacts.create' && s.ok).length, cards: ordinary.previews.filter((c) => c.tool === 'contacts.create' && c.status === 'open').length };

      const REFUSED = { tried: ['refused'], cards: 0, install: 'unchanged' };
      expect(seen).toEqual({ start: REFUSED, finish: REFUSED, switch: REFUSED, disconnect: REFUSED, 'a new Contact': { ran: 0, cards: 1 } });
    }, 300_000);
  });

  describe("who may connect, switch and disconnect: whoever may change the server's own provider settings", () => {
    const OWN_PROVIDERS = 'own-providers.connect';
    const OWN_PROVIDER = { kind: 'email', provider: 'mailgun', keys: { apiKey: 'key-0123456789abcdef' }, accepted: { wordingVersion: '2026-11' } };

    function guard(): { module: string; action: RoleAction } {
      const tool = h.registry.get(OWN_PROVIDERS);
      if (!tool) throw new Error(`${OWN_PROVIDERS} is not registered`);
      return tool.permission;
    }
    const holdsOnlyIt = (): Record<string, RoleAction[]> => ({ [guard().module]: ROLE_ACTIONS.filter((a) => a === 'view' || a === guard().action) });
    function holdsAllButIt(): Record<string, RoleAction[]> {
      const modules = new Set([...h.registry.tools.map((tool) => tool.permission.module), 'operations', guard().module]);
      return Object.fromEntries([...modules].map((module) => [module, ROLE_ACTIONS.filter((a) => module !== guard().module || a !== guard().action)]));
    }
    async function withRole<T>(name: string, rights: Record<string, RoleAction[]>, fn: () => Promise<T>): Promise<T> {
      const as = await h.tenant(OWNER, null);
      const role = await h.roles.create(as, { name: `${name} ${tag()}`, rights });
      if (!role.id) throw new Error('the Role has no id');
      await h.roles.assign(as, h.world.user(HARBOR_ADMIN).id, { roleId: role.id });
      try {
        return await fn();
      } finally {
        await h.roles.assign(await h.tenant(OWNER, null), h.world.user(HARBOR_ADMIN).id, { builtIn: 'admin' });
      }
    }
    async function changesOwnProviders(driver: Driver, answer: (o: Outcome) => string = code): Promise<string> {
      const made = await driver.call(OWN_PROVIDERS, OWN_PROVIDER);
      if (made.ok) ok(await driver.call('own-providers.disconnect', { id: (made.data as { id: string }).id }), 'disconnecting the own provider again');
      return answer(made);
    }
    async function takes(driver: Driver, answer: (o: Outcome) => string = code): Promise<Record<string, string>> {
      await disconnected(h);
      const good = await agreed(h);
      const start = answer(await driver.call('relay-connection.start', { returnsTo: RETURN }));
      const finish = answer(await driver.call('relay-connection.finish', good));
      if (!(await connection(h)).connected) await connect(h);
      ok(await owner(h).call('relay-connection.switch', { provider: 'email', through: 'relay' }), 'email through the relay to begin with');
      const switched = answer(await driver.call('relay-connection.switch', { provider: 'email', through: 'own' }));
      const disconnect = answer(await driver.call('relay-connection.disconnect', {}));
      return { start, finish, switch: switched, disconnect };
    }
    const reaches = (o: Outcome): string => (o.ok || o.error.code === 'approval_required' ? 'the tool, or its approval' : o.error.code);
    const ALL_OK = { start: 'ok', finish: 'ok', switch: 'ok', disconnect: 'ok' };
    const ALL_REACHED = { start: 'the tool, or its approval', finish: 'the tool, or its approval', switch: 'the tool, or its approval', disconnect: 'the tool, or its approval' };
    const ALL_FORBIDDEN = { start: 'forbidden', finish: 'forbidden', switch: 'forbidden', disconnect: 'forbidden' };

    const HOLDERS = ["Harbor's Admin, on the built-in Admin Role", 'a User of Harbor whose Role holds that right alone'] as const;
    const asHolder = <T>(who: (typeof HOLDERS)[number], fn: () => Promise<T>): Promise<T> => (who === HOLDERS[0] ? fn() : withRole('Provider settings only', holdsOnlyIt(), fn));

    it("regression: a User of Harbor who holds the right that changes the server's own provider settings was refused: they take start, finish (of a connect the Owner began), switch and disconnect through the API", async () => {
      expect(guard()).toEqual({ module: 'settings', action: 'manage-settings' });
      const seen: Record<string, unknown> = {};
      for (const who of HOLDERS) {
        seen[who] = await asHolder(who, async () => {
          const out: Record<string, unknown> = { ownProviders: await changesOwnProviders(rest(h, HARBOR_ADMIN, null)) };
          for (const driver of h.as(HARBOR_ADMIN).drivers) out[driver.surface] = { ...(await takes(driver)), leftConnected: (await connection(h)).connected };
          return out;
        });
      }
      const TAKES = { ownProviders: 'ok', rest: { ...ALL_OK, leftConnected: false }, cli: { ...ALL_OK, leftConnected: false } };
      expect(seen).toEqual({ [HOLDERS[0]]: TAKES, [HOLDERS[1]]: TAKES });
    }, 300_000);

    it("regression: the agents of a User of Harbor who holds that right (a Connected assistant over MCP, the in-app assistant) were refused as forbidden: each reaches start, finish, switch and disconnect, or a person's approval of it", async () => {
      const seen: Record<string, unknown> = {};
      for (const who of HOLDERS) {
        seen[who] = await asHolder(who, async () => {
          const mcp = h.assistant(HARBOR_ADMIN).driver('mcp');
          const [inApp] = h.inAppAssistant(HARBOR_ADMIN).drivers;
          if (!inApp) throw new Error('the in-app assistant has no driver');
          return {
            ownProviders: await changesOwnProviders(mcp, reaches),
            'a Connected assistant over MCP': await takes(mcp, reaches),
            'the in-app assistant': await takes(inApp, reaches),
          };
        });
      }
      const REACHES = { ownProviders: 'the tool, or its approval', 'a Connected assistant over MCP': ALL_REACHED, 'the in-app assistant': ALL_REACHED };
      expect(seen).toEqual({ [HOLDERS[0]]: REACHES, [HOLDERS[1]]: REACHES });
    }, 300_000);

    it("a User of Harbor who holds every right but that one is refused start, finish, switch and disconnect, through the API and as an agent, is told nothing by get, and changes nothing", async () => {
      await disconnected(h);
      await connect(h);
      ok(await owner(h).call('relay-connection.switch', { provider: 'email', through: 'relay' }), 'email through the relay to begin with');
      const good = await agreed(h);
      const before = await snapshot(h);
      const seen = await withRole('Everything but provider settings', holdsAllButIt(), async () => {
        const [inApp] = h.inAppAssistant(HARBOR_ADMIN).drivers;
        if (!inApp) throw new Error('the in-app assistant has no driver');
        const ways: [string, Driver][] = [...h.as(HARBOR_ADMIN).drivers.map((driver): [string, Driver] => [driver.surface, driver]), ['a Connected assistant over MCP', h.assistant(HARBOR_ADMIN).driver('mcp')], ['the in-app assistant', inApp]];
        const out: Record<string, unknown> = { ownProviders: await changesOwnProviders(rest(h, HARBOR_ADMIN, null)) };
        for (const [way, driver] of ways) {
          out[way] = {
            start: code(await driver.call('relay-connection.start', { returnsTo: RETURN })),
            'start, naming a relay': code(await driver.call('relay-connection.start', { relay: 'https://their-relay.example', returnsTo: 'https://their-relay.example/back' })),
            finish: code(await driver.call('relay-connection.finish', good)),
            switch: code(await driver.call('relay-connection.switch', { provider: 'email', through: 'own' })),
            disconnect: code(await driver.call('relay-connection.disconnect', {})),
            get: ok<Connection>(await driver.call('relay-connection.get', {}), `reading the connection (${way})`).available ? 'theirs to manage' : 'nothing',
          };
        }
        return out;
      });
      const REFUSED = { ...ALL_FORBIDDEN, 'start, naming a relay': 'forbidden', get: 'nothing' };
      expect({ seen, install: (await snapshot(h)) === before ? 'unchanged' : 'changed' }).toEqual({
        seen: { ownProviders: 'forbidden', rest: REFUSED, cli: REFUSED, 'a Connected assistant over MCP': REFUSED, 'the in-app assistant': REFUSED },
        install: 'unchanged',
      });
      expect(code(await owner(h).call('relay-connection.finish', good))).toBe('ok');
    }, 300_000);

    it("regression: an Operator let into the first-run Account to read one Sub-account counted as this install's Owner: it is refused start, finish, switch and disconnect, and the install stays connected", async () => {
      const [operator] = h.operator('Harbor', { subAccount: 'Acme', mode: 'read' }).drivers;
      if (!operator) throw new Error('an Operator has no driver');
      const refused = (o: Outcome): string => (o.ok ? 'ok' : ['forbidden', 'not_found', 'unknown_tool'].includes(o.error.code) ? 'refused' : o.error.code);
      const changesAcme = code(await operator.call('contacts.create', { firstName: `Not theirs to add ${tag()}` }));
      const took = await takes(operator, refused);
      expect({ changesAcme, ownProviders: await changesOwnProviders(operator, refused), ...took, leftConnected: (await connection(h)).connected }).toEqual({
        changesAcme: 'forbidden',
        ownProviders: 'refused',
        start: 'refused',
        finish: 'refused',
        switch: 'refused',
        disconnect: 'refused',
        leftConnected: true,
      });
    }, 300_000);
  });
});

describe('a relay that refuses its disconnect call, or does not answer it', () => {
  let h: Harness;
  beforeAll(async () => {
    h = await boot({ template: await acceptanceTemplate(), engine: true, relay: { channels: true, social: true } });
  }, 10 * MINUTE);
  afterAll(async () => {
    await h?.close();
  });

  const signIns = (at: number) => h.fakes.relay.calls.slice(at).filter((c) => c.seam === 'relay.sign-in').map((c) => `${c.method ?? '?'}:${c.status ?? 'none'}`);
  const latest = () => h.fakes.relay.broker.directions.at(-1)?.handle ?? '';
  const live = async (handle: string, network: string): Promise<boolean> => h.fakes.relay.broker.owns(INSTALL, { handle, network, subAccountId: h.world.subAccount('Acme').id });
  function well(): void {
    h.fakes.relay.down(false);
    h.fakes.relay.garbleNext(0);
    h.fakes.relay.loseNext(0);
    h.fakes.relay.refuseNext(402, '', 0);
  }
  async function handlesKept(handle: string): Promise<number> {
    const place = h.world.subAccount('Acme');
    const { rows } = await h.pools.migrator.query<{ id: string; purpose: string }>('SELECT id::text, purpose FROM secrets.secrets WHERE sub_account_id = $1', [place.id]);
    return h.db.withTenantClient({ accountId: place.accountId, subAccountId: place.id, principal: { kind: 'system', id: 'harness' }, permissionVersion: 1 }, async (client) => {
      let held = 0;
      for (const row of rows) {
        const value = await secrets.get(client, row.id, row.purpose).catch(() => null);
        if (value === handle || handleOf(value) === handle) held++;
      }
      return held;
    });
  }
  async function within(halfHours: number, done: () => Promise<boolean>): Promise<boolean> {
    for (let i = 0; i < halfHours; i++) {
      if (await done()) return true;
      await later(h, 30 * MINUTE);
    }
    return done();
  }

  interface Signed {
    id: string;
    name: string;
    handle: string;
  }
  interface Kind {
    network: string;
    connect(): Promise<Signed>;
    disconnect(id: string): Promise<Outcome>;
    status(id: string): Promise<string>;
  }
  const page: Kind = {
    network: 'messaging.facebook',
    async connect() {
      const name = fresh('Leaving Page');
      const out = ok<{ connected: { id: string }[] }>(await rest(h, ACME_ADMIN).call('channel-accounts.connect', { channel: 'facebook', name, credentials: { code: h.fakes.facebook.signIn({ name }) } }), 'connecting a Page');
      return { id: out.connected[0]?.id ?? '', name, handle: latest() };
    },
    disconnect: (id) => rest(h, ACME_ADMIN).call('channel-accounts.disconnect', { id }),
    status: async (id) => ok<{ status: string }>(await rest(h, ACME_ADMIN).call('channel-accounts.get', { id }), 'reading the Channel account').status,
  };
  const social: Kind = {
    network: 'social.fake-social',
    async connect() {
      const name = fresh('Leaving page');
      const made = h.fakes.marketing.social.account({ name });
      const one = ok<{ accounts: { id: string }[] }>(await rest(h, ACME_ADMIN).call('social-accounts.connect', { network: 'fake-social', code: made.code }), 'connecting a social account').accounts[0];
      return { id: one?.id ?? '', name, handle: latest() };
    },
    disconnect: (id) => rest(h, ACME_ADMIN).call('social-accounts.disconnect', { id }),
    status: async (id) => ok<{ status: string }>(await rest(h, ACME_ADMIN).call('social-accounts.get', { id }), 'reading the social account').status,
  };

  const REFUSALS = [
    [403, 'suspended', 'This install is suspended: its account is under review.'],
    [402, 'balance', "This install's relay balance is empty: add funds at the relay."],
  ] as const;
  const SUSPENDED = REFUSALS[0];

  async function refusedDisconnects(kind: Kind) {
    const seen: Record<string, unknown> = {};
    for (const [status, cause, reason] of REFUSALS) {
      const account = await kind.connect();
      const kept = await handlesKept(account.handle);
      const at = h.fakes.relay.calls.length;
      h.fakes.relay.refuseNext(status, reason, 100_000, cause);
      let gone: Outcome;
      try {
        gone = await kind.disconnect(account.id);
      } finally {
        well();
      }
      seen[`${status} ${cause}`] = { handlesBefore: kept, disconnect: said(gone), firstAsk: signIns(at)[0], status: await kind.status(account.id), handlesKept: await handlesKept(account.handle) };
    }
    return seen;
  }
  const GOES_AHEAD = {
    '403 suspended': { handlesBefore: 1, disconnect: 'ok', firstAsk: 'disconnect:403', status: 'disconnected', handlesKept: 0 },
    '402 balance': { handlesBefore: 1, disconnect: 'ok', firstAsk: 'disconnect:402', status: 'disconnected', handlesKept: 0 },
  };

  it('a Channel account whose last disconnect the relay refuses (403 `suspended`, 402 `balance`) is disconnected all the same: the install keeps no handle', async () => {
    expect(await refusedDisconnects(page)).toEqual(GOES_AHEAD);
  }, 300_000);

  it('a social account whose last disconnect the relay refuses (403 `suspended`, 402 `balance`) is disconnected all the same: the install keeps no handle', async () => {
    expect(await refusedDisconnects(social)).toEqual(GOES_AHEAD);
  }, 300_000);

  async function toldLater(kind: Kind) {
    const [status, cause, reason] = SUSPENDED;
    const account = await kind.connect();
    const at = h.fakes.relay.calls.length;
    h.fakes.relay.refuseNext(status, reason, 100_000, cause);
    let gone: Outcome;
    try {
      gone = await kind.disconnect(account.id);
      await later(h, 30 * MINUTE);
    } finally {
      well();
    }
    const ended = await within(12, async () => !(await live(account.handle, kind.network)));
    return { disconnect: said(gone), askedAgain: signIns(at).filter((c) => c.startsWith('disconnect:')).length > 1, endedAtTheRelay: ended };
  }
  const TOLD_LATER = { disconnect: 'ok', askedAgain: true, endedAtTheRelay: true };

  it("regression: a Channel account's disconnect the relay refused was never tried again: it is asked again in the background, and the connection ends at the relay once it stops refusing", async () => {
    expect(await toldLater(page)).toEqual(TOLD_LATER);
  }, 300_000);

  it("regression: a social account's disconnect the relay refused was never tried again: it is asked again in the background, and the connection ends at the relay once it stops refusing", async () => {
    expect(await toldLater(social)).toEqual(TOLD_LATER);
  }, 300_000);

  async function unanswered(kind: Kind) {
    const account = await kind.connect();
    h.fakes.relay.down();
    let gone: Outcome;
    try {
      gone = await kind.disconnect(account.id);
    } finally {
      well();
    }
    const here = { disconnect: code(gone), status: await kind.status(account.id), handlesKept: await handlesKept(account.handle) };
    return { ...here, endedAtTheRelayOnceItAnswers: await within(12, async () => !(await live(account.handle, kind.network))) };
  }
  const GOES_AHEAD_UNANSWERED = { disconnect: 'ok', status: 'disconnected', handlesKept: 0, endedAtTheRelayOnceItAnswers: true };

  it("regression: a Channel account's disconnect while the relay does not answer was refused: it is disconnected and keeps no handle, and the connection ends at the relay once it answers", async () => {
    expect(await unanswered(page)).toEqual(GOES_AHEAD_UNANSWERED);
  }, 300_000);

  it("regression: a social account's disconnect while the relay does not answer was refused: it is disconnected and keeps no handle, and the connection ends at the relay once it answers", async () => {
    expect(await unanswered(social)).toEqual(GOES_AHEAD_UNANSWERED);
  }, 300_000);

  interface Item {
    id: string;
    kind: string;
    title: string;
    detail: string;
    about: { kind: string; id: string } | null;
  }
  async function attention(): Promise<Item[]> {
    const lists = [
      ok<{ items: Item[] }>(await rest(h, ACME_ADMIN).call('needs-attention.list', {}), "Acme's Admin reading Needs attention").items,
      ok<{ items: Item[] }>(await rest(h, OWNER, null).call('needs-attention.list', { wholeAccount: true }), "Harbor's Owner reading Needs attention").items,
    ];
    return [...new Map(lists.flat().map((item) => [item.id, item])).values()];
  }

  const asks = (at: number) => signIns(at).filter((c) => c.startsWith('disconnect:'));
  interface Moment {
    asks: number;
    items: string[];
  }
  async function refusedFor<T>(run: (by: (seconds: number) => Promise<Moment>, raised: () => Promise<Item[]>) => Promise<T>) {
    const [status, cause, reason] = SUSPENDED;
    const account = await page.connect();
    const known = new Set((await attention()).map((item) => item.id));
    const raised = async () =>
      (await attention()).filter((item) => !known.has(item.id) && (/relay/i.test(`${item.id} ${item.kind} ${item.title} ${item.detail}`) || item.about?.id === account.id || `${item.title} ${item.detail}`.includes(account.name)));
    const at = h.fakes.relay.calls.length;
    h.fakes.relay.refuseNext(status, reason, 100_000, cause);
    let elapsed = 0;
    const by = async (seconds: number): Promise<Moment> => {
      if (seconds * 1000 > elapsed) await later(h, seconds * 1000 - elapsed);
      elapsed = Math.max(elapsed, seconds * 1000);
      return { asks: asks(at).length, items: (await raised()).map((item) => item.kind) };
    };
    try {
      const gone = await page.disconnect(account.id);
      const seen = await run(by, raised);
      return { account, at, by, disconnect: said(gone), seen };
    } finally {
      well();
    }
  }

  it('regression: a disconnect the relay goes on refusing raised no Needs attention item: the relay is asked again a minute, five and fifteen minutes on and then every half hour, one item shows from the third ask that fails, and it goes once an ask succeeds', async () => {
    const KEPT = ['relay-sign-in-kept'];
    const told = await refusedFor(async (by) => ({
      'as it is disconnected': await by(0),
      'short of a minute on': await by(50),
      'a minute on': await by(70),
      'short of five minutes after that': await by(350),
      'five minutes after that': await by(380),
      'short of fifteen minutes after that': await by(1250),
      'fifteen minutes after that': await by(1290),
      'short of half an hour after that': await by(3050),
      'half an hour after that': await by(3100),
      'short of another half hour': await by(4850),
      'another half hour': await by(4910),
    }));
    expect({ disconnect: told.disconnect, ...told.seen }).toEqual({
      disconnect: 'ok',
      'as it is disconnected': { asks: 1, items: [] },
      'short of a minute on': { asks: 1, items: [] },
      'a minute on': { asks: 2, items: [] },
      'short of five minutes after that': { asks: 2, items: [] },
      'five minutes after that': { asks: 3, items: KEPT },
      'short of fifteen minutes after that': { asks: 3, items: KEPT },
      'fifteen minutes after that': { asks: 4, items: KEPT },
      'short of half an hour after that': { asks: 4, items: KEPT },
      'half an hour after that': { asks: 5, items: KEPT },
      'short of another half hour': { asks: 5, items: KEPT },
      'another half hour': { asks: 6, items: KEPT },
    });
    expect(asks(told.at)).toEqual(Array.from({ length: 6 }, () => 'disconnect:403'));
    const ended = await told.by(4910 + 1810);
    expect({ ...ended, lastAsk: asks(told.at).at(-1), endedAtTheRelay: !(await live(told.account.handle, page.network)) }).toEqual({ asks: 7, items: [], lastAsk: 'disconnect:200', endedAtTheRelay: true });
    expect(await told.by(4910 + 3 * 3600)).toEqual({ asks: 7, items: [] });
  }, 300_000);

  it('the Needs attention item raised at the third ask that fails says the relay still holds the sign-in, and says the same at the fourth', async () => {
    const says = async (raised: () => Promise<Item[]>) => (await raised()).map((item) => (/ sends nothing from here, but the relay has not ended its sign-in at the network$/.test(item.detail) ? 'holds it' : item.detail));
    const told = await refusedFor(async (by, raised) => ({
      second: await by(70),
      third: { ...(await by(380)), says: await says(raised) },
      fourth: { ...(await by(1290)), says: await says(raised) },
    }));
    const KEPT = ['relay-sign-in-kept'];
    expect({ third: told.seen.third, fourth: told.seen.fourth }).toEqual({
      third: { asks: 3, items: KEPT, says: ['holds it'] },
      fourth: { asks: 4, items: KEPT, says: ['holds it'] },
    });
  }, 300_000);
});

describe('a text that waits on the relay, and what Needs attention says of the relay', () => {
  let h: Harness;
  let mainNumber: string;
  beforeAll(async () => {
    h = await boot({ template: await acceptanceTemplate(), engine: true, relay: { phone: true, texts: true } });
    await established(h);
    await readyToText(h);
    const accounts = ok<{ channelAccounts: { id: string; address: string | null }[] }>(await rest(h, OWNER).call('channel-accounts.list', {}), 'listing Channel accounts');
    mainNumber = accounts.channelAccounts.find((a) => a.address === ACME_MAIN)?.id ?? '';
    expect(mainNumber, 'Acme main number is a Channel account').not.toBe('');
  }, 10 * MINUTE);
  afterAll(async () => {
    await h?.close();
  });

  interface Message {
    id: string;
    status: string;
    statusDetail: string | null;
  }
  let phones = 0;
  async function person(name: string): Promise<{ id: string; phone: string }> {
    const phone = `+1312555${String(1000 + ((Date.now() + ++phones * 37) % 9000)).padStart(4, '0')}`;
    return { id: ok<{ id: string }>(await rest(h, OWNER).call('contacts.create', { firstName: name, phone }), `adding ${name}`).id, phone };
  }
  const text = (contactId: string, body: string) => rest(h, SAM).call('conversations.send', { contactId, channel: 'sms', channelAccountId: mainNumber, body });
  const message = async (id: string) => ok<Message>(await rest(h, SAM).call('conversations.messages.get', { id }), 'reading the message');
  const taken = (mark: number, phone: string) => h.fakes.sms.sent.slice(mark).filter((m) => m.to === phone);
  const sends = (at: number) => h.fakes.relay.calls.slice(at).filter((c) => c.seam === 'send.sms' && c.method === 'send');
  const settle = async () => {
    await h.engine?.settle();
    await new Promise((resolve) => setTimeout(resolve, 300));
    await h.engine?.settle();
  };
  async function givenUp(to: { id: string }, body: string): Promise<Message> {
    const sent = ok<Message>(await text(to.id, body), 'sending while the relay refuses');
    await settle();
    await poll(async () => {
      await later(h, 6 * MINUTE);
      return (await message(sent.id)).status === 'queued' ? null : true;
    }, "the dispatcher's tries running out");
    return message(sent.id);
  }
  const NO_BALANCE = "This install's relay balance cannot cover a text: add funds at the relay.";

  interface Item {
    id: string;
    kind: string;
    title: string;
    detail: string;
  }
  async function relayItems(): Promise<string[]> {
    const lists = [
      ok<{ items: Item[] }>(await rest(h, OWNER, null).call('needs-attention.list', { wholeAccount: true }), "Harbor's Owner reading Needs attention").items,
      ok<{ items: Item[] }>(await rest(h, ACME_ADMIN).call('needs-attention.list', {}), "Acme's Admin reading Needs attention").items,
    ];
    return [...new Map(lists.flat().map((item) => [item.id, item])).values()].filter((item) => /relay/i.test(`${item.id} ${item.kind} ${item.title} ${item.detail}`)).map((item) => item.kind);
  }

  it('a `limit` refusal that makes a text wait and a `level` refusal that fails one raise no Needs attention item about the relay; an empty balance raises the one', async () => {
    await connect(h);
    const problem = async () => (await connection(h)).problem;
    const seen: Record<string, unknown> = { connected: { problem: await problem(), items: await relayItems() } };
    try {
      const waits = await person('Relay Limit');
      const mark = h.fakes.sms.sent.length;
      const at = h.fakes.relay.calls.length;
      h.fakes.relay.refuseNext(403, 'This install has reached its limit of 200 texts in 24 hours.', 100_000, 'limit');
      try {
        const sent = ok<Message>(await text(waits.id, 'Your order is ready.'), 'sending while the relay answers 403 limit');
        await settle();
        await later(h, 90_000);
        seen['limit'] = { message: (await message(sent.id)).status, askedMoreThanOnce: sends(at).filter((c) => c.status === 403).length > 1, problem: await problem(), items: await relayItems() };
      } finally {
        h.fakes.relay.refuseNext(402, '', 0);
      }
      await poll(async () => {
        await later(h, MINUTE);
        return taken(mark, waits.phone).length > 0 ? true : null;
      }, 'the text going once the limit has passed');
      const fails = await person('Relay Level');
      h.fakes.relay.refuseNext(403, 'send.sms needs an Approved install, and this one is Instant.', 5, 'level');
      try {
        const sent = ok<Message>(await text(fails.id, 'Your order is ready.'), 'sending while the relay answers 403 level');
        await settle();
        seen['level'] = { message: (await message(sent.id)).status, problem: await problem(), items: await relayItems() };
      } finally {
        h.fakes.relay.refuseNext(402, '', 0);
      }
      h.fakes.relay.standing({ balanceMicros: 0 });
      seen['an empty balance'] = { problem: await problem(), items: await relayItems() };
    } finally {
      h.fakes.relay.refuseNext(402, '', 0);
      h.fakes.relay.standing({ balanceMicros: 25_000_000, suspended: null });
      await disconnected(h);
    }
    expect(seen).toEqual({
      connected: { problem: null, items: [] },
      limit: { message: 'queued', askedMoreThanOnce: true, problem: null, items: [] },
      level: { message: 'failed', problem: null, items: [] },
      'an empty balance': { problem: 'balance', items: ['relay-waiting'] },
    });
  }, 300_000);

  it("regression: a text the relay refused until the dispatcher's 8 tries ran out failed as \"provider unavailable\": it fails with the relay's reason", async () => {
    const to = await person('Relay Reason');
    const at = h.fakes.relay.calls.length;
    h.fakes.relay.refuseNext(402, NO_BALANCE, 100_000, 'balance');
    let ended: Message;
    try {
      ended = await givenUp(to, 'Your order is ready.');
    } finally {
      h.fakes.relay.refuseNext(402, '', 0);
    }
    expect({ status: ended.status, asks: sends(at).map((c) => c.status), saysTheRelaysReason: (ended.statusDetail ?? '').includes(NO_BALANCE) }, `the message says: ${ended.statusDetail ?? ''}`).toEqual({
      status: 'failed',
      asks: Array.from({ length: 8 }, () => 402),
      saysTheRelaysReason: true,
    });
  }, 300_000);

  it("a text that failed when the dispatcher's tries ran out is sent again: the new one waits while the relay still refuses, goes out once the relay answers, once, and the first stays failed", async () => {
    const to = await person('Relay Again');
    const mark = h.fakes.sms.sent.length;
    const at = h.fakes.relay.calls.length;
    const body = `Your order is ready ${tag()}.`;
    h.fakes.relay.refuseNext(402, NO_BALANCE, 100_000, 'balance');
    let first: Message;
    let again: Message;
    try {
      first = await givenUp(to, body);
      expect(first.status, first.statusDetail ?? '').toBe('failed');
      again = ok<Message>(await text(to.id, body), 'sending it again');
      await settle();
      expect({ another: again.id !== first.id, status: (await message(again.id)).status, reachedTheCarrier: taken(mark, to.phone).length }).toEqual({ another: true, status: 'queued', reachedTheCarrier: 0 });
    } finally {
      h.fakes.relay.refuseNext(402, '', 0);
    }
    await poll(async () => {
      await later(h, MINUTE);
      return taken(mark, to.phone).length > 0 ? true : null;
    }, 'the text sent again going once the relay answers');
    await later(h, 10 * MINUTE);
    const references = new Set(sends(at).map((c) => c.id));
    expect({
      reachedTheCarrier: taken(mark, to.phone).map((m) => (m.body.startsWith(body) ? 'the words' : m.body)),
      again: ['sent', 'delivered'].includes((await message(again.id)).status) ? 'went' : (await message(again.id)).status,
      first: (await message(first.id)).status,
      asksOfTheFirst: sends(at).filter((c) => c.id?.endsWith(first.id) === true).length,
      references: references.size,
      sendsThatReachedTheCarrier: sends(at).filter((c) => c.ran).length,
    }).toEqual({ reachedTheCarrier: ['the words'], again: 'went', first: 'failed', asksOfTheFirst: 8, references: 2, sendsThatReachedTheCarrier: 1 });
  }, 300_000);
});
