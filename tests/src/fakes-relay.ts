// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { AsyncLocalStorage } from 'node:async_hooks';
import { randomBytes } from 'node:crypto';
import type { SendRequest } from '@mados/engine';
import { FILES_SEAM, INSTALL_SEAM, RELAY_KEY_HEADER, createFileStore, createRelay, createSignInBroker, liveConnector, memoryAnswers, relayConnector, serve, type BrokeredNetwork, type SignInBroker, type RelayCall, type RelayConnector, type RelayCost, type RelayFileStore, type RelayRates, type Seam, type ServedSeam } from '@mados/relay';
import type { WebhookRequest } from './fakes-channels.ts';

export interface RelayedCall {
  at: string;
  id: string | null;
  key: string | null;
  seam: string | null;
  method: string | null;
  subAccountId: string | null;
  status: number | null;
  ran: boolean;
}

type RelayOperation = Pick<RelayCall, 'seam' | 'method'>;

export interface FakeRelay {
  readonly url: string;
  serveAt(address: string): void;
  readonly key: { id: string; secret: string };
  readonly issued: readonly { id: string; secret: string }[];
  readonly connector: RelayConnector;
  live(connection: () => { url: string; key: { id: string; secret: string } } | null): RelayConnector;
  readonly calls: RelayedCall[];
  readonly costs: { call: RelayCall; cost: RelayCost }[];
  serve<T extends object>(seam: Seam<T>, target: T): void;
  fetch(request: Request): Promise<Response>;
  refuseNext(status: 402 | 403 | 429, reason: string, times?: number, code?: string, operation?: RelayOperation): void;
  down(on?: boolean): void;
  garbleNext(times?: number): void;
  loseNext(times?: number): void;
  price(of: ((call: RelayCall, value: unknown) => RelayCost | null) | null): void;
  rates(providers: RelayRates[]): void;
  events(provider: string, options?: { fallback?: unknown; live?: (request: WebhookRequest) => boolean; body?: (body: string) => string; signed?: (body: string) => boolean }): void;
  relayed(provider: string): boolean;
  post(provider: string, tool: string, request: WebhookRequest): Promise<Response>;
  readonly files: RelayFileStore;
  readonly gmailSent: SendRequest[];
  send(to: string, body: string): Promise<Response>;
  readonly liveFailures: { to: string; why: string }[];
  bindInstall(api: (request: Request) => Promise<Response>): void;
  liveWait(ms: number): void;
  refuseConnect(on?: boolean): void;
  level(of: 'instant' | 'approved'): void;
  readonly broker: SignInBroker;
  signsInTo(network: string, brokered: BrokeredNetwork): void;
  refuseDirection(on?: boolean): void;
  readonly hookBase: string | null;
  standing(of: { balanceMicros?: number; suspended?: string | null; edge?: { target: string } | null; prospecting?: { vendor: string } | null; rooms?: { sipDomain: string } | null }): void;
  bindClock(now: () => number): void;
  reset(): void;
}

