// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: MIT

import { readFileSync } from 'node:fs';
import { setTimeout } from 'node:timers/promises';
import { fill, type Scope } from './iml.ts';

type Json = Record<string, unknown>;

interface ErrorRule {
  message: string;
  [status: string]: string | { message: string };
}

interface Request {
  url: string;
  method: string;
  headers?: Json;
  qs?: Json;
  body?: unknown;
  type?: string;
  baseUrl?: string;
  followRedirects?: boolean;
  condition?: unknown;
  output?: unknown;
  log?: { sanitize?: string[] };
  pagination?: { condition: string; qs: Json };
  response?: {
    valid?: { condition: string; message: string };
    error?: ErrorRule;
    output?: unknown;
    iterate?: string;
    limit?: unknown;
    data?: Json;
    metadata?: Json;
  };
}

export interface Field {
  name: string;
  type: string;
  label: string;
  required?: boolean;
  spec?: Field[] | { type: string };
  validate?: { pattern?: string };
}

interface Component {
  codeFiles: Record<string, string | null>;
  webhook?: string;
  moduleType?: string;
}

interface AppFile {
  generalCodeFiles: Record<string, string | null>;
  components: Record<'connection' | 'webhook' | 'module' | 'rpc', Record<string, Component>>;
}

const ROOT = new URL('../', import.meta.url);
const read = (path: string): unknown => JSON.parse(readFileSync(new URL(path, ROOT), 'utf8'));

export const app = read('makecomapp.json') as AppFile;
const base = read(app.generalCodeFiles['base'] ?? '') as Partial<Request>;

export function code(kind: keyof AppFile['components'], name: string, type: string): unknown {
  const path = app.components[kind][name]?.codeFiles[type];
  if (!path) throw new Error(`${kind} ${name} has no ${type}`);
  return read(path);
}

export interface Sent {
  method: string;
  url: string;
  headers: Record<string, string>;
}

export class Make {
  readonly log: string[] = [];
  readonly sent: Sent[] = [];
  private readonly address: string;
  private readonly server: string;

  constructor(address: string, server: string) {
    this.address = address;
    this.server = server;
  }

  async connect(parameters: Json): Promise<Json> {
    for (const field of code('connection', 'madops', 'params') as Field[]) {
      const given = parameters[field.name];
      if (field.required && !given) throw new Error(`${field.label} is required`);
      if (given && field.validate?.pattern && !new RegExp(field.validate.pattern).test(given as string)) throw new Error(`${field.label} is not valid`);
    }
    const request = code('connection', 'madops', 'communication') as Request;
    const { scope } = await this.send(request, { parameters });
    return { ...parameters, ...(fill(request.response?.data ?? {}, scope) as Json), label: fill(request.response?.metadata?.['value'], scope) };
  }

  async run(kind: 'module' | 'rpc', name: string, connection: Json, parameters: Json, pageSize?: number): Promise<unknown[]> {
    const request = code(kind, name, 'communication') as Request;
    return this.bundles(pageSize ? { ...request, qs: { ...request.qs, limit: pageSize } } : request, { connection, parameters });
  }

  async attach(name: string, connection: Json, parameters: Json, url: string): Promise<Json> {
    const request = this.inherit(code('webhook', name, 'attach') as Request);
    const { scope } = await this.send(request, { connection, parameters, webhook: { url } });
    return { url, ...(fill(request.response?.data ?? {}, scope) as Json) };
  }

  async detach(name: string, connection: Json, webhook: Json): Promise<void> {
    await this.send(this.inherit(code('webhook', name, 'detach') as Request), { connection, webhook });
  }

  receive(name: string, body: unknown): unknown[] {
    const hook = code('webhook', name, 'communication') as Request;
    return fill(hook.condition, { body }) ? [fill(hook.output, { body })] : [];
  }

