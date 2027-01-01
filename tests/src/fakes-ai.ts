// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { newId } from '@mados/shared';
import type { FakeHttp } from './fakes-http.ts';

export const TOO_LONG_REASON = 'The input token count (1250000) exceeds the maximum number of tokens allowed (1048576).';

export class FakeAiError extends Error {
  readonly code: 'unavailable' | 'timeout' | 'invalid_key' | 'rejected' | 'too_long';
  constructor(code: FakeAiError['code'], message: string) {
    super(message);
    this.name = 'FakeAiError';
    this.code = code;
  }
}

export const FAKE_MODEL_PROVIDER = 'fake-model';
export const MODEL_REGIONS = ['us-central1', 'europe-west4', 'europe-west1', 'global'] as const;
export const EU_REGIONS = ['europe-west4', 'europe-west1'] as const;
export const OWN_MODEL_PROVIDERS = ['openai', 'anthropic'] as const;
export const BAD_KEY_REASON = 'Incorrect API key provided.';
export const LIMITED_KEY_REASON = 'You have insufficient permissions for this operation. Missing scopes: model.request.';
export const REVOKED_KEY_REASON = 'This API key has been revoked.';

export interface TokenUsage {
  input: number;
  output: number;
  cached?: number;
}

export interface ModelMessage {
  role: 'system' | 'user' | 'assistant' | 'tool';
  content: string;
  files?: readonly ModelFile[];
}

export interface ModelToolSpec {
  name: string;
  description?: string;
  inputSchema?: unknown;
}

export interface ModelFile {
  name?: string;
  contentType: string;
  contentBase64: string;
}

export const THINKING_LEVELS = ['minimal', 'low', 'medium', 'high'] as const;
export type ThinkingLevel = (typeof THINKING_LEVELS)[number];

export type ModelKind = 'text' | 'image' | 'transcribe' | 'speech' | 'embed' | 'video';

export const EMBED_DIMENSIONS = 256;

export function fakeEmbedding(text: string): number[] {
  const vector = new Array<number>(EMBED_DIMENSIONS).fill(0);
  for (const raw of text.toLowerCase().match(/[\p{L}\p{N}]+/gu) ?? []) {
    const word = raw.length > 3 && raw.endsWith('s') ? raw.slice(0, -1) : raw;
    let hash = 2166136261;
    for (let i = 0; i < word.length; i++) hash = Math.imul(hash ^ word.charCodeAt(i), 16777619) >>> 0;
    vector[hash % EMBED_DIMENSIONS] = (vector[hash % EMBED_DIMENSIONS] ?? 0) + 1;
  }
  const length = Math.hypot(...vector) || 1;
  return vector.map((v) => v / length);
}

export interface ModelRequest {
  requestId: string;
  kind?: ModelKind;
  model: string;
  region: string;
  messages: readonly ModelMessage[];
  tools?: readonly ModelToolSpec[];
  files?: readonly ModelFile[];
  apiKey?: string;
  subAccountId?: string;
  seconds?: number;
  responseSchema?: Record<string, unknown>;
  signal?: AbortSignal;
  thinking?: ThinkingLevel;
  words?: boolean;
}

export type ModelReply =
  | { kind: 'text'; text: string; usage: TokenUsage }
  | { kind: 'tool-calls'; calls: { id: string; tool: string; input: unknown }[]; usage: TokenUsage }
  | { kind: 'image'; image: ModelFile; usage: TokenUsage }
  | { kind: 'transcript'; text: string; seconds: number; usage: TokenUsage; words?: { text: string; start: number; end: number }[] }
  | { kind: 'speech'; audio: ModelFile; seconds: number; usage: TokenUsage }
  | { kind: 'video'; video: ModelFile; seconds: number; usage: TokenUsage }
  | { kind: 'embedding'; vectors: number[][]; usage: TokenUsage };

