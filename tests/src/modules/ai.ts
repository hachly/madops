// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { randomUUID } from 'node:crypto';
import { AGENT_OWN_TOOLS, MODEL_SEAM, ROOMS_RECEIVE, ROOMS_SEAM, createLiveAgentSource, relayModelPort, relayRoomsEvents, relayRoomsPort, type ModelPort, type ModelRequest, type RoomsPort, type SearchPort, type vertexGroundedSearch } from '@mados/ai';
import { either } from '@mados/platform-module';
import { harnessRelayLink } from '../relay-link.ts';
import { bridgeMethods, bridged } from '../rust-server.ts';
import { textingNumber } from '../texting-number.ts';
import { defineHarnessModule, type ObjectMakerContext } from './define.ts';
import { moduleTools } from '../rust-tools.ts';

const LOGO_PNG = 'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==';

let made = 0;

export const RELAY_ROOMS_SECRET = 'harness-relay-rooms-events';
export const ROOM_SIP_KEY = Buffer.alloc(32, 9);

function idAt(out: Record<string, unknown>, ...path: string[]): string {
  let at: unknown = out;
  for (const key of path) at = Array.isArray(at) ? at[Number(key)] : (at as Record<string, unknown> | undefined)?.[key];
  if (typeof at !== 'string') throw new Error(`no id at ${path.join('.')}: ${JSON.stringify(out)}`);
  return at;
}

async function contact(context: ObjectMakerContext): Promise<string> {
  return idAt(await context.call('contacts.create', { firstName: `Card${++made}`, email: `card${made}.${Date.now().toString(36)}@example.com` }), 'id');
}

function servePage(http: ObjectMakerContext['fakes']['http'], host: string): void {
  http.serve(host, (request) =>
    new URL(request.url).pathname === '/' ? { status: 200, headers: { 'content-type': 'text/html' }, body: `<html><title>Prices at ${host}</title><body><p>A deep clean costs 120.</p></body></html>` } : { status: 404 },
  );
}

function site(fakes: ObjectMakerContext['fakes']): string {
  const host = `kb-${++made}-${Date.now().toString(36)}.sites.example`;
  servePage(fakes.http, host);
  return `https://${host}/`;
}

async function crawledSite({ call, fakes }: ObjectMakerContext): Promise<string> {
  const base = idAt(await call('knowledge-bases.create', { name: `Site ${++made}` }), 'id');
  return idAt(await call('knowledge-bases.crawl.start', { id: base, url: site(fakes), refresh: 'weekly' }), 'sourceId');
}

let queue: Promise<unknown> = Promise.resolve();
function scripted(context: ObjectMakerContext, answers: Parameters<ObjectMakerContext['fakes']['ai']['script']>[0], text: string): Promise<Record<string, unknown>> {
  const next = queue.then(() => {
    context.fakes.ai.script(answers);
    return context.call('assistant.messages.send', { text });
  });
  queue = next.catch(() => undefined);
  return next;
}