export function createFakeRelay(): FakeRelay {
  let url = 'https://relay.harness.example';
  const key = { id: 'rk_harness', secret: 'harness-relay-secret' };
  const install = { id: 'install_harness', secrets: [key.secret] };
  const issued: { id: string; secret: string }[] = [];
  const KEYS_LIVE = 2;
  const installOf = (keyId: string) => {
    if (keyId === key.id) return install;
    const live = issued.slice(-KEYS_LIVE).find((k) => k.id === keyId);
    return live ? { id: install.id, secrets: [live.secret] } : null;
  };
  const issue = () => {
    const made = { id: `rk_${randomBytes(6).toString('hex')}`, secret: randomBytes(32).toString('base64url') };
    issued.push(made);
    return made;
  };
  const seams: ServedSeam[] = [];
  const calls: RelayedCall[] = [];
  const costs: { call: RelayCall; cost: RelayCost }[] = [];
  const answers = memoryAnswers();
  let clock: () => number = Date.now;
  let relay: ReturnType<typeof createRelay> | null = null;
  const liveFailures: { to: string; why: string }[] = [];
  const files = createFileStore({ url: () => url, now: () => clock(), level: () => level, balance: () => stands.balanceMicros });
  const gmailSent: SendRequest[] = [];
  let refuse: { status: 402 | 403 | 429; reason: string; left: number; code?: string; operation: RelayOperation | undefined } | null = null;
  let isDown = false;
  let garble = 0;
  let lose = 0;
  let priced: ((call: RelayCall, value: unknown) => RelayCost | null) | null = null;
  const relayedEvents = new Map<string, { fallback?: unknown; live?: (request: WebhookRequest) => boolean; body?: (body: string) => string; signed?: (body: string) => boolean }>();
  let installApi: ((request: Request) => Promise<Response>) | null = null;
  let liveWaitMs = 600_000;
  let connectRefused = false;
  let level: 'instant' | 'approved' = 'instant';
  let hookBase: string | null = null;
  const brokered: Record<string, BrokeredNetwork> = {};
  let directionRefused = false;
  const broker = createSignInBroker({ url: () => url, networks: brokered, agree: () => !directionRefused, now: () => clock() });
  const STANDS = { balanceMicros: 25_000_000, suspended: null, edge: { target: 'edge.relay.test' }, prospecting: { vendor: 'fake' }, rooms: { sipDomain: 'sip.relay.test' } };
  let stands: { balanceMicros: number; suspended: string | null; edge: { target: string } | null; prospecting: { vendor: string } | null; rooms: { sipDomain: string } | null } = STANDS;
  let sold: RelayRates[] = [];
  seams.push(
    serve(INSTALL_SEAM, {
      hooks: ({ base }) => {
        hookBase = base;
        return Promise.resolve({ base });
      },
      rates: () => Promise.resolve({ providers: sold }),
      status: () =>
        Promise.resolve({ installId: install.id, level, hipaa: false, suspended: stands.suspended, balanceMicros: stands.balanceMicros, currency: 'USD', dailySendLimit: null, hookBase, seams: [...seams.map((s) => s.name), FILES_SEAM.name], hipaaSeams: [], email: null, edge: stands.edge, prospecting: stands.prospecting, rooms: stands.rooms, payments: { cardFields: `${url}/card-fields` } }),
    }),
  );
  const serving = new AsyncLocalStorage<RelayedCall>();

  function noting<T extends object>(target: T): T {
    return new Proxy(target, {
      get(of, name, receiver) {
        const value: unknown = Reflect.get(of, name, receiver);
        if (typeof value !== 'function') return value;
        return (...args: unknown[]) => {
          const request = serving.getStore();
          if (request) request.ran = true;
          return (value as (...a: unknown[]) => unknown).apply(of, args);
        };
      },
    });
  }

  const theRelay = () =>
    (relay ??= createRelay({
      installs: (keyId) => Promise.resolve(installOf(keyId)),
      seams,
      answers,
      now: () => clock(),
      onLiveFailure: (_install, event, why) => liveFailures.push({ to: event.to, why }),
      guard: (_install, call) => {
        if (!refuse || (refuse.operation && (refuse.operation.seam !== call.seam || refuse.operation.method !== call.method))) return Promise.resolve(null);
        const { status, reason, code } = refuse;
        if (--refuse.left <= 0) refuse = null;
        return Promise.resolve({ status, reason, ...(code === undefined ? {} : { code }) });
      },
      price: (_install, call, value) => priced?.(call, value) ?? null,
      fetch: (request) => {
        if (!installApi) throw new Error("the relay's event came before boot bound the API");
        return installApi(request);
      },
      liveWaitMs,
      connect: { agree: () => !connectRefused, issue: () => ({ installId: install.id, key: issue(), level }) },
      signIn: broker,
      files,
    }));

  async function fetch(request: Request): Promise<Response> {
    const body = await request.clone().text();
    let parsed: Record<string, unknown> = {};
    try {
      const value: unknown = JSON.parse(body);
      if (value !== null && typeof value === 'object') parsed = value as Record<string, unknown>;
    } catch {
    }
    const text = (value: unknown) => (typeof value === 'string' ? value : null);
    const entry: RelayedCall = { at: new Date(clock()).toISOString(), id: request.headers.get('webhook-id'), key: request.headers.get(RELAY_KEY_HEADER), seam: text(parsed['seam']), method: text(parsed['method']), subAccountId: text(parsed['subAccountId']), status: null, ran: false };
    calls.push(entry);
    if (isDown) throw new TypeError('fetch failed: connect ECONNREFUSED: the relay did not answer');
    if (garble > 0) {
      garble--;
      entry.status = 502;
      return new Response('<html><body>502 Bad Gateway</body></html>', { status: 502, headers: { 'content-type': 'text/html' } });
    }
    const response = await serving.run(entry, () => theRelay().fetch(request));
    if (lose > 0 && response.status === 200 && entry.seam !== null) {
      lose--;
      throw new TypeError('fetch failed: the connection closed before the relay answered');
    }
    entry.status = response.status;
    return response;
  }

  const onCost = (call: RelayCall, cost: RelayCost) => void costs.push({ call, cost });
  const connector = relayConnector({ url, key, fetch, now: () => clock(), onCost });

  return {
    get url() {
      return url;
    },
    serveAt(address) {
      url = address;
    },
    key,
    issued,
    connector,
    live: (connection) => liveConnector({ connection, fetch, now: () => clock(), onCost }),
    calls,
    costs,
    serve(seam, target) {
      const at = seams.findIndex((s) => s.name === seam.name);
      const served = serve(seam, noting(target));
      if (at >= 0) seams[at] = served;
      else seams.push(served);
      relay = null;
    },
    fetch,
    refuseNext(status, reason, times = 1, code, operation) {
      refuse = times > 0 ? { status, reason, left: times, operation, ...(code === undefined ? {} : { code }) } : null;
    },
    down(on = true) {
      isDown = on;
    },
    garbleNext(times = 1) {
      garble = Math.max(0, times);
    },
    loseNext(times = 1) {
      lose = Math.max(0, times);
    },
    rates(providers) {
      sold = providers;
    },
    price(of) {
      priced = of;
    },
    events(provider, given = {}) {
      relayedEvents.set(provider, given);
    },
    relayed: (provider) => relayedEvents.has(provider),
    post(provider, tool, request) {
      const signed = ([['x-twilio-signature', 'twilio'], ['x-hub-signature-256', 'meta']] as const).find(([header]) => request.headers[header] !== undefined);
      const given = relayedEvents.get(provider);
      if (given?.signed?.(request.body) === false) return Promise.resolve(new Response(null, { status: 401 }));
      const body = given?.body ? given.body(request.body) : signed === undefined ? request.body : JSON.stringify({ provider: signed[1], payload: request.body, signature: request.headers[signed[0]] });
      const fallback = given?.live === undefined || given.live(request) ? given?.fallback : undefined;
      return theRelay().event({ url: hookBase ?? 'https://install.harness.example', key }, { to: tool, body }, fallback === undefined ? {} : { live: { fallback: () => Response.json(fallback) } });
    },
    liveFailures,
    files,
    gmailSent,
    send: (to, body) => theRelay().event({ url: hookBase ?? 'https://install.harness.example', key }, { to, body }),
    bindInstall(api) {
      installApi = api;
    },
    liveWait(ms) {
      liveWaitMs = ms;
      relay = null;
    },
    refuseConnect(on = true) {
      connectRefused = on;
    },
    level(of) {
      level = of;
    },
    get hookBase() {
      return hookBase;
    },
    broker,
    signsInTo(network, of) {
      brokered[network] = of;
    },
    refuseDirection(on = true) {
      directionRefused = on;
    },
    standing(of) {
      stands = { ...stands, ...of };
    },
    bindClock(now) {
      clock = now;
    },
    reset() {
      calls.length = 0;
      costs.length = 0;
      liveFailures.length = 0;
      gmailSent.length = 0;
      refuse = null;
      isDown = false;
      garble = 0;
      lose = 0;
      priced = null;
      connectRefused = false;
      directionRefused = false;
      level = 'instant';
      stands = STANDS;
    },
  };
}
