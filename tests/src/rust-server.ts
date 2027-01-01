// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { execFileSync, spawn, type ChildProcess } from 'node:child_process';
import { once } from 'node:events';
import { existsSync, mkdtempSync, rmSync } from 'node:fs';
import http from 'node:http';
import { createConnection, type Socket } from 'node:net';
import { constants, tmpdir } from 'node:os';
import path from 'node:path';
import { createInterface } from 'node:readline';
import { json } from 'node:stream/consumers';
import { fileURLToPath } from 'node:url';
import pg from 'pg';
import type { ProxyTrust } from '@mados/identity';
import type { Runtime, ToolErrorBody } from '@mados/tools';
import type { OutboxEvent } from '@mados/outbox';
import type { HarnessDispatcher } from './dispatch.ts';
import type { HarnessEngine, HarnessRelay, RelayMark } from './engine.ts';
import type { StepContracts } from './step-contracts.ts';
import type { FakeHttp } from './fakes-http.ts';

type CallOptions = Parameters<Runtime['run']>[2];
type CallResult = Awaited<ReturnType<Runtime['run']>>;
type OperationInfo = Extract<CallResult, { ok: true }>['operation'];

const REPO = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '../..');

export function rustServerBinary(): string {
  return process.env['MADOS_RUST_SERVER_BIN'] ?? path.join(REPO, 'target/harness/server/madops-server');
}

export function listeningPort(output: string): number | null {
  for (const line of output.split('\n')) {
    try {
      const said = JSON.parse(line) as { message?: unknown; port?: unknown };
      if (said.message === 'listening' && typeof said.port === 'number') return said.port;
    } catch {
    }
  }
  return null;
}

export type BridgeHandler = (body: Record<string, unknown>, signal?: AbortSignal) => unknown;

const originalQuery = Reflect.get(pg.Client.prototype, 'query');

function queryObserver(): BridgeHandler {
  const clients = new Map<string, pg.Client>();
  return async (body) => {
    if (pg.Client.prototype.query === originalQuery) return {};
    const { connection, sql, rows, values } = body as {
      connection: string;
      sql: string;
      rows: unknown[];
      values: (string | null | { array: number; text: string })[];
    };
    const client = clients.get(connection) ?? new pg.Client();
    clients.set(connection, client);
    const params = values.map((v) => {
      if (v === null || typeof v === 'string') return v;
      const parse = pg.types.getTypeParser(v.array, 'text') as (text: string) => unknown;
      return parse(v.text);
    });
    try {
      const answer = client.query(sql, params);
      const queue = Reflect.get(client, '_queryQueue') as { callback(error: null, result: unknown): void }[];
      queue.shift()?.callback(null, { rows, rowCount: rows.length });
      await answer;
      return {};
    } catch (error) {
      return { error: error instanceof Error ? error.message : String(error), code: error instanceof Error && 'code' in error ? error.code : undefined };
    }
  };
}

function networkCause(error: unknown, left: number): unknown {
  if (!(error instanceof Error) || left === 0) return undefined;
  const code = 'code' in error && typeof error.code === 'string' ? error.code : undefined;
  return { name: error.name, message: error.message, code, cause: networkCause(error.cause, left - 1) };
}

export function httpBridge(fake: FakeHttp): Record<string, BridgeHandler> {
  return {
    'fakes/http/lookup': bridged((host) => fake.lookup(String(host))),
    'fakes/http/send': async (body, signal) => {
      const [address, sent] = body['args'] as [string, { url: string; method: string; headers: [string, string][]; body: string | null }];
      try {
        const response = await fake.send(address, new Request(sent.url, {
          method: sent.method, headers: sent.headers, redirect: 'manual', ...(signal ? { signal } : {}),
          ...(sent.body === null ? {} : { body: Buffer.from(sent.body, 'base64') }),
        }));
        const headers: [string, string][] = [];
        response.headers.forEach((value, key) => headers.push([key, value]));
        return { value: { status: response.status, statusText: response.statusText, headers, body: Buffer.from(await response.arrayBuffer()).toString('base64') } };
      } catch (error) {
        return { thrown: networkCause(error, 4) ?? { name: 'Error', message: String(error) } };
      }
    },
  };
}

