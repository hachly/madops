// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { AsyncLocalStorage } from 'node:async_hooks';
import { MessageChannel, Worker, receiveMessageOnPort } from 'node:worker_threads';
import { NeedsPerson, ToolError, type AnyTool, type CallResult, type Registry, type ToolCaller, type ToolContext } from '@mados/tools';
import type { ClientBase } from 'pg';
import * as z from 'zod';
import type { RustSeam } from './modules/define.ts';
import { execFileSync } from 'node:child_process';
import { rustServerBinary } from './rust-server.ts';

let contracts: Map<string, AnyTool[]> | undefined;

function schemaField(key: string, value: unknown): unknown {
  if (value && typeof value === 'object' && 'propertyNames' in value) {
    const schema = value as z.core.JSONSchema.JSONSchema;
    const item = schema.additionalProperties;
    if (schema.type === 'object' && item && schema.required && !schema.properties) {
      schema.properties = Object.fromEntries(schema.required.map((name) => [name, item]));
    }
  }
  return key === 'pattern' && value === '^[^\\p{Cc}]*$' ? '^[^\\x00-\\x1f\\x7f-\\x9f]*$' : value;
}

function outputSchema(output: z.core.JSONSchema.JSONSchema) {
  const schema = z.fromJSONSchema(output);
  if (!(schema instanceof z.ZodObject)) return schema.meta(output);
  const fields: Record<string, z.ZodType> = {};
  for (const [key, field] of Object.entries(schema.shape)) {
    if (!(field instanceof z.ZodUnion) || field.options.length !== 2) continue;
    const [object, empty] = field.options;
    if (object instanceof z.ZodObject && empty instanceof z.ZodNull) fields[key] = object.nullable();
  }
  return schema.extend(fields).meta(output);
}

function contract(raw: Record<string, unknown>): AnyTool {
  const name = String(raw['name']);
  const evaluate = (method: string, input: unknown): unknown =>
    JSON.parse(execFileSync(rustServerBinary(), ['contracts', name, method], { encoding: 'utf8', input: JSON.stringify(input) }));
  const tokens = (inputs: unknown[]): ({ kind: string; value: string } | null)[] => {
    const found = evaluate('tokens', inputs) as ({ kind: string; value: string } | null)[];
    const whole = Array.isArray(found) && found.length === inputs.length && found.every((one) => one === null || (typeof one?.kind === 'string' && typeof one.value === 'string'));
    if (!whole) throw new Error(`${name} did not say for each of ${inputs.length} inputs which token it names: ${JSON.stringify(found)}`);
    return found;
  };
  for (const key of ['includes', 'platformCalls']) {
    if (Array.isArray(raw[key]) && !raw[key].length) delete raw[key];
  }
  const sensitive = raw['sensitive'] as Record<string, unknown> | false;
  const visitor = raw['visitor'];
  const input = raw['input'] as z.core.JSONSchema.JSONSchema;
  const output = raw['output'] as z.core.JSONSchema.JSONSchema;
  const tool = {
    ...raw,
    handler() { throw new Error(`${name} runs in madops-server`); },
    input: z.fromJSONSchema(input).meta(input),
    output: outputSchema(output),
    sensitive: sensitive && sensitive['conditional'] ? { ...sensitive, appliesTo: (input: unknown) => evaluate('sensitive', input) } : sensitive,
    spends: raw['spends'] ? { estimate() { throw new Error(`${name} needs the running wallet`); } } : false,
    performs: raw['performs'] ? (input: unknown) => evaluate('performs', input) : undefined,
    ingress: raw['ingress'] ? { verify() { throw new Error(`${name} verifies in madops-server`); } } : undefined,
    visitor: visitor ? { ...visitor, token: (input: unknown) => evaluate('token', input), tokens } : undefined,
  };
  return tool as unknown as AnyTool;
}