export default defineHarnessModule({
  name: 'ai',
  after: ['records', 'wallet'],
  compose({ pools, now, fakes, catalog, onError, options, harness, rust }) {
    servePage(fakes.http, 'www.cleaning.example');
    fakes.relay.serve(MODEL_SEAM, fakes.ai.provider);
    const ours = { provider: fakes.ai.provider.provider, regions: fakes.ai.provider.regions };
    const throughRelay = relayModelPort(fakes.relay.connector, ours);
    const link = harnessRelayLink({ pools, fakes, options, onError, now });
    const throughLink = relayModelPort(fakes.relay.live(() => link.current()), ours);
    const relayedRooms = (): RoomsPort => {
      fakes.relay.serve(ROOMS_SEAM, fakes.roomsProvider);
      fakes.relay.events(fakes.roomsProvider.provider, { body: (body) => JSON.stringify({ payload: (JSON.parse(body) as { payload?: unknown }).payload }) });
      return relayRoomsPort(fakes.relay.connector, {
        secret: RELAY_ROOMS_SECRET,
        sipDomain: () => {
          const standing = link.standingNow();
          return standing?.seams.includes(ROOMS_SEAM.name) ? (standing.rooms?.sipDomain ?? null) : null;
        },
      });
    };
    const rooms = options.relay?.rooms ? relayedRooms() : fakes.roomsProvider;
    const provider = options.relay?.ai ? throughRelay : either(link, 'ai', throughLink, fakes.ai.provider);
    const add = (route: string, handler: Parameters<typeof rust.bridge>[1]) => rust.bridge(route, handler);
    const model = (prefix: string, port: ModelPort) => {
      add(`${prefix}/info`, bridged(() => ({ provider: port.provider, regions: port.regions })));
      add(`${prefix}/generate`, (body, signal) => bridged((request) => port.generate({ ...(request as ModelRequest), ...(signal ? { signal } : {}) }))(body));
      bridgeMethods(add, prefix, port, ['checkKey']);
    };
    model('fakes/ai/model', provider);
    for (const [name, port] of Object.entries(fakes.ai.ownProviders())) model(`fakes/ai/own/${name}`, port);
    const search = fakes.search.provider as SearchPort | ReturnType<typeof vertexGroundedSearch>;
    add('fakes/ai/search/info', bridged(() => ({ provider: search.provider, grounded: 'answer' in search })));
    add(
      'fakes/ai/search/answer',
      bridged(async (query, timeoutMs) => {
        if (!('answer' in search)) throw new Error('The search provider has no answer method.');
        let usage: unknown;
        const answer = await search.answer(String(query), AbortSignal.timeout(Number(timeoutMs)), (measured) => {
          usage = measured;
        });
        return [answer, usage];
      }),
    );
    bridgeMethods(add, 'fakes/ai/search', fakes.search.provider, ['search']);
    add('fakes/ai/mcp/servers', bridged(() => fakes.mcp.servers));
    bridgeMethods(add, 'fakes/ai/mcp', fakes.mcp.port, ['listTools', 'call', 'checkKey']);
    add('fakes/ai/http/lookup', bridged((host) => fakes.http.lookup(String(host))));
    add(
      'fakes/ai/http/send',
      bridged(async (address, asked) => {
        const sent = asked as { url: string; method: string; headers: [string, string][]; bodyBase64: string | null };
        const request = new Request(sent.url, { method: sent.method, headers: sent.headers, ...(sent.bodyBase64 === null ? {} : { body: Buffer.from(sent.bodyBase64, 'base64') }) });
        const response = await fakes.http.send(String(address), request);
        return { status: response.status, statusText: response.statusText, headers: [...response.headers], bodyBase64: Buffer.from(await response.arrayBuffer()).toString('base64') };
      }),
    );
    const roomsAt = rooms as unknown as Record<string, unknown>;
    add('fakes/ai/rooms/info', bridged(() => ({ provider: rooms.provider, url: typeof roomsAt['url'] === 'string' ? roomsAt['url'] : null })));
    add('fakes/ai/rooms/has', bridged((method) => typeof roomsAt[String(method)] === 'function'));
    bridgeMethods(add, 'fakes/ai/rooms', rooms, ['project', 'createRoom', 'sipAddress', 'token', 'say', 'invite', 'canDial', 'remove', 'recording', 'close', 'enginesOff', 'elevenVoices', 'voiceSample', 'signal', 'agentsIn', 'rejoin']);
    const browserSessions = new Map<string, Awaited<ReturnType<typeof fakes.browsers.port.open>>>();
    const browserSession = (id: unknown) => {
      const found = browserSessions.get(String(id));
      if (!found) throw new Error(`no browser session ${String(id)}`);
      return found;
    };
    add(
      'fakes/ai/browsers/open',
      bridged(async (taskId, proxyId) => {
        const session = await fakes.browsers.port.open({
          taskId: String(taskId),
          proxy: async (request) => {
            const body = request.body === null ? null : Buffer.from(await request.arrayBuffer()).toString('base64');
            const said = (await rust.server().hook('ai', 'browser-proxy', { proxyId, url: request.url, method: request.method, headers: [...request.headers], bodyBase64: body })) as {
              status: number;
              statusText: string;
              headers: [string, string][];
              bodyBase64: string;
            } | null;
            if (said === null) return null;
            const headers = new Headers();
            for (const [name, value] of said.headers) headers.append(name, value);
            const empty = said.status === 101 || said.status === 204 || said.status === 205 || said.status === 304;
            return new Response(empty ? null : Buffer.from(said.bodyBase64, 'base64'), { status: said.status, statusText: said.statusText, headers });
          },
        });
        browserSessions.set(session.id, session);
        return { id: session.id };
      }),
    );
    add('fakes/ai/browsers/act', bridged((id, action) => browserSession(id).act(action as Parameters<ReturnType<typeof browserSession>['act']>[0])));
    add('fakes/ai/browsers/close', bridged((id) => browserSession(id).close()));
    return {
      tools: moduleTools('ai'),
      exampleFills: {
        'ai.own-keys.connect': ({ input, fakes: given }) => Promise.resolve({ apiKey: given.ai.ownKey(String(input['provider'])) }),
        'knowledge-bases.crawl.start': ({ fakes: given }) => Promise.resolve({ url: site(given) }),
      },
      principals: { sources: { liveAgents: createLiveAgentSource({ migrator: pools.migrator }) }, liveAgentOwnTools: AGENT_OWN_TOOLS },
      webhooks: { [fakes.roomsProvider.provider]: 'live-ai-agents.rooms.receive' },
      ...(options.relay?.rooms
        ? {
            relayReceivers: {
              [ROOMS_RECEIVE]: relayRoomsEvents({
                secret: RELAY_ROOMS_SECRET,
                deliver: (body) => {
                  const h = harness();
                  return Promise.resolve(h.api.fetch(new Request(`https://${h.world.brands[0]?.host ?? 'localhost'}/live-ai-agents/rooms/receive`, { method: 'POST', body, headers: { 'content-type': 'application/json' } })));
                },
              }),
            },
          }
        : {}),
      makers: {
        'live-ai-agents.outbound:outbound': async ({ call }) => {
          const agent = idAt(await call('live-ai-agents.create', { name: `Caller ${++made}` }), 'id');
          await call('live-ai-agents.voice.set', { id: agent, on: true });
          await call('live-ai-agents.publish', { id: agent });
          return agent;
        },
        'routines:routine': async ({ call }) => {
          const [example] = catalog().find((tool) => tool.name === 'routines.create')?.examples ?? [];
          if (!example) throw new Error('routines.create has no example to make a Routine from');
          return idAt(await call('routines.create', { ...example, name: `Weekly report ${++made}` }), 'id');
        },
        'routines.webhook:webhook': async ({ call }) => {
          const routine = await call('routines.create', { name: `Hooked ${Date.now().toString(36)}`, task: 'Note the request.', grant: { tools: ['contacts.list'] } });
          await call('routines.triggers.set', { id: routine['id'], triggers: [{ kind: 'webhook' }] });
          return String(routine['id']);
        },
        'assistant.chats:chat': async (context) => {
          return idAt(await scripted(context, [{ text: 'Hello.' }], `Hello (${++made})`), 'chat', 'id');
        },
        'assistant.messages:message': async (context) => {
          return idAt(await scripted(context, [{ text: 'Hello.' }], `Hi (${++made})`), 'message', 'id');
        },
        'assistant.previews:preview': async (context) => {
          if (context.subAccountId === null) {
            const snapshot = { name: `Card ${++made}`, fromSubAccountId: randomUUID(), items: [] };
            const out = await scripted(context, [{ tool: 'snapshots.create', input: snapshot }, { text: 'It waits on the card.' }], `Save a Snapshot (${made})`);
            return idAt(out, 'message', 'previews', '0', 'id');
          }
          const ids = [await contact(context), await contact(context)];
          const out = await scripted(context, [{ tool: 'records.bulk.start', input: { kind: 'contact', selection: { ids }, action: { type: 'tags.add', tags: ['card'] } } }, { text: 'It waits on the card.' }], `Tag these two (${++made})`);
          return idAt(out, 'message', 'previews', '0', 'id');
        },
        'live-ai-agents.reviews:message': async (context) => {
          const { call } = context;
          const n = ++made % 1000;
          const account = (await textingNumber(context, pools.migrator, `Agent texts ${Date.now()}-${n}`)).id;
          const agent = idAt(await call('live-ai-agents.create', { name: `Reviewed ${made}`, tools: ['conversations.send'] }), 'id');
          await call('live-ai-agents.publish', { id: agent });
          await call('live-ai-agents.channels.set', { id: agent, channelAccountIds: [account] });
          const contactId = idAt(await call('contacts.create', { firstName: `Texted${made}`, phone: `+14155550${String(n).padStart(3, '0')}` }), 'id');
          await call('live-ai-agents.outbound.start', { id: agent, contactIds: [contactId], channel: 'sms', channelAccountId: account });
          for (let i = 0; i < 200; i++) {
            const { conversations } = (await call('conversations.list', { filter: { contactId } })) as { conversations?: { id: string }[] };
            for (const c of conversations ?? []) {
              const { messages } = (await call('conversations.messages.list', { conversationId: c.id, limit: 20 })) as { messages?: { id: string; writtenByAi?: boolean; direction?: string }[] };
              const written = (messages ?? []).find((m) => m.direction === 'outbound' && m.writtenByAi === true);
              if (written) return written.id;
            }
            await new Promise((resolve) => setTimeout(resolve, 50));
          }
          throw new Error(`the agent wrote no message to ${contactId}`);
        },
        'live-ai-agents.channels:channelAccount': async ({ call }) => idAt(await call('channel-accounts.connect', { channel: 'live-chat', name: `Desk chat ${++made}`, credentials: {} }), 'connected', '0', 'id'),
        'live-ai-agents:fromSubAccount': async ({ made: objects, subAccountId }) => {
          const agentId = typeof objects['id'] === 'string' ? objects['id'] : null;
          const { rows } = await pools.migrator.query<{ sub_account_id: string }>('SELECT sub_account_id FROM ai_agents WHERE id = $1', [agentId]);
          const at = rows[0]?.sub_account_id ?? subAccountId;
          if (!at) throw new Error('the agent to share was not made in a Sub-account');
          return at;
        },
        'live-ai-agents:subAccount': async ({ made: objects }) => {
          const agentId = typeof objects['id'] === 'string' ? objects['id'] : null;
          const { rows } = await pools.migrator.query<{ id: string }>(
            `SELECT s.id FROM sub_accounts s JOIN ai_agents a ON a.id = $1 JOIN sub_accounts f ON f.id = a.sub_account_id
              WHERE s.account_id = f.account_id AND s.brand_id = f.brand_id AND s.id <> f.id AND s.deleted_at IS NULL ORDER BY s.created_at LIMIT 1`,
            [agentId],
          );
          const id = rows[0]?.id;
          if (!id) throw new Error('no other Sub-account to share the agent with');
          return id;
        },
        'knowledge-bases.crawl:source': (context) => crawledSite(context),
        'knowledge-bases.crawl:crawl': async ({ call }) => idAt(await call('knowledge-bases.create', { name: `Crawled ${++made}` }), 'id'),
        'knowledge-bases.pages:page': async (context) => {
          const sourceId = await crawledSite(context);
          return idAt(await context.call('knowledge-bases.pages.list', { sourceId }), 'pages', '0', 'id');
        },
        'knowledge-bases.tables:table': async ({ call, tool }) => {
          const base = idAt(await call('knowledge-bases.create', { name: `Prices ${++made}` }), 'id');
          if (tool === 'knowledge-bases.tables.import') return base;
          return idAt(await call('knowledge-bases.tables.import', { id: base, name: `Prices ${made}`, csv: 'Service,Price\nDeep clean,120\n' }), 'id');
        },
        'ai.media:file': async ({ call }) => idAt(await call('media.files.upload', { name: `Logo ${++made}.png`, contentType: 'image/png', contentBase64: LOGO_PNG }), 'id'),
        'assistant.memory:memory': async (context) => idAt(await context.call('assistant.memory.update', { text: `A fact ${++made}` }), 'item', 'id'),
        'connectors:setup': async ({ call }) => {
          const { connectors } = (await call('connectors.list', {})) as { connectors?: { id: string; target: { kind: string } }[] };
          for (const c of connectors ?? []) if (c.target.kind === 'in-app-assistant') await call('connectors.delete', { id: c.id });
          return '';
        },
        'assistant.dispatch:setup': async (context) => {
          await textingNumber(context, pools.migrator);
          return '';
        },
        'ai.dispatch:dispatch': async (context) => {
          const { call } = context;
          await textingNumber(context, pools.migrator);
          const phone = `+12025552${String(++made % 1000).padStart(3, '0')}`;
          await call('assistant.dispatch.link', { phone });
          const { rows } = await pools.migrator.query<{ id: string }>("SELECT id FROM ai_items WHERE kind = 'dispatch-text' AND data->>'to' = $1 ORDER BY created_at DESC LIMIT 1", [phone]);
          const text = rows[0]?.id;
          if (!text) throw new Error(`assistant.dispatch.link queued no text to ${phone}`);
          return text;
        },
      },
    };
  },
});