export function bridged(run: (...args: unknown[]) => unknown): BridgeHandler {
  return async (body) => {
    try {
      const value = await run(...((body['args'] as unknown[] | undefined) ?? []));
      return { value: value instanceof Uint8Array ? Buffer.from(value).toString('base64') : (value ?? null) };
    } catch (error) {
      const own = typeof error === 'object' && error !== null ? { ...(error as Record<string, unknown>) } : {};
      const name = error instanceof Error ? error.name : 'Error';
      const kind = typeof error === 'object' && error !== null ? (error.constructor?.name ?? 'Error') : 'Error';
      return { thrown: { ...own, name, class: kind, message: error instanceof Error ? error.message : String(error) } };
    }
  };
}

export function bridgeMethods(add: (route: string, handler: BridgeHandler) => void, prefix: string, target: object, methods: readonly string[]): void {
  const reach = target as Record<string, unknown>;
  for (const method of methods) {
    add(`${prefix}/${method}`, bridged((...args) => {
      const found = reach[method];
      if (typeof found !== 'function') throw new Error(`${prefix} has no method ${method}`);
      return (found as (...a: unknown[]) => unknown).apply(target, args);
    }));
  }
}

function unexpectedError({ tool, error }: { tool: string; error: string }): { tool: string; error: unknown } {
  if (tool === 'engine' || tool === 'dispatch') {
    try {
      const entry: unknown = JSON.parse(error);
      if (entry && typeof entry === 'object' && 'ev' in entry && typeof entry.ev === 'string') return { tool, error: entry };
    } catch {}
  }
  return { tool, error: new Error(error) };
}

export interface RustServer {
  readonly port: number;
  restart(): Promise<void>;
  twin(): Promise<Pick<RustServer, 'harness' | 'close'>>;
  fetch(request: Request): Promise<Response>;
  harness(route: string, body?: unknown): Promise<unknown>;
  hook(module: string, name: string, input?: unknown): Promise<unknown>;
  each(name: string, input?: unknown): Promise<Record<string, unknown>>;
  loseCommit(tool: string, times: number): void;
  drain(): Promise<{ unexpected: { tool: string; error: unknown }[]; refusals: string[] }>;
  close(): Promise<void>;
}

type EngineSeam = { server(): RustServer; bridge(route: string, handler: BridgeHandler): void };

export function rustDispatcher(seam: EngineSeam): HarnessDispatcher {
  return {
    get dispatcher(): never {
      throw new Error('the dispatcher runs in the Rust server');
    },
    async settle() {
      await seam.server().hook('engine', 'dispatch');
    },
    async move(ms) {
      await seam.server().hook('engine', 'advance', { ms });
    },
    async stop() {
      await this.settle();
    },
  };
}

export function rustEngine(seam: EngineSeam, stepContracts: StepContracts, advance: (ms: number) => Promise<void>): HarnessEngine {
  const delivered = new Map<string, number>();
  const holds = new Set<(event: OutboxEvent) => boolean>();
  const triggerLog: Record<string, unknown>[] = [];
  const hook = (name: string, input?: unknown) => seam.server().hook('engine', name, input);
  const relay = (action: string, mark?: RelayMark) => hook('relay', { action, mark });
  const settle = async () => {
    await hook('drain');
    const entries = await hook('triggerLog') as Record<string, unknown>[];
    triggerLog.splice(0, triggerLog.length, ...entries);
  };
  const count = (id: string) => delivered.set(id, (delivered.get(id) ?? 0) + 1);
  const eventsOf = (body: Record<string, unknown>) => (body['events'] as OutboxEvent[]).map((event) => ({ ...event, createdAt: new Date(event.createdAt) }));
  seam.bridge('fakes/engine/delivering', (body) => {
    for (const id of body['ids'] as string[]) count(id);
    return {};
  });
  seam.bridge('fakes/engine/hold', (body) => eventsOf(body).map((event) => {
    if ([...holds].some((match) => match(event))) return true;
    count(event.eventId);
    return false;
  }));
  let requestId = 0;
  const orders = new Map<number, Parameters<HarnessRelay['release']>[0]>();
  seam.bridge('fakes/engine/order', (body) => {
    const held = eventsOf(body);
    const order = orders.get(Number(body['request']));
    const positions = new Map(held.map((event, index) => [event, index]));
    return (order ? order(held) : held).map((event) => {
      const index = positions.get(event) ?? held.findIndex((e) => e.eventId === event.eventId);
      if (index < 0) throw new Error('the relay can only release held events');
      return index;
    });
  });
  return {
    engine: new Proxy({} as HarnessEngine['engine'], {
      get(_target, name) {
        if (name === 'raiseDue') return async () => Number(await hook('raiseDue'));
        if (name === 'enrol') return async (events: readonly OutboxEvent[]) =>
          Number(await hook('enrol', events.map((event) => ({ ...event, createdAt: event.createdAt.getTime() }))));
        throw new Error(`the engine's ${String(name)} runs in the Rust server`);
      },
    }),
    triggerLog,
    settle,
    async advance(ms) {
      if (!(ms >= 0)) throw new Error('the clock only moves forward');
      await settle();
      await advance(ms);
      await settle();
    },
    async deploy(shipped = {}) {
      const next = stepContracts.merged(shipped);
      await hook('deploy', shipped);
      stepContracts.replace(next);
    },
    async stop() {
      await hook('stop');
    },
    relay: {
      async stop() { await relay('stop'); },
      async start() { await relay('start'); },
      async mark() { return await relay('mark') as RelayMark; },
      async rewind(mark) { await relay('rewind', mark); },
      deliveries: (eventId) => delivered.get(eventId) ?? 0,
      hold(match) {
        holds.add(match);
        return () => holds.delete(match);
      },
      async release(order) {
        const request = ++requestId;
        orders.set(request, order);
        try {
          const released = await hook('release', { request });
          await settle();
          return Number(released);
        } finally {
          orders.delete(request);
        }
      },
    },
  };
}