export interface ModelPort {
  readonly provider: string;
  readonly regions: readonly string[];
  generate(request: ModelRequest): Promise<ModelReply>;
  checkKey(apiKey: string): Promise<{ ok: true } | { ok: false; reason: string }>;
  listModels(apiKey: string): Promise<{ ok: true; models: unknown } | { ok: false; reason: string }>;
}

export type ModelAnswer =
  | { text: string; usage?: Partial<TokenUsage>; wait?: Promise<unknown>; for?: string }
  | { tool: string; input: unknown; usage?: Partial<TokenUsage>; wait?: Promise<unknown>; for?: string }
  | { tools: readonly { tool: string; input: unknown }[]; usage?: Partial<TokenUsage>; for?: string }
  | { image: string; usage?: Partial<TokenUsage> }
  | { transcript: string; seconds?: number }
  | { fail: true; kind?: ModelKind; for?: string }
  | { timeout: true; kind?: ModelKind }
  | { tooLong: true; kind?: ModelKind };

export interface ModelCall {
  at: string;
  requestId: string;
  provider: string;
  kind: ModelKind;
  model: string;
  region: string;
  prompt: string;
  messages: readonly ModelMessage[];
  key: 'platform' | 'own';
  apiKey: string | null;
  tools: string[];
  specs: readonly ModelToolSpec[];
  schema: Record<string, unknown> | null;
  files: number;
  subAccountId: string | null;
  thinking: ThinkingLevel | null;
  result: 'answered' | 'unavailable' | 'timeout' | 'invalid_key' | 'too_long';
  usage: TokenUsage | null;
}

export interface FakeModel {
  readonly calls: ModelCall[];
  answer(answers: readonly ModelAnswer[]): void;
  script(answers: readonly ModelAnswer[]): void;
  pending(): number;
  outage(regions: readonly string[] | 'all'): void;
  restore(): void;
  failNext(n?: number): void;
  ownKey(provider: string): string;
  revokeKey(apiKey: string): void;
  limitKey(apiKey: string, refused: ModelKind | null): void;
  readonly provider: ModelPort;
  ownProviders(): Record<string, ModelPort>;
  reset(): void;
}

const created = (day: string): number => Date.parse(`${day}T00:00:00Z`) / 1_000;
const claude = (id: string, name: string, day: string) => ({
  type: 'model',
  id,
  display_name: name,
  created_at: `${day}T00:00:00Z`,
  capabilities: { effort: { supported: true, low: { supported: true }, medium: { supported: true }, high: { supported: true } }, structured_outputs: { supported: true } },
});

export const OWN_MODEL_LISTS: Readonly<Record<string, { data: Record<string, unknown>[] }>> = {
  openai: {
    data: [
      { id: 'gpt-6.1-terra', object: 'model', created: created('2026-11-04'), owned_by: 'openai' },
      { id: 'gpt-6.3-astra', object: 'model', created: created('2026-12-09'), owned_by: 'openai' },
      { id: 'gpt-4.1', object: 'model', created: created('2025-04-10'), owned_by: 'openai' },
      { id: 'gpt-image-2.6-flare', object: 'model', created: created('2026-10-20'), owned_by: 'openai' },
      { id: 'text-embedding-3-small', object: 'model', created: created('2024-01-22'), owned_by: 'openai' },
    ],
  },
  anthropic: { data: [claude('claude-opus-5-6', 'Claude Opus 5.6', '2026-11-18'), claude('claude-haiku-5-5', 'Claude Haiku 5.5', '2026-10-01')] },
};

const PNG_1x1 = 'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8/5+hHgAHggJ/PchI7wAAAABJRU5ErkJggg==';
const MP4 = Buffer.concat([Buffer.from([0, 0, 0, 0x18]), Buffer.from('ftypmp42', 'ascii'), Buffer.alloc(4), Buffer.from('isommp42', 'ascii')]).toString('base64');
const WAV = Buffer.concat([Buffer.from('RIFF', 'ascii'), Buffer.alloc(4), Buffer.from('WAVEfmt ', 'ascii'), Buffer.alloc(24)]).toString('base64');

