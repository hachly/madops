// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { createClient } from '@mados/client';
import { SIGNED_OUT } from '@mados/shared';
import { READ_TOOLS, UNDOABLE_TOOLS } from './reads.generated.ts';
import type { ToolInput, ToolName, ToolOutput } from './tools.generated.ts';
import { sameSessionUser, type Session } from './session.ts';
import { createTranslator, SOURCE_LOCALE } from '../i18n/translator.ts';
import { pathWords } from '../shared/plain-key.ts';

export type ErrorCode =
  | 'invalid_input'
  | 'unauthenticated'
  | 'forbidden'
  | 'approval_required'
  | 'closed_to_surface'
  | 'not_found'
  | 'unknown_tool'
  | 'operation_conflict'
  | 'operation_in_progress'
  | 'quota_exceeded'
  | 'internal'
  | 'network';

export interface FieldProblem {
  path: string;
  message: string;
}

export interface ErrorBody {
  code: ErrorCode;
  message: string;
  fields?: FieldProblem[];
  approval?: { id: string; url?: string };
  retryAfterSeconds?: number;
  standing?: { kind: 'account-suspended'; why: 'unpaid' | 'plan-ended' } | { kind: 'service-unavailable' } | { kind: 'account-closed' };
}

export function refusalWords(body: ErrorBody): string {
  const fields = body.fields ?? [];
  if (body.code !== 'invalid_input' || fields.length === 0 || fields.some((f) => f.message === body.message)) return body.message;
  return problemsSaid(fields);
}

export function problemsSaid(fields: readonly FieldProblem[]): string {
  return fields
    .map((f) => {
      const field = pathWords(f.path);
      return field === null ? f.message : `${field}: ${f.message}`;
    })
    .join(' ');
}

export class ToolCallError extends Error {
  readonly body: ErrorBody;

  constructor(body: ErrorBody, options?: ErrorOptions) {
    super(refusalWords(body), options);
    this.name = 'ToolCallError';
    this.body = body;
  }

  get code(): ErrorCode {
    return this.body.code;
  }

  fieldMessage(path: string): string | null {
    return this.body.fields?.find((f) => f.path === path || f.path.startsWith(`${path}.`))?.message ?? null;
  }

  fieldMessages(): Record<string, string> {
    return Object.fromEntries((this.body.fields ?? []).map((f) => [f.path.split('.')[0] ?? f.path, f.message]));
  }

  beyond(...shown: string[]): string | null {
    const fields = this.body.fields ?? [];
    const rest = fields.filter((f) => !shown.some((path) => f.path === path || f.path.startsWith(`${path}.`)));
    if (rest.length === fields.length) return this.message;
    return rest.length === 0 ? null : problemsSaid(rest);
  }
}

export function transportError(read: boolean, cause: unknown): ToolCallError {
  const locale = typeof document === 'undefined' ? SOURCE_LOCALE : document.documentElement.lang;
  const t = createTranslator({ locale });
  return new ToolCallError({ code: 'network', message: t(read ? 'shared.connection.load' : 'shared.connection.save') }, { cause });
}

interface ToolResponse<T> {
  data?: T;
  error?: ErrorBody;
  operation?: { entryId?: string } | null;
}

export async function readToolResponse<T>(response: Response, read: boolean): Promise<ToolResponse<T>> {
  try {
    const body = (await response.json()) as ToolResponse<T> | null;
    if (body && typeof body === 'object') {
      if (body.error && typeof body.error.code === 'string' && typeof body.error.message === 'string') return body;
      if (!body.error && response.ok && 'data' in body) return body;
    }
    throw new Error('Unexpected tool response');
  } catch (cause) {
    throw transportError(read, new Error(`Invalid API response (HTTP ${response.status})`, { cause }));
  }
}

export interface CallOptions {
  operationId?: string;
  approvalId?: string;
  keepalive?: boolean;
}

export interface ChangeResult<T> {
  data: T;
  entryId: string | null;
}

export interface ToolClient {
  call<N extends ToolName>(name: N, input: ToolInput<N>, options?: CallOptions): Promise<ToolOutput<N>>;
  change<N extends ToolName>(name: N, input: ToolInput<N>, options?: CallOptions): Promise<ChangeResult<ToolOutput<N>>>;
  callNamed<T>(name: string, input: object, options?: CallOptions): Promise<T>;
  changeNamed<T>(name: string, input: object, options?: CallOptions): Promise<ChangeResult<T>>;
}

