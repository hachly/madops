// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { TenantContext } from '@mados/shared';
import { runCli } from '@mados/cli';
import { SAID_ONCE, VISITOR_SESSION_HEADER, cliManifest, httpStatus, mcpName, uuidv7, type CliManifest, type ErrorCode, type Registry, type Runtime, type Surface, type ToolErrorBody } from '@mados/tools';
import type { ClientFetch, GeneratedClientModule, GeneratedOperation } from './client.ts';

export type DriverSurface = 'rest' | 'mcp' | 'cli';

export type Outcome =
  | { ok: true; data: unknown; operation: GeneratedOperation | null }
  | { ok: false; status: number; error: ToolErrorBody };

export interface DriverCallOptions {
  operationId?: string;
  approvalId?: string;
  loseFirstReply?: boolean;
}

export interface Driver {
  readonly surface: DriverSurface | 'internal';
  call(tool: string, input: unknown, options?: DriverCallOptions): Promise<Outcome>;
}

export interface DriverContext {
  registry: Registry;
  client: GeneratedClientModule;
  fetch: ClientFetch;
  host: string;
  token: () => Promise<string | null>;
  subAccountId: string | null;
  resolve?: () => Promise<{ host: string; token: () => Promise<string | null> }>;
}

async function current(ctx: DriverContext): Promise<DriverContext> {
  return ctx.resolve ? { ...ctx, ...(await ctx.resolve()) } : ctx;
}

const visitorSessions = new WeakMap<ClientFetch, Map<string, string>>();

function withVisitorSession(ctx: DriverContext): ClientFetch {
  let byHost = visitorSessions.get(ctx.fetch);
  if (!byHost) {
    byHost = new Map();
    visitorSessions.set(ctx.fetch, byHost);
  }
  const sessions = byHost;
  return async (url, init) => {
    const signedIn = Object.keys(init.headers).some((name) => name.toLowerCase() === 'authorization');
    if (signedIn) return ctx.fetch(url, init);
    const held = sessions.get(ctx.host);
    const response = await ctx.fetch(url, held === undefined ? init : { ...init, headers: { ...init.headers, [VISITOR_SESSION_HEADER]: held } });
    const given = response.headers.get(VISITOR_SESSION_HEADER);
    if (given !== null && held === undefined) sessions.set(ctx.host, given);
    return response;
  };
}

function losing(fetch: ClientFetch): ClientFetch {
  let lost = false;
  return async (url, init) => {
    const response = await fetch(url, init);
    if (!lost) {
      lost = true;
      throw new TypeError('fetch failed: connection reset (lost on purpose by the harness)');
    }
    return response;
  };
}

function isErrorCode(code: string): code is ErrorCode {
  try {
    return typeof httpStatus(code as ErrorCode) === 'number';
  } catch {
    return false;
  }
}

function statusOf(error: ToolErrorBody | { code: string }): number {
  return isErrorCode(error.code) ? httpStatus(error.code) : 0;
}

function toolClient(ctx: DriverContext, fetch: ClientFetch, withSubAccount: boolean) {
  return ctx.client.createToolClient({
    baseUrl: `https://${ctx.host}`,
    fetch,
    headers: async () => {
      const token = await ctx.token();
      return token === null ? {} : { authorization: `Bearer ${token}` };
    },
    subAccountId: withSubAccount ? ctx.subAccountId : null,
    retryDelay: () => 0,
  });
}

export function restDriver(base: DriverContext): Driver {
  return {
    surface: 'rest',
    async call(tool, input, options = {}) {
      const ctx = await current(base);
      const transport = withVisitorSession(ctx);
      const client = toolClient(ctx, options.loseFirstReply ? losing(transport) : transport, true);
      try {
        const result = await client.callByName(tool, input, {
          ...(options.operationId === undefined ? {} : { operationId: options.operationId }),
          ...(options.approvalId === undefined ? {} : { approvalId: options.approvalId }),
        });
        return { ok: true, data: result.data, operation: result.operation };
      } catch (error) {
        if (error instanceof ctx.client.ToolCallError) return { ok: false, status: error.status, error: error.error };
        throw error;
      }
    },
  };
}

const manifests = new WeakMap<Registry, CliManifest>();

export function primeCli(registry: Registry, manifest?: CliManifest): void {
  manifests.set(registry, manifest ?? cliManifest(registry));
}

export function manifestOf(registry: Registry): CliManifest {
  const made = manifests.get(registry);
  if (made) return made;
  const manifest = cliManifest(registry);
  manifests.set(registry, manifest);
  return manifest;
}