const tokens = (text: string): number => Math.max(1, Math.ceil(text.length / 4));

export function schemaAnswer(schema: Record<string, unknown>, seed: string): unknown {
  let state = 2166136261;
  for (let i = 0; i < seed.length; i++) state = Math.imul(state ^ seed.charCodeAt(i), 16777619) >>> 0;
  const next = () => {
    state = Math.imul(state ^ (state >>> 15), 2246822507) >>> 0;
    state = Math.imul(state ^ (state >>> 13), 3266489909) >>> 0;
    return (state ^= state >>> 16) >>> 0;
  };
  const defs = (schema['$defs'] ?? schema['definitions'] ?? {}) as Record<string, Record<string, unknown>>;
  const WORDS = ['bright', 'local', 'friendly', 'quick', 'trusted', 'fresh', 'simple', 'clear'];
  const value = (node: Record<string, unknown>, name: string, depth: number): unknown => {
    const ref = node['$ref'];
    if (typeof ref === 'string') {
      const target = defs[ref.replace(/^#\/(\$defs|definitions)\//, '')];
      return target === undefined || depth > 8 ? null : value(target, name, depth + 1);
    }
    if ('const' in node) return node['const'];
    if (Array.isArray(node['enum']) && node['enum'].length > 0) return node['enum'][next() % node['enum'].length];
    const options = (node['anyOf'] ?? node['oneOf']) as Record<string, unknown>[] | undefined;
    if (Array.isArray(options) && options.length > 0) return value(options.find((o) => o['type'] !== 'null') ?? options[0] ?? {}, name, depth + 1);
    const types = Array.isArray(node['type']) ? (node['type'] as string[]).filter((t) => t !== 'null') : [node['type']];
    const type = types[0] ?? (node['properties'] ? 'object' : node['items'] ? 'array' : 'string');
    switch (type) {
      case 'object': {
        const properties = (node['properties'] ?? {}) as Record<string, Record<string, unknown>>;
        return Object.fromEntries(Object.entries(properties).map(([key, property]) => [key, value(property, key, depth + 1)]));
      }
      case 'array': {
        const items = (node['items'] ?? { type: 'string' }) as Record<string, unknown>;
        const least = typeof node['minItems'] === 'number' ? node['minItems'] : 1;
        const most = typeof node['maxItems'] === 'number' ? node['maxItems'] : least + 2;
        const count = Math.max(least, Math.min(most, depth > 6 ? least : 3));
        return Array.from({ length: count }, (_, i) => value(items, `${name} ${i + 1}`, depth + 1));
      }
      case 'integer':
      case 'number': {
        const low = typeof node['minimum'] === 'number' ? node['minimum'] : 1;
        const high = typeof node['maximum'] === 'number' ? node['maximum'] : low + 9;
        const n = low + (next() % (Math.floor(high - low) + 1));
        return type === 'integer' ? Math.floor(n) : n;
      }
      case 'boolean':
        return next() % 2 === 0;
      case 'null':
        return null;
      default: {
        const words = `${WORDS[next() % WORDS.length] ?? 'sample'} ${name || 'text'}`;
        const least = typeof node['minLength'] === 'number' ? node['minLength'] : 1;
        const most = typeof node['maxLength'] === 'number' ? node['maxLength'] : 200;
        const text = words.length >= least ? words : words.padEnd(least, ' x');
        return text.slice(0, Math.max(1, most));
      }
    }
  };
  return value(schema, '', 0);
}

function queueOf(answer: ModelAnswer): ModelKind {
  if ('image' in answer) return 'image';
  if ('transcript' in answer) return 'transcribe';
  if ('fail' in answer || 'timeout' in answer || 'tooLong' in answer) return answer.kind ?? 'text';
  return 'text';
}

export function createFakeModel(now: () => number): FakeModel {
  const calls: ModelCall[] = [];
  const queues = new Map<ModelKind, ModelAnswer[]>();
  const taken = new Map<string, ModelAnswer | null>();
  let down: Set<string> | 'all' = new Set();
  let failing = 0;
  const keys = new Map<string, { provider: string; revoked: boolean; refused?: ModelKind | null }>();

  const push = (answers: readonly ModelAnswer[]) => {
    for (const answer of answers) {
      const kind = queueOf(answer);
      const list = queues.get(kind) ?? [];
      list.push(answer);
      queues.set(kind, list);
    }
  };

  const forThis = (answer: ModelAnswer, prompt: string): boolean => !('for' in answer) || answer.for === undefined || prompt.includes(answer.for);
  const take = (requestId: string, kind: ModelKind, prompt: string): ModelAnswer | null => {
    if (taken.has(requestId)) return taken.get(requestId) ?? null;
    const list = queues.get(kind) ?? [];
    const at = list.findIndex((answer) => forThis(answer, prompt));
    const next = at === -1 ? null : (list.splice(at, 1)[0] ?? null);
    taken.set(requestId, next);
    return next;
  };

  const port = (provider: string, regions: readonly string[], own: boolean): ModelPort => ({
    provider,
    regions,
    checkKey(apiKey) {
      const key = keys.get(apiKey);
      if (!key || key.provider !== provider) return Promise.resolve({ ok: false, reason: BAD_KEY_REASON });
      if (key.revoked) return Promise.resolve({ ok: false, reason: REVOKED_KEY_REASON });
      return Promise.resolve({ ok: true });
    },
    async listModels(apiKey) {
      const checked = await this.checkKey(apiKey);
      return checked.ok ? { ok: true, models: OWN_MODEL_LISTS[provider] ?? { data: [] } } : checked;
    },
    generate(request) {
      const requestId = request.requestId.replace(/-\d$/, '');
      const kind = request.kind ?? 'text';
      const files = [...request.messages.flatMap((m) => m.files ?? []), ...(request.files ?? [])];
      const prompt = [...request.messages.map((m) => m.content), ...files.map((f) => [f.name ?? f.contentType, ...(f.contentType.startsWith('text/') ? [Buffer.from(f.contentBase64, 'base64').toString('utf8')] : [])].join('\n'))].join('\n');
      const call: ModelCall = {
        at: new Date(now()).toISOString(),
        requestId,
        provider,
        kind,
        model: request.model,
        region: request.region,
        prompt,
        messages: [...request.messages],
        key: own ? 'own' : 'platform',
        apiKey: own ? (request.apiKey ?? null) : null,
        tools: (request.tools ?? []).map((t) => t.name),
        specs: [...(request.tools ?? [])],
        schema: request.responseSchema ?? null,
        files: files.length,
        subAccountId: request.subAccountId ?? null,
        thinking: request.thinking ?? null,
        result: 'answered',
        usage: null,
      };
      calls.push(call);
      const fail = (result: ModelCall['result'], code: FakeAiError['code'], message: string) => {
        call.result = result;
        return Promise.reject(new FakeAiError(code, message));
      };
      if (own) {
        const key = keys.get(request.apiKey ?? '');
        if (!key || key.provider !== provider) return fail('invalid_key', 'invalid_key', BAD_KEY_REASON);
        if (key.revoked) return fail('invalid_key', 'invalid_key', REVOKED_KEY_REASON);
        if (key.refused === kind) return fail('invalid_key', 'invalid_key', LIMITED_KEY_REASON);
      }
      if (!regions.includes(request.region)) return fail('unavailable', 'unavailable', `${provider} does not run in ${request.region}.`);
      if (failing > 0) {
        failing--;
        return fail('unavailable', 'unavailable', `The model is unavailable in ${request.region}; try again.`);
      }
      if (down === 'all' || down.has(request.region)) return fail('unavailable', 'unavailable', `The model is unavailable in ${request.region}; try again.`);
      if (kind === 'embed') {
        const usage = { input: tokens(prompt), output: 0 };
        call.usage = usage;
        return Promise.resolve({ kind: 'embedding', vectors: request.messages.map((m) => fakeEmbedding(m.content)), usage });
      }
      if (kind === 'speech') {
        const usage = { input: tokens(prompt), output: 0 };
        call.usage = usage;
        return Promise.resolve({ kind: 'speech', audio: { name: 'answer.wav', contentType: 'audio/wav', contentBase64: WAV }, seconds: Math.max(1, Math.ceil(prompt.length / 15)), usage });
      }
      if (kind === 'video') {
        const usage = { input: tokens(prompt), output: 0 };
        call.usage = usage;
        return Promise.resolve({ kind: 'video', video: { name: 'video.mp4', contentType: 'video/mp4', contentBase64: MP4 }, seconds: request.seconds ?? 8, usage });
      }
      const answer = take(requestId, kind, prompt);
      if (answer && 'fail' in answer) return fail('unavailable', 'unavailable', `The model is unavailable in ${request.region}; try again.`);
      if (answer && 'timeout' in answer) return fail('timeout', 'timeout', 'The model did not answer in time.');
      if (answer && 'tooLong' in answer) return fail('too_long', 'too_long', TOO_LONG_REASON);
      const usageOf = (out: string, given?: Partial<TokenUsage>): TokenUsage => ({ input: given?.input ?? tokens(prompt), output: given?.output ?? tokens(out), ...(given?.cached === undefined ? {} : { cached: given.cached }) });
      let reply: ModelReply;
      if (kind === 'image') {
        const image = answer && 'image' in answer ? answer.image : PNG_1x1;
        reply = { kind: 'image', image: { name: 'image.png', contentType: 'image/png', contentBase64: image }, usage: usageOf(image.slice(0, 400), answer && 'usage' in answer ? answer.usage : undefined) };
      } else if (kind === 'transcribe') {
        const text = answer && 'transcript' in answer ? answer.transcript : '';
        const seconds = answer && 'transcript' in answer ? (answer.seconds ?? Math.max(1, Math.ceil(text.length / 15))) : 1;
        const said = text.split(/\s+/).filter(Boolean);
        const at = (i: number) => (seconds * i) / Math.max(1, said.length);
        reply = { kind: 'transcript', text, seconds, usage: { input: seconds, output: tokens(text) }, ...(request.words ? { words: said.map((word, i) => ({ text: ` ${word}`, start: at(i), end: at(i + 1) })) } : {}) };
      } else if (answer && 'tool' in answer) {
        reply = { kind: 'tool-calls', calls: [{ id: `call_${newId()}`, tool: answer.tool, input: answer.input }], usage: usageOf(JSON.stringify(answer.input ?? {}), answer.usage) };
      } else if (answer && 'tools' in answer) {
        reply = { kind: 'tool-calls', calls: answer.tools.map((t) => ({ id: `call_${newId()}`, tool: t.tool, input: t.input })), usage: usageOf(JSON.stringify(answer.tools), answer.usage) };
      } else {
        const text = answer && 'text' in answer ? answer.text : request.responseSchema ? JSON.stringify(schemaAnswer(request.responseSchema, prompt)) : 'OK.';
        reply = { kind: 'text', text, usage: usageOf(text, answer && 'usage' in answer ? answer.usage : undefined) };
      }
      call.usage = reply.usage;
      const held = answer && ('tool' in answer || 'text' in answer) ? answer.wait : undefined;
      if (!held) return Promise.resolve(reply);
      const { signal } = request;
      if (!(signal instanceof AbortSignal)) return held.then(() => reply);
      return new Promise<ModelReply>((resolve, reject) => {
        const late = () => {
          call.result = 'timeout';
          reject(new FakeAiError('timeout', 'The model did not answer in time.'));
        };
        if (signal.aborted) return late();
        signal.addEventListener('abort', late, { once: true });
        void held.then(() => {
          signal.removeEventListener('abort', late);
          resolve(reply);
        });
      });
    },
  });

  const ours = port(FAKE_MODEL_PROVIDER, MODEL_REGIONS, false);
  const outside = Object.fromEntries(OWN_MODEL_PROVIDERS.map((name) => [name, port(name, ['global'], true)]));

  return {
    calls,
    answer: push,
    script(answers) {
      queues.clear();
      push(answers);
    },
    pending: () => [...queues.values()].reduce((n, list) => n + list.length, 0),
    outage(regions) {
      down = regions === 'all' ? 'all' : new Set(regions);
    },
    restore() {
      down = new Set();
      failing = 0;
    },
    failNext(n = 1) {
      failing += n;
    },
    ownKey(provider) {
      if (!(OWN_MODEL_PROVIDERS as readonly string[]).includes(provider)) throw new Error(`the fake model plays no own-key provider ${provider}; it plays ${OWN_MODEL_PROVIDERS.join(', ')}`);
      const key = `sk-${provider}-${newId().replace(/-/g, '')}`;
      keys.set(key, { provider, revoked: false });
      return key;
    },
    revokeKey(apiKey) {
      const key = keys.get(apiKey);
      if (!key) throw new Error('the fake model issued no such key');
      key.revoked = true;
    },
    limitKey(apiKey, refused) {
      const key = keys.get(apiKey);
      if (!key) throw new Error('the fake model issued no such key');
      key.refused = refused;
    },
    provider: ours,
    ownProviders: () => ({ ...outside }),
    reset() {
      calls.length = 0;
      queues.clear();
      taken.clear();
      down = new Set();
      failing = 0;
      keys.clear();
    },
  };
}

export type SearchAnswer =
  | { text: string; sources?: readonly { url: string; title: string }[]; grounding?: Record<string, unknown>; usage?: SearchUsage }
  | { timeout: true }
  | { fail: true | string };

export interface SearchUsage {
  model: string;
  region: string;
  inputTokens: number;
  outputTokens: number;
  cachedInputTokens?: number;
}

export interface FakeSearch {
  readonly queries: { at: string; query: string; result: 'answered' | 'timeout' | 'unavailable' }[];
  script(answers: readonly SearchAnswer[]): void;
  answer(query: string): Promise<[{ text: string; grounding: Record<string, unknown> }, SearchUsage]>;
  reset(): void;
}

export function createFakeSearch(now: () => number): FakeSearch {
  const queries: FakeSearch['queries'] = [];
  const queue: SearchAnswer[] = [];
  return {
    queries,
    script(answers) {
      queue.splice(0, queue.length, ...answers);
    },
    answer(query) {
      const given = queue.shift() ?? { text: 'An example page answers it.' };
      const seen: FakeSearch['queries'][number] = { at: new Date(now()).toISOString(), query, result: 'answered' };
      queries.push(seen);
      if ('timeout' in given) {
        seen.result = 'timeout';
        return Promise.reject(new FakeAiError('timeout', 'The search did not answer in time.'));
      }
      if ('fail' in given) {
        seen.result = 'unavailable';
        return Promise.reject(new FakeAiError('unavailable', given.fail === true ? 'The search is unavailable.' : given.fail));
      }
      const { text, sources = [{ url: 'https://example.org/', title: 'Example' }] } = given;
      const grounding = given.grounding ?? {
        groundingChunks: sources.map(({ url, title }) => ({ web: { uri: url, title } })),
        groundingSupports: [{ segment: { startIndex: 0, endIndex: Buffer.byteLength(text), text }, groundingChunkIndices: sources.map((_, i) => i) }],
        webSearchQueries: [query],
        searchEntryPoint: { renderedContent: `<div><a href="https://www.google.com/search?q=${encodeURIComponent(query)}">${query}</a></div>` },
      };
      return Promise.resolve([{ text, grounding }, given.usage ?? { model: 'gemini-2.5-flash', region: 'europe-west4', inputTokens: 40, outputTokens: 20 }]);
    },
    reset() {
      queries.length = 0;
      queue.length = 0;
    },
  };
}

export const MCP_URL = 'https://mcp.weather.example/mcp';
const MCP_VERSION = '2026-07-28';
const MCP_TOOLS = [
  { name: 'forecast', description: "A place's forecast for the next days.", inputSchema: { type: 'object', properties: { place: { type: 'string' } }, required: ['place'] } },
  { name: 'alerts', description: 'Weather alerts for a place.', inputSchema: { type: 'object', properties: { place: { type: 'string' } } } },
];

export interface McpCallSeen {
  at: string;
  tool: string;
  input: unknown;
  apiKey: string;
}

export interface FakeMcp {
  readonly calls: McpCallSeen[];
  answer(tool: string, answers: readonly { text: string }[]): void;
  key(): string;
  reset(): void;
}

export function createFakeMcp(http: FakeHttp, now: () => number): FakeMcp {
  const calls: McpCallSeen[] = [];
  const answers = new Map<string, { list: { text: string }[]; next: number }>();
  const EXAMPLE = 'key-from-the-provider';
  const keys = new Set<string>([EXAMPLE]);
  const serve = () =>
    http.serve('mcp.weather.example', async (request) => {
      if (request.method !== 'POST' || new URL(request.url).pathname !== '/mcp') return { status: request.method === 'POST' ? 404 : 405, body: '' };
      const apiKey = request.headers.get('authorization')?.replace(/^Bearer /, '') ?? '';
      if (!keys.has(apiKey)) return { status: 401, body: '', headers: { 'www-authenticate': 'Bearer' } };
      const said = (await request.json()) as { id?: unknown; method?: string; params?: { name?: string; arguments?: unknown; _meta?: Record<string, unknown> } };
      const error = (status: number, code: number, message: string) => ({ status, body: { jsonrpc: '2.0', id: said.id ?? null, error: { code, message } } });
      const accept = request.headers.get('accept') ?? '';
      if (!accept.includes('application/json') || !accept.includes('text/event-stream')) return { status: 406, body: '' };
      const version = request.headers.get('mcp-protocol-version');
      if (version !== MCP_VERSION) return error(400, -32022, 'Unsupported protocol version');
      if (said.params?._meta?.['io.modelcontextprotocol/protocolVersion'] !== version || request.headers.get('mcp-method') !== said.method || (said.method === 'tools/call' && request.headers.get('mcp-name') !== said.params?.name)) return error(400, -32020, 'Header mismatch');
      const result = (body: Record<string, unknown>) => ({ status: 200, body: { jsonrpc: '2.0', id: said.id, result: { resultType: 'complete', ...body } } });
      if (said.method === 'tools/list') return result({ tools: MCP_TOOLS });
      if (said.method !== 'tools/call') return error(404, -32601, 'Method not found');
      const tool = said.params?.name ?? '';
      if (!MCP_TOOLS.some((t) => t.name === tool)) return error(200, -32602, `Unknown tool: ${tool}`);
      calls.push({ at: new Date(now()).toISOString(), tool, input: said.params?.arguments, apiKey });
      const queued = answers.get(tool);
      const text = queued ? (queued.list[Math.min(queued.next++, queued.list.length - 1)]?.text ?? '') : `${tool}: no data.`;
      return result({ content: [{ type: 'text', text }], isError: false });
    });
  serve();
  return {
    calls,
    answer(tool, list) {
      if (list.length === 0) throw new Error('an MCP tool needs at least one answer');
      answers.set(tool, { list: [...list], next: 0 });
    },
    key() {
      const key = `mcp-weather-${newId().replace(/-/g, '')}`;
      keys.add(key);
      return key;
    },
    reset() {
      calls.length = 0;
      answers.clear();
      keys.clear();
      keys.add(EXAMPLE);
      serve();
    },
  };
}