  private inherit(request: Request): Request {
    return {
      ...base,
      ...request,
      headers: { ...base.headers, ...request.headers },
      response: { ...base.response, ...request.response },
      log: { sanitize: request.log?.sanitize ?? base.log?.sanitize ?? [] },
    };
  }

  private async bundles(own: Request, scope: Scope): Promise<unknown[]> {
    const request = this.inherit(own);
    const { response = {}, pagination } = request;
    const limit = Number(fill(response.limit, scope) ?? Infinity);
    const found: unknown[] = [];
    let qs = request.qs ?? {};
    for (;;) {
      const answer = await this.send({ ...request, qs }, scope);
      if (!response.iterate) return [fill(response.output, answer.scope)];
      for (const item of (fill(response.iterate, answer.scope) ?? []) as unknown[]) {
        if (found.length >= limit) return found;
        found.push(fill(response.output, { ...answer.scope, item }));
      }
      if (!pagination || found.length >= limit || !fill(pagination.condition, answer.scope)) return found;
      qs = { ...request.qs, ...(fill(pagination.qs, answer.scope) as Json) };
    }
  }

  private async send(request: Request, scope: Scope): Promise<{ scope: Scope }> {
    const path = fill(request.url, scope) as string;
    const url = new URL(path.startsWith('/') ? `${fill(request.baseUrl, scope) as string}${path}` : path);
    for (const [key, value] of Object.entries(fill(request.qs ?? {}, scope) as Json)) {
      for (const one of Array.isArray(value) ? (value as unknown[]) : [value]) if (one !== undefined && one !== null) url.searchParams.append(key, `${one as string}`);
    }
    const headers: Record<string, string> = {};
    for (const [key, value] of Object.entries(fill(request.headers ?? {}, scope) as Json)) if (value !== undefined) headers[key.toLowerCase()] = `${value as string}`;
    const method = fill(request.method, scope) as string;
    let body = method === 'GET' ? undefined : fill(request.body, scope);
    if (body !== undefined && request.type !== 'text') {
      body = JSON.stringify(body);
      headers['content-type'] = 'application/json';
    }
    this.sent.push({ method, url: url.href, headers });
    if (url.origin !== this.address) throw new Error(`The app called ${url.origin}, not the address of its connection`);
    const answer = await fetch(`${this.server}${url.pathname}${url.search}`, {
      method,
      headers,
      redirect: request.followRedirects === false ? 'manual' : 'follow',
      ...(body === undefined ? {} : { body: body as string }),
    });
    if (answer.status === 429) {
      await setTimeout(10_000);
      return this.send(request, scope);
    }
    const text = await answer.text();
    const isJson = answer.headers.get('content-type')?.includes('json') ?? false;
    const full: Scope = { ...scope, body: isJson ? (JSON.parse(text) as unknown) : text, headers: Object.fromEntries(answer.headers), statusCode: answer.status };
    this.write(request.log?.sanitize ?? [], { request: { method, url: url.href, headers: { ...headers }, body: body === undefined ? undefined : (JSON.parse(body as string) as unknown) }, response: structuredClone({ headers: full['headers'], statusCode: full['statusCode'], body: full['body'] }) });
    const { error, valid } = request.response ?? {};
    if (answer.status >= 400) {
      const rule = error?.[String(answer.status)];
      const message = fill(typeof rule === 'object' ? rule.message : error?.message, full) as string;
      this.log.push(message);
      throw new Error(message);
    }
    if (valid && !fill(valid.condition, full)) throw new Error(valid.message);
    return { scope: full };
  }

  private write(sanitize: string[], entry: Json): void {
    for (const path of sanitize) {
      const keys = path.split('.');
      const last = keys.pop() ?? '';
      let at: unknown = entry;
      for (const key of keys) at = at !== null && typeof at === 'object' ? (at as Json)[key] : undefined;
      if (at !== null && typeof at === 'object' && last in at) (at as Json)[last] = '-- removed --';
    }
    this.log.push(JSON.stringify(entry));
  }
}