export function moduleTools(module: string): AnyTool[] {
  if (!contracts) {
    const text = execFileSync(rustServerBinary(), ['contracts'], { encoding: 'utf8', maxBuffer: 128 * 1024 * 1024 });
    const byModule = new Map<string, AnyTool[]>();
    for (const line of text.trim().split('\n')) {
      const entry = JSON.parse(line, schemaField) as { module: string; tool: Record<string, unknown> };
      const tools = byModule.get(entry.module) ?? [];
      const undo = entry.tool['undo'] as Record<string, unknown>;
      if (Array.isArray(undo['leaves']) && !undo['leaves'].length) delete undo['leaves'];
      for (const part of [entry.tool, undo, entry.tool['visitor'] as Record<string, unknown> | null]) {
        if (!part) continue;
        for (const [key, value] of Object.entries(part)) if (value === null) delete part[key];
      }
      tools.push(contract(entry.tool));
      byModule.set(entry.module, tools);
    }
    contracts = byModule;
  }
  return [...(contracts.get(module) ?? [])];
}

type Payload = Record<string, unknown>;
type Reply = { value?: unknown; error?: ToolError['body']; needs?: NeedsPerson; message?: string; code?: string; constraint?: string; detail?: string; failure?: number; recorded?: boolean };
type Verify = NonNullable<AnyTool['ingress']>['verify'];
type Work = Parameters<ToolContext['outside']>[0];
const current = new AsyncLocalStorage<Invocation>();
const failures = new WeakMap<Error, Reply>();

function thrown(error: unknown): Reply {
  if (error instanceof ToolError) return { error: error.body };
  if (error instanceof NeedsPerson) return { needs: error, message: error.message };
  return error instanceof Error ? failures.get(error) ?? { message: error.message } : { message: String(error) };
}

function unwrap(reply: Reply): unknown {
  if (reply.error) throw new ToolError(reply.error);
  const need = reply.needs;
  if (need) throw new NeedsPerson(need.kind, reply.message ?? '', need.count, need.cost, need.later);
  if (reply.message) {
    const error = Object.assign(new Error(reply.message), { code: reply.code, constraint: reply.constraint, detail: reply.detail });
    if (reply.failure !== undefined) failures.set(error, reply);
    throw error;
  }
  return reply.value;
}

function schema(definition: AnyTool['input'], name?: string) {
  return z.toJSONSchema(definition, {
    io: 'input', unrepresentable: 'any',
    override({ zodSchema, jsonSchema }) {
      if (zodSchema._zod.def.checks?.some((c) => c._zod.def.check === 'overwrite')) jsonSchema['trim'] = true;
      if (zodSchema._zod.def.type === 'pipe') {
        if (name === 'fixture.add') jsonSchema['transform'] = 'strip-nul';
        if (name === 'fixture.get') jsonSchema['transform'] = 'boolean-as-text';
      }
    },
  });
}

function definition(tool: AnyTool) {
  const ref = tool.visitor?.token({ token: 'token', ref: 'ref' });
  return {
    ...tool, input: schema(tool.input, tool.name), output: schema(tool.output),
    ...(ref ? { token: ref } : {}),
    estimate: tool.spends ? tool.spends.estimate(tool.examples[0] ?? {}) : null,
    performs: tool.performs !== undefined,
  };
}

function rows(value: unknown) {
  const { rows, dates, rowCount } = value as { rows: Payload[]; dates: string[]; rowCount: number };
  for (const row of rows) {
    for (const key of dates) if (typeof row[key] === 'string') row[key] = new Date(row[key]);
    for (const [key, field] of Object.entries(row)) {
      if (field && typeof field === 'object' && 'type' in field && field.type === 'Buffer' && 'data' in field && Array.isArray(field.data)) row[key] = Buffer.from(field.data);
    }
  }
  return { rows, rowCount };
}

class Invocation {
  private changes: unknown[] = [];
  private pending: { action: Payload; done: (reply: Reply) => void }[] = [];
  private sent: typeof this.pending = [];
  private result: Reply | undefined;
  private ready = Promise.withResolvers<void>();
  private recorded = false;
  private db: ClientBase | null = null;
  snapshot = AsyncLocalStorage.snapshot();
  outside?: Work;

  async ask(action: Payload): Promise<unknown> {
    if (this.result) throw new Error('This tool call has ended.');
    this.snapshot = AsyncLocalStorage.snapshot();
    const reply = await new Promise<Reply>((done) => {
      this.pending.push({ action, done });
      this.ready.resolve();
    });
    if (reply.recorded) this.recorded = true;
    return unwrap(reply);
  }