export function rustRuntime(registry: Runtime['registry'], now: () => number, server: RustServer): Runtime {
  const run = async (name: string, input: unknown, options: CallOptions): Promise<CallResult> => {
    const sent = {
      tenant: options.tenant,
      surface: options.surface,
      ...(options.operationId === undefined ? {} : { operationId: options.operationId }),
      ...(options.approvalId === undefined ? {} : { approvalId: options.approvalId }),
      ...(options.ourPrices ? { ourPrices: true } : {}),
      ...(options.auto ? { auto: true } : {}),
      ...(options.clientAddress ? { clientAddress: options.clientAddress } : {}),
      ...(options.clientAgent ? { clientAgent: options.clientAgent } : {}),
      ...(options.job ? { job: options.job } : {}),
      ...(options.partOf ? { partOf: options.partOf } : {}),
    };
    const done = (await server.harness('run', { name, input, options: sent })) as { ok: boolean; data?: unknown; operation?: OperationInfo; error?: ToolErrorBody };
    if (done.ok) return { ok: true, data: done.data, operation: done.operation ?? null };
    return { ok: false, error: done.error ?? { code: 'internal', message: 'the Rust server gave no error' } };
  };
  return {
    registry,
    now,
    run,
    estimate(name, input) {
      const tool = registry.get(name);
      if (!tool?.spends) return null;
      return tool.spends.estimate(tool.input.parse(input));
    },
    async logStanding(input) {
      return await server.harness('log-standing', input) as 'logged' | 'there';
    },
    async runBatch(calls, options) {
      if (calls.some((call) => call.beforeRelease)) throw new Error('The Rust harness cannot send beforeRelease callbacks in a batch.');
      return await server.harness('run-batch', { calls, options }) as CallResult[];
    },
  };
}

interface Answered {
  status: number;
  headers: http.IncomingHttpHeaders;
  body: Buffer;
}

function send(port: number, method: string, target: string, headers: Record<string, string>, body: Buffer | null): Promise<Answered> {
  return new Promise((resolve, reject) => {
    const request = http.request({ host: '127.0.0.1', port, method, path: target, headers: body ? { ...headers, 'content-length': String(body.length) } : headers }, (response) => {
      const chunks: Buffer[] = [];
      response.on('data', (chunk: Buffer) => chunks.push(chunk));
      response.on('end', () => resolve({ status: response.statusCode ?? 0, headers: response.headers, body: Buffer.concat(chunks) }));
      response.on('error', reject);
    });
    request.on('error', reject);
    if (body) request.write(body);
    request.end();
  });
}