export function cliDriver(base: DriverContext): Driver {
  return {
    surface: 'cli',
    async call(tool, input, options = {}) {
      const ctx = await current(base);
      const transport = withVisitorSession(ctx);
      const client = toolClient(ctx, options.loseFirstReply ? losing(transport) : transport, false);
      const argv = [...tool.split('.'), '--input', JSON.stringify(input ?? {}), '--json'];
      if (options.operationId !== undefined) argv.push('--operation-id', options.operationId);
      if (options.approvalId !== undefined) argv.push('--approval-id', options.approvalId);
      if (ctx.subAccountId !== null) argv.push('--sub-account', ctx.subAccountId);
      const out: string[] = [];
      const err: string[] = [];
      const code = await runCli(argv, {
        manifest: manifestOf(base.registry),
        call: (name, callInput, callOptions) => client.callByName(name, callInput, callOptions),
        io: { stdout: (text) => out.push(text), stderr: (text) => err.push(text) },
      });
      if (code === 0) return { ok: true, data: JSON.parse(out.join('\n')) as unknown, operation: null };
      if (code === 1) {
        const body = (JSON.parse(err.join('\n')) as { error: ToolErrorBody }).error;
        return { ok: false, status: statusOf(body), error: body };
      }
      return { ok: false, status: 400, error: { code: 'invalid_input', message: err.join('\n') } };
    },
  };
}

interface McpBody {
  result?: {
    isError?: boolean;
    structuredContent?: Record<string, unknown>;
    content?: { type: string; text: string }[];
    _meta?: { operation?: GeneratedOperation };
  };
  error?: { code: number | string; message: string };
}

interface Schema {
  safeParse(value: unknown): { success: boolean };
  _zod: { def: { type: string } & Record<string, unknown> };
}

const isSchema = (value: unknown): value is Schema => value !== null && typeof value === 'object' && '_zod' in value && typeof (value as { safeParse?: unknown }).safeParse === 'function';
const isPlain = (value: unknown): value is Record<string, unknown> => value !== null && typeof value === 'object' && !Array.isArray(value) && Object.getPrototypeOf(value) === Object.prototype;
const WRAPPERS = new Set(['optional', 'default', 'prefault', 'readonly', 'catch', 'nonoptional']);

function missingIsNull(schema: unknown, depth = 0): boolean {
  if (!isSchema(schema) || depth > 20) return false;
  const def = schema._zod.def;
  if (def.type === 'nullable' || def.type === 'null') return true;
  if (WRAPPERS.has(def.type)) return missingIsNull(def['innerType'], depth + 1);
  if (def.type === 'lazy') return missingIsNull((def['getter'] as () => unknown)(), depth + 1);
  if (def.type === 'pipe') return missingIsNull(def['out'], depth + 1);
  if (def.type === 'union') return (def['options'] as unknown[]).some((option) => missingIsNull(option, depth + 1));
  return false;
}

function anyValue(schema: unknown): boolean {
  if (!isSchema(schema)) return false;
  const type = schema._zod.def.type;
  return type === 'unknown' || type === 'any';
}

function emptyFor(schema: unknown, depth = 0, optional = false): unknown {
  if (!isSchema(schema) || depth > 20) return undefined;
  const def = schema._zod.def;
  if (def.type === 'optional') return emptyFor(def['innerType'], depth + 1, true);
  if (WRAPPERS.has(def.type)) return emptyFor(def['innerType'], depth + 1, optional);
  if (def.type === 'lazy') return emptyFor((def['getter'] as () => unknown)(), depth + 1, optional);
  if (def.type === 'pipe') return emptyFor(def['out'], depth + 1, optional);
  if (def.type === 'array') return [];
  if (optional) return undefined;
  if (def.type === 'record') return {};
  if (def.type === 'object') return withNulls(schema, {}, depth + 1);
  return undefined;
}

function exhaustiveKeys(def: Record<string, unknown>): string[] {
  const key = def['keyType'];
  if (def['partial'] === true || key === null || typeof key !== 'object' || !('_zod' in key)) return [];
  const values = (key as { _zod: { values?: Iterable<unknown> } })._zod.values;
  return values === undefined ? [] : [...values].flatMap((v) => (typeof v === 'string' ? [v] : typeof v === 'number' ? [String(v)] : []));
}