export interface ToolClientOptions {
  baseUrl: string;
  session: () => Session | null;
  subAccountId: string | null;
  renew: () => Promise<Session | null>;
  ended?: () => void;
}

export function queryString(input: object): string {
  const params = new URLSearchParams();
  for (const [key, value] of Object.entries(input)) {
    if (value === undefined || value === null) continue;
    const items: unknown[] = Array.isArray(value) ? value : [value];
    if (items.length === 0) params.append(key, '');
    for (const item of items) params.append(key, typeof item === 'string' ? item : JSON.stringify(item));
  }
  return params.toString();
}

export function credentialRefused(response: Response): boolean {
  return /\berror="?invalid_token"?/i.test(response.headers.get('www-authenticate') ?? '');
}

export function newOperationId(): string {
  return crypto.randomUUID();
}

export function createToolClient(options: ToolClientOptions): ToolClient {
  const client = createClient({ baseUrl: options.baseUrl });
  const principal = options.session();

  function credentials(): Session | null {
    const current = options.session();
    if (principal === null ? current !== null : !sameSessionUser(current, principal)) throw new ToolCallError({ code: 'unauthenticated', message: SIGNED_OUT });
    return current;
  }

  async function send(name: string, input: object, callOptions: CallOptions, session: Session | null): Promise<Response> {
    const read = READ_TOOLS.has(name);
    const path = name.split('.').join('/');
    const headers: Record<string, string> = { accept: 'application/json' };
    if (session) {
      headers['authorization'] = `Bearer ${session.token}`;
      headers['x-forwarded-host'] = session.host;
    }
    if (options.subAccountId) headers['sub-account-id'] = options.subAccountId;
    if (!read) {
      headers['content-type'] = 'application/json';
      headers['operation-id'] = callOptions.operationId ?? newOperationId();
      if (callOptions.approvalId) headers['approval-id'] = callOptions.approvalId;
    }
    const query = read ? queryString(input) : '';
    const url = client.url(query ? `${path}?${query}` : path);
    const outlives = callOptions.keepalive ? { keepalive: true } : {};
    return fetch(url, read ? { headers, ...outlives } : { method: 'POST', headers, body: JSON.stringify(input), ...outlives });
  }

  async function sendWithSession(name: string, input: object, callOptions: CallOptions, session: Session | null): Promise<Response> {
    const response = await send(name, input, callOptions, session);
    if (session?.operator && response.status === 404 && name !== 'session.get') {
      const probe = await send('session.get', {}, {}, session);
      if (probe.status === 401 && credentialRefused(probe)) return probe;
    }
    return response;
  }

  async function answer<T>(name: string, input: object, callOptions: CallOptions = {}): Promise<ChangeResult<T>> {
    const stable = READ_TOOLS.has(name) ? callOptions : { ...callOptions, operationId: callOptions.operationId ?? newOperationId() };
    const sent = credentials();
    let response: Response;
    try {
      response = await sendWithSession(name, input, stable, sent);
      if (sent && response.status === 401 && credentialRefused(response)) {
        const current = options.session();
        if (sameSessionUser(current, sent)) {
          const renewed = current.token === sent.token ? await options.renew() : current;
          if (sameSessionUser(renewed, sent) && sameSessionUser(options.session(), sent)) {
            response = await sendWithSession(name, input, stable, renewed);
            if (response.status === 401 && credentialRefused(response) && options.session()?.token === renewed.token) options.ended?.();
          }
        }
      }
    } catch (error) {
      if (error instanceof ToolCallError) throw error;
      throw transportError(READ_TOOLS.has(name), error);
    }
    const body = await readToolResponse<T>(response, READ_TOOLS.has(name));
    credentials();
    if (body.error) throw new ToolCallError(body.error);
    return { data: body.data as T, entryId: UNDOABLE_TOOLS.has(name) ? (body.operation?.entryId ?? null) : null };
  }

  const named = async <T>(name: string, input: object, callOptions: CallOptions = {}): Promise<T> => (await answer<T>(name, input, callOptions)).data;
  return {
    call<N extends ToolName>(name: N, input: ToolInput<N>, callOptions?: CallOptions) {
      return named<ToolOutput<N>>(name, input, callOptions);
    },
    change<N extends ToolName>(name: N, input: ToolInput<N>, callOptions?: CallOptions) {
      return answer<ToolOutput<N>>(name, input, callOptions);
    },
    callNamed: named,
    changeNamed: answer,
  };
}