  async next(replies: Reply[] = []) {
    this.sent.forEach(({ done }, i) => done(replies[i] ?? { message: 'Missing fixture result' }));
    await this.ready.promise;
    this.ready = Promise.withResolvers<void>();
    this.sent = this.pending.splice(0);
    return { actions: this.sent.map(({ action }) => action), changes: this.changes.splice(0), result: this.result };
  }

  async run(work: () => Promise<unknown>) {
    try {
      this.result = { value: await current.run(this, work) };
    } catch (error) {
      this.result = thrown(error);
    }
    this.ready.resolve();
  }

  original(name: string, input: unknown, context: ToolContext) {
    const { tenant, approved, visibility, db } = context;
    const anotherClient = db !== null && db !== this.db && !(this.db && Object.prototype.isPrototypeOf.call(this.db, db));
    return this.ask({ method: 'original', name, input, tenant, approved, visibility, anotherClient });
  }

  caller(): ToolCaller {
    return { call: async (name, input, options) => await this.ask({ method: 'call', name, input, options }) as CallResult };
  }

  context(given: Payload, now: () => number): ToolContext {
    const change = (method: string, value?: unknown) => {
      this.changes.push({ method, value });
      if (method !== 'keep' && method !== 'needed') this.recorded = true;
    };
    this.db = given['db'] ? {
      query: async (query: string | { text: string; values?: unknown[] }, values?: unknown[]) => {
        const { text: sql, values: params } = typeof query === 'string' ? { text: query, values } : query;
        const bound = params?.map((value) => value instanceof Uint8Array ? '\\x' + Buffer.from(value).toString('hex') : value);
        return rows(await this.ask({ method: 'query', sql, params: bound }));
      },
    } as unknown as ClientBase : null;
    const recorded = () => this.recorded;
    const activity: ToolContext['activity'] = {
      get recorded() { return recorded(); },
      entryId: String(given['entryId']),
      change: (line) => change('change', line),
      event: (event) => change('event', event),
      undoOf: (entry) => change('undoOf', entry),
      needed: (right) => change('needed', right),
      keep: () => change('keep'),
      standing: (line, entryId, events) => change('standing', { line, entryId, events }),
    };
    return {
      ...given, now, activity, db: this.db, tools: this.caller(),
      costs: (cost: unknown) => this.ask({ method: 'costs', cost }),
      outside: (work: Work, options: unknown) => {
        this.outside = work;
        return this.ask({ method: 'outside', options });
      },
    } as unknown as ToolContext;
  }
}

function queries(port: number) {
  const { port1, port2 } = new MessageChannel();
  const ready = new Int32Array(new SharedArrayBuffer(4));
  const worker = new Worker(new URL('./rust-query.ts', import.meta.url), {
    workerData: { channel: port2, port, ready },
    transferList: [port2],
  });
  let closed = false;
  return {
    query(method: 'accepts' | 'estimate', tool: string, input: unknown): unknown {
      if (closed) throw new Error('The Rust contract reader is closed');
      Atomics.store(ready, 0, 0);
      port1.postMessage({ method, body: JSON.stringify({ tool, input }) });
      while (Atomics.load(ready, 0) === 0) {
        if (Atomics.wait(ready, 0, 0, 10_000) === 'timed-out') {
          closed = true;
          throw new Error(`Rust ${method} timed out for ${tool}`);
        }
      }
      const reply = receiveMessageOnPort(port1)?.message as { result?: string; error?: string } | undefined;
      if (reply?.result === undefined) throw new Error(reply?.error ?? `No Rust ${method} response for ${tool}`);
      return JSON.parse(reply.result);
    },
    async close() {
      closed = true;
      port1.close();
      await worker.terminate();
    },
  };
}

export class RustTools {
  private queries?: ReturnType<typeof queries>;

  async close() {
    await this.queries?.close();
  }

  private defaults = new Map<string, AnyTool>();
  private pending = new Map<string, Invocation>();
  private seam: RustSeam;
  private now: () => number;
  constructor(seam: RustSeam, now: () => number) {
    this.seam = seam;
    this.now = now;
  }