function withNulls(schema: unknown, value: unknown, depth = 0): unknown {
  if (!isSchema(schema) || depth > 60 || value === null || value === undefined) return value;
  const def = schema._zod.def;
  if (def.type === 'nullable' || WRAPPERS.has(def.type)) return withNulls(def['innerType'], value, depth + 1);
  if (def.type === 'lazy') return withNulls((def['getter'] as () => unknown)(), value, depth + 1);
  if (def.type === 'pipe') return withNulls(def['out'], value, depth + 1);
  if (def.type === 'object' && isPlain(value)) {
    const out: Record<string, unknown> = { ...value };
    const shape = def['shape'] as Record<string, unknown>;
    if (isSchema(def['catchall'])) {
      for (const [key, item] of Object.entries(out)) {
        if (!Object.hasOwn(shape, key)) out[key] = withNulls(def['catchall'], item, depth + 1);
      }
    }
    for (const [key, field] of Object.entries(shape)) {
      if (out[key] === undefined) {
        const empty = emptyFor(field);
        if (empty !== undefined) out[key] = empty;
        else if (missingIsNull(field) || anyValue(field)) out[key] = null;
      } else out[key] = withNulls(field, out[key], depth + 1);
    }
    for (const [single, many] of SAID_ONCE) {
      const listed = out[many];
      const primary: unknown = Array.isArray(listed) ? (listed as unknown[]).find((entry) => isPlain(entry) && entry['primary'] === true) : undefined;
      if (single in shape && (out[single] === undefined || out[single] === null) && isPlain(primary)) out[single] = primary['value'];
    }
    return out;
  }
  if (def.type === 'array' && Array.isArray(value)) return value.map((item) => withNulls(def['element'], item, depth + 1));
  if (def.type === 'record' && isPlain(value)) {
    const out: Record<string, unknown> = Object.fromEntries(Object.entries(value).map(([key, item]) => [key, withNulls(def['valueType'], item, depth + 1)]));
    for (const key of exhaustiveKeys(def)) {
      if (out[key] !== undefined) continue;
      const empty = emptyFor(def['valueType']);
      if (empty !== undefined) out[key] = empty;
      else if (missingIsNull(def['valueType'])) out[key] = null;
    }
    return out;
  }
  if (def.type === 'intersection') return withNulls(def['right'], withNulls(def['left'], value, depth + 1), depth + 1);
  if (def.type === 'union') {
    for (const option of def['options'] as unknown[]) {
      const filled = withNulls(option, value, depth + 1);
      if (isSchema(option) && option.safeParse(filled).success) return filled;
    }
  }
  return value;
}

export function mcpDriver(ctx: DriverContext): Driver {
  let rpcId = 0;
  async function send(params: Record<string, unknown>): Promise<{ status: number; body: McpBody }> {
    const token = await ctx.token();
    const headers: Record<string, string> = { 'content-type': 'application/json', accept: 'application/json' };
    if (token !== null) headers['authorization'] = `Bearer ${token}`;
    const response = await ctx.fetch(`https://${ctx.host}/mcp`, {
      method: 'POST',
      headers,
      body: JSON.stringify({ jsonrpc: '2.0', id: ++rpcId, method: 'tools/call', params }),
    });
    return { status: response.status, body: (await response.json()) as McpBody };
  }
  return {
    surface: 'mcp',
    async call(tool, input, options = {}) {
      const definition = ctx.registry.get(tool);
      const route = ctx.client.ROUTES[tool];
      const ids = {
        ...(options.operationId === undefined ? {} : { operation_id: options.operationId }),
        ...(options.approvalId === undefined ? {} : { approval_id: options.approvalId }),
      };
      const { sub_account: place, ...fields } = isPlain(input) ? input : {};
      const args = {
        action: tool,
        input: place === undefined ? input ?? {} : fields,
        ...(place === undefined ? {} : { sub_account: place }),
        ...ids,
      };
      const params =
        (route?.core ?? definition?.mcp?.core) === true
          ? { name: mcpName(tool), arguments: { ...((input ?? {}) as Record<string, unknown>), ...ids } }
          : { name: (route?.changes ?? (definition !== undefined && definition.actionClass !== 'read')) ? 'actions_run_write' : 'actions_run_read', arguments: args };
      if (options.loseFirstReply) await send(params);
      const { status, body } = await send(params);
      if (status !== 200) {
        const error = (body as { error?: ToolErrorBody }).error ?? { code: 'internal', message: `HTTP ${status}` };
        return { ok: false, status, error };
      }
      if (body.error) return { ok: false, status: 400, error: { code: 'invalid_input', message: body.error.message } };
      const result = body.result ?? {};
      if (result.isError === true) {
        const error = (result.structuredContent?.['error'] ?? { code: 'internal', message: 'No error body.' }) as ToolErrorBody;
        return { ok: false, status: statusOf(error), error };
      }
      const { sub_account: _place, ...data } = result.structuredContent ?? {};
      const shape = definition === undefined ? {} : (definition.output.shape as Record<string, unknown>);
      const answer = 'sub_account' in shape || _place === undefined ? (result.structuredContent ?? {}) : data;
      return { ok: true, data: definition === undefined ? answer : withNulls(definition.output, answer), operation: result._meta?.operation ?? null };
    },
  };
}

export function internalDriver(ctx: { registry: Registry; client?: GeneratedClientModule; runtime: Runtime; tenant: () => Promise<TenantContext>; surface: Surface }): Driver {
  return {
    surface: 'internal',
    async call(tool, input, options = {}) {
      const write = ctx.client?.ROUTES[tool]?.changes ?? ((ctx.registry.get(tool)?.actionClass ?? 'read') !== 'read');
      const operationId = options.operationId ?? (write ? uuidv7() : undefined);
      const run = async () =>
        ctx.runtime.run(tool, input ?? {}, {
          tenant: await ctx.tenant(),
          surface: ctx.surface,
          ...(operationId === undefined ? {} : { operationId }),
          ...(options.approvalId === undefined ? {} : { approvalId: options.approvalId }),
        });
      if (options.loseFirstReply) await run();
      const result = await run();
      if (result.ok) return { ok: true, data: result.data, operation: result.operation ?? null };
      return { ok: false, status: statusOf(result.error), error: result.error };
    },
  };
}