function startBridge(handlers: Record<string, BridgeHandler>): Promise<{ url: string; close: () => Promise<void> }> {
  const server = http.createServer((request, response) => {
    const chunks: Buffer[] = [];
    request.on('data', (chunk: Buffer) => chunks.push(chunk));
    request.on('end', () => {
      const route = (request.url ?? '/').slice(1);
      const handler = handlers[route];
      const reply = (status: number, value: unknown) => {
        response.writeHead(status, { 'content-type': 'application/json' });
        response.end(JSON.stringify(value ?? null));
      };
      if (!handler) {
        reply(404, { error: `the harness bridge has no route ${route}` });
        return;
      }
      const text = Buffer.concat(chunks).toString('utf8');
      const controller = new AbortController();
      response.once('close', () => {
        if (!response.writableEnded) controller.abort();
      });
      void Promise.resolve().then(() => handler(text === '' ? {} : (JSON.parse(text) as Record<string, unknown>), controller.signal)).then(
        (value) => reply(200, value),
        (error: unknown) => reply(500, { error: error instanceof Error ? error.message : String(error) }),
      );
    });
  });
  return new Promise((resolve, reject) => {
    server.keepAliveTimeout = 120_000;
    server.on('error', reject);
    server.listen(0, '127.0.0.1', () => {
      const address = server.address();
      if (address === null || typeof address === 'string') {
        reject(new Error('the harness bridge has no port'));
        return;
      }
      resolve({ url: `http://127.0.0.1:${address.port}`, close: () => new Promise<void>((done) => server.close(() => done())) });
    });
  });
}

async function launchSandbox(directory: string, id: string): Promise<void> {
  const pipes = new Set<Socket>();
  const connect = async () => {
    const socket = createConnection(path.join(directory, id));
    pipes.add(socket);
    await once(socket, 'connect');
    socket.on('error', () => socket.destroy());
    return socket;
  };
  try {
    const { args, env } = await json(await connect()) as { args: string[]; env: Record<string, string> };
    const control = await connect();
    const stdio = [await connect(), await connect(), await connect()];
    const child = spawn('/bin/bash', args, { cwd: '/', env, stdio });
    const kill = () => {
      if (child.exitCode === null && child.signalCode === null) child.kill('SIGKILL');
    };
    control.once('data', kill);
    control.once('close', kill);
    const send = (n: number) => {
      const bytes = Buffer.alloc(4);
      bytes.writeUInt32LE(n);
      control.write(bytes);
    };
    child.once('error', () => control.destroy());
    child.once('exit', (code, signal) => {
      send(signal ? constants.signals[signal] : (code ?? 1) << 8);
      control.end();
    });
    if (control.destroyed) kill();
    else if (child.pid !== undefined) send(child.pid);
    pipes.delete(control);
  } finally {
    for (const socket of pipes) socket.destroy();
  }
}