  original(tool: AnyTool): AnyTool {
    const { name, ingress } = tool;
    if (this.defaults.has(name)) return tool;
    const verify: Verify = (input, request) => {
      const active = current.getStore();
      if (active) return active.ask({ method: 'verify', name, input, request }) as ReturnType<Verify>;
      if (!ingress) throw new Error(`${name} has no verifier`);
      return ingress.verify(input, request);
    };
    const query = (method: 'accepts' | 'estimate', input: unknown) =>
      (this.queries ??= queries(this.seam.server().port)).query(method, name, input);
    const proxy: AnyTool = {
      ...tool,
      input: tool.input.refine((input) => query('accepts', input) === true).meta(tool.input.meta() ?? {}),
      ...(ingress ? { ingress: { ...ingress, verify } } : {}),
      spends: tool.spends && {
        estimate: (input) => query('estimate', input) as ReturnType<Exclude<AnyTool['spends'], false>['estimate']>,
      },
      handler: (input, context) => {
        const active = current.getStore();
        return active ? active.original(name, input, context) as ReturnType<AnyTool['handler']> : tool.handler(input, context);
      },
    };
    this.defaults.set(name, { ...proxy });
    return proxy;
  }

  register(raw: AnyTool[], registry: Registry, runtime: Registry) {
    const tools = new Map(raw.map((tool) => [tool.name, tool]));
    const aliases = new Map(registry.tools.map((tool) => [Reflect.get(tool, 'handler'), tool.name]));
    const definitions: unknown[] = [];
    for (const runtimeTool of runtime.tools) {
      const { name } = runtimeTool;
      const base = this.defaults.get(name);
      const resolved = runtime.get(name) ?? runtimeTool;
      const tool = resolved !== runtimeTool || (!base && runtime !== registry) ? resolved : tools.get(name) ?? runtimeTool;
      tools.set(name, tool);
      if (base) {
        const handler = tool.handler !== base.handler;
        const verify = tool.ingress?.verify !== base.ingress?.verify;
        const patch: Payload = {};
        for (const key of ['principals', 'permission', 'includes', 'calls', 'sensitive', 'operatorOwn'] as const) {
          if (tool[key] !== base[key]) patch[key] = tool[key] ?? null;
        }
        if (tool.input !== base.input) patch['input'] = schema(tool.input);
        if (tool.output !== base.output) patch['output'] = schema(tool.output);
        if (handler || verify || Object.keys(patch).length) definitions.push({ name, handler, verify, ...patch });
      } else {
        const alias = aliases.get(Reflect.get(tool, 'handler'));
        definitions.push(alias && alias !== name
          ? { name, alias, permission: tool.permission, principals: tool.principals, operatorOwn: tool.operatorOwn }
          : { name, definition: definition(tool), handler: true, verify: Boolean(tool.ingress) });
      }
    }
    this.seam.bridge('fixtures/definitions', () => ({ definitions, standalone: !this.defaults.size }));
    this.seam.bridge('fixtures/invoke', async (body) => {
      const id = String(body['id']);
      const name = String(body['name']);
      const tool = tools.get(name);
      if (!tool) throw new Error(`No fixture named ${name}`);
      const parent = this.pending.get(String(body['parent']));
      const call = new Invocation();
      this.pending.set(id, call);
      const work = async () => {
        if (body['method'] === 'outside') {
          if (!parent?.outside) throw new Error('Missing outside work');
          return parent.outside(call.caller());
        }
        if (body['method'] === 'verify') {
          if (!tool.ingress) throw new Error(`${name} has no verifier`);
          return tool.ingress.verify(body['input'] as never, body['request'] as Parameters<Verify>[1]);
        }
        return tool.handler(body['input'] as never, call.context(body['context'] as Payload, this.now));
      };
      if (parent) void parent.snapshot(() => call.run(work));
      else void call.run(work);
      return this.next(id, call);
    });
    this.seam.bridge('fixtures/resume', async ({ id, replies }) => {
      const call = this.pending.get(String(id));
      if (!call) throw new Error('This fixture call has ended.');
      return this.next(String(id), call, replies as Reply[]);
    });
  }

  private async next(id: string, call: Invocation, replies?: Reply[]) {
    const step = await call.next(replies);
    if (step.result) this.pending.delete(id);
    return step;
  }
}