export async function startRustServer(options: { app: string; migrator: string; now: () => number; frozen: () => boolean; trust: ProxyTrust; bridge: Record<string, BridgeHandler>; env?: Readonly<Record<string, string>> }): Promise<RustServer> {
  const binary = rustServerBinary();
  if (!existsSync(binary)) throw new Error(`no Rust server at ${binary}: build it with cargo build --locked -p madops-server --profile server --features harness --target-dir target/harness`);
  if (!existsSync(path.join(REPO, 'packages/modules/ai/dist/language.bin'))) {
    execFileSync(process.execPath, ['packages/modules/ai/pack-language.ts'], { cwd: REPO, stdio: 'inherit' });
  }
  options.bridge['runtime/query'] = queryObserver();
  const bridge = await startBridge(options.bridge);
  async function launch() {
    const directory = process.platform === 'linux' ? mkdtempSync(path.join(tmpdir(), 'sandboxes-')) : undefined;
    const child: ChildProcess = spawn(binary, ['api'], {
      env: {
        ...process.env, ...options.env, DATABASE_APP_URL: options.app, DATABASE_MIGRATOR_URL: options.migrator, PORT: '0', MADOS_HARNESS_BRIDGE: bridge.url,
        MADOPS_HARNESS_SANDBOXES: directory,
        MADOS_TRUSTED_PROXIES: (options.trust.trustedProxies ?? []).join(','),
        MADOS_HARNESS_FORWARDED_HOST: String(options.trust.forwardedHost !== false),
      },
      stdio: ['ignore', 'pipe', 'inherit'],
    });
    const exited = new Promise<void>((done) => child.once('exit', () => {
      if (directory) rmSync(directory, { recursive: true, force: true });
      done();
    }));
    const port = await new Promise<number>((resolve, reject) => {
      const lines = createInterface({ input: child.stdout ?? process.stdin });
      const late = setTimeout(() => reject(new Error('the Rust server did not say its port within 30 s')), 30_000);
      child.once('exit', (code) => {
        clearTimeout(late);
        reject(new Error(`the Rust server stopped before listening (exit ${code})`));
      });
      lines.on('line', (line) => {
        let said: { message?: string; port?: number; id?: string } = {};
        try {
          said = JSON.parse(line) as typeof said;
        } catch {
          process.stdout.write(`${line}\n`);
          return;
        }
        if (said.message === 'sandbox' && directory && said.id && /^[a-f0-9]{16}$/.test(said.id)) {
          void launchSandbox(directory, said.id).catch((error: unknown) => console.error(error));
        } else if (said.message === 'listening' && typeof said.port === 'number') {
          clearTimeout(late);
          resolve(said.port);
        } else if (said.message !== 'composed') process.stdout.write(`${line}\n`);
      });
    }).catch(async (error: unknown) => {
      child.kill('SIGKILL');
      await exited;
      await bridge.close();
      throw error;
    });

    async function stop() {
      if (child.exitCode === null && child.signalCode === null) {
        child.kill('SIGTERM');
        const forced = setTimeout(() => child.kill('SIGKILL'), 5_000);
        await exited;
        clearTimeout(forced);
      }
    }
    return { port, stop };
  }
  let running = await launch();

  function clockHeaders(): Record<string, string> {
    const headers: Record<string, string> = { 'x-harness-now': String(Math.round(options.now())) };
    headers['x-harness-sql'] = pg.Client.prototype.query === originalQuery ? '0' : '1';
    if (options.frozen()) headers['x-harness-frozen'] = '1';
    return headers;
  }
  let pending: Promise<unknown> = Promise.resolve();
  const harnessAt = async (port: number, route: string, body: unknown = {}): Promise<unknown> => {
    const answered = await send(port, 'POST', `/__harness/${route}`, { 'content-type': 'application/json', ...clockHeaders() }, Buffer.from(JSON.stringify(body)));
    const text = answered.body.toString('utf8');
    if (answered.status === 500 && route.startsWith('hook/engine/')) {
      const body: unknown = JSON.parse(text);
      if (body && typeof body === 'object' && 'error' in body && typeof body.error === 'string') throw new Error(body.error);
    }
    if (answered.status !== 200) throw new Error(`the Rust server refused harness ${route} (${answered.status}): ${text}`);
    return JSON.parse(text) as unknown;
  };
  const harness = (route: string, body?: unknown) => harnessAt(running.port, route, body);

  return {
    get port() { return running.port; },
    async restart() {
      await pending;
      await running.stop();
      running = await launch();
    },
    async twin() {
      const other = await launch();
      return { harness: (route, body) => harnessAt(other.port, route, body), close: other.stop };
    },
    async fetch(request) {
      await pending;
      const url = new URL(request.url);
      const headers: Record<string, string> = {};
      request.headers.forEach((value, name) => {
        if (name !== 'accept-encoding' && name !== 'x-harness-peer' && name !== 'x-harness-frozen' && name !== 'x-harness-sql') headers[name] = value;
      });
      const peer = options.trust.peerAddress?.(request);
      if (peer !== undefined) headers['x-harness-peer'] = peer;
      headers['host'] = url.host;
      Object.assign(headers, clockHeaders());
      headers['x-harness-scheme'] = url.protocol.slice(0, -1);
      const body = request.method === 'GET' || request.method === 'HEAD' ? null : Buffer.from(await request.arrayBuffer());
      const answered = await send(running.port, request.method, `/__harness/api${url.pathname}${url.search}`, headers, body);
      const out = new Headers();
      for (const [name, value] of Object.entries(answered.headers)) {
        if (value === undefined || name === 'content-length' || name === 'transfer-encoding' || name === 'connection' || name === 'date' || name === 'keep-alive') continue;
        for (const one of Array.isArray(value) ? value : [value]) out.append(name, one);
      }
      const empty = answered.status === 204 || answered.status === 304 || request.method === 'HEAD';
      return new Response(empty ? null : new Uint8Array(answered.body), { status: answered.status, headers: out });
    },
    harness,
    hook: (module, name, input = {}) => harness(`hook/${module}/${name}`, input),
    each: async (name, input = {}) => (await harness(`each/${name}`, input)) as Record<string, unknown>,
    loseCommit(tool, times) {
      const earlier = pending;
      pending = earlier.then(() => harness('lose-commit', { tool, times }));
    },
    async drain() {
      await pending;
      const unexpected = (await harness('unexpected')) as { tool: string; error: string }[];
      const refusals = (await harness('refusals')) as string[];
      return { unexpected: unexpected.map(unexpectedError), refusals };
    },
    async close() {
      await running.stop();
      await bridge.close();
    },
  };
}
