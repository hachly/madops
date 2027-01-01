// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: MIT

import { createHash, createHmac, randomUUID, timingSafeEqual } from 'node:crypto';

export const ADDRESS = 'https://api.chtly.com';

export interface Connection {
  apiKey: string;
  subAccountId?: string | undefined;
}

export type Json = Record<string, unknown>;

export interface CallOptions {
  subAccountId?: string | undefined;
  accountScope?: boolean;
  operationId?: string;
  approvalId?: string | undefined;
}

export interface ToolErrorBody {
  code?: string;
  message?: string;
  fields?: { path: string; message: string }[];
  next?: string;
  approval?: { id: string; url?: string };
  retryAfterSeconds?: number;
}

export class MadopsError extends Error {
  readonly code: string;
  readonly status: number;
  constructor(body: ToolErrorBody, status: number) {
    const fields = (body.fields ?? []).filter((f) => f.message !== body.message).map((f) => `${f.path === '' ? 'the input' : f.path}: ${f.message}`);
    const parts = [body.message ?? `madOps answered ${status}.`];
    if (fields.length > 0) parts.push(`Fields at fault: ${fields.join('; ').replace(/\.$/, '')}.`);
    if (body.next) parts.push(body.next);
    if (body.approval) parts.push(`A person must approve this in madOps; once they do, run it again with Approval ID ${body.approval.id}.`);
    super(parts.join(' '));
    this.name = 'MadopsError';
    this.code = body.code ?? 'internal';
    this.status = status;
  }
}

const RETRY_STATUSES = new Set([502, 503, 504]);
const RETRIES = 3;
const LONGEST_WAIT_SECONDS = 15;

export const text = (value: unknown): string => (typeof value === 'string' ? value.trim() : typeof value === 'number' || typeof value === 'boolean' ? String(value) : '');

export function addressOf(typed: string): URL {
  const given = typed.trim();
  const refusal = `The path must be on madOps's own address, ${ADDRESS}, such as /contacts/get.`;
  let url: URL;
  try {
    url = new URL(/^[a-z][a-z0-9+.-]*:/i.test(given) ? given : `${ADDRESS}/${given.replace(/^[/\\]+/, '')}`);
  } catch {
    throw new Error(refusal);
  }
  if (url.origin !== new URL(ADDRESS).origin || url.username || url.password) throw new Error(refusal);
  const path = url.pathname.replace(/^\/api(?=\/|$)/, '');
  if (/^\/*$/.test(path)) throw new Error(refusal);
  url.pathname = `/api${path}`;
  url.hash = '';
  return url;
}

export function addQuery(url: URL, input: Json): void {
  for (const [key, value] of Object.entries(input)) {
    if (Array.isArray(value) && value.length === 0) {
      url.searchParams.append(key, '');
      continue;
    }
    for (const item of Array.isArray(value) ? (value as unknown[]) : [value]) {
      if (item !== undefined && item !== null) url.searchParams.append(key, typeof item === 'string' ? item : JSON.stringify(item));
    }
  }
}

const sleep = (ms: number): Promise<void> => new Promise((resolve) => setTimeout(resolve, ms));

function parsed(body: string): { data?: unknown; error?: ToolErrorBody } | undefined {
  try {
    const value: unknown = JSON.parse(body);
    return value !== null && typeof value === 'object' && !Array.isArray(value) ? value : undefined;
  } catch {
    return undefined;
  }
}

function headerValue(name: string, value: unknown): string {
  const given = text(value);
  if (!/^[\x21-\x7e]*$/.test(given)) throw new Error(`The ${name} holds a space or a character it can't have. Copy it again.`);
  return given;
}

export async function send(connection: Connection, url: URL, changes: boolean, input: Json, options: CallOptions = {}): Promise<unknown> {
  const headers: Record<string, string> = { accept: 'application/json', authorization: `Bearer ${headerValue('API key', connection.apiKey)}` };
  const subAccountId = headerValue('Sub-account ID', options.subAccountId) || headerValue('Sub-account ID', connection.subAccountId);
  if (subAccountId && !options.accountScope) headers['Sub-Account-Id'] = subAccountId;
  const approvalId = headerValue('Approval ID', options.approvalId);
  if (approvalId) headers['Approval-Id'] = approvalId;
  let body: string | null = null;
  if (changes) {
    headers['Operation-Id'] = options.operationId ?? `ap.${randomUUID()}`;
    headers['content-type'] = 'application/json';
    body = JSON.stringify(input);
  } else {
    addQuery(url, input);
  }
  for (let attempt = 0; ; attempt++) {
    if (attempt > 0) await sleep(250 * 2 ** (attempt - 1));
    let status: number;
    let answer: string;
    try {
      const response = await fetch(url, { method: changes ? 'POST' : 'GET', headers, body, redirect: 'manual' });
      status = response.status;
      answer = await response.text();
    } catch (error) {
      if (attempt < RETRIES) continue;
      const cause = (error as Error).cause;
      throw new Error(`Could not reach madOps: ${cause instanceof Error && cause.message ? cause.message : (error as Error).message}. Try again in a minute.`, { cause: error });
    }
    if (status < 200 || (status >= 300 && status < 400)) {
      throw new Error(`madOps answered ${status}, which sends the call to another address. The API key goes only to ${ADDRESS}.`);
    }
    const payload = parsed(answer);
    const busy = status === 409 && payload?.error?.code === 'operation_in_progress';
    if ((RETRY_STATUSES.has(status) || busy) && attempt < RETRIES) continue;
    const wait = payload?.error?.code === 'quota_exceeded' ? payload.error.retryAfterSeconds : undefined;
    if (wait !== undefined && wait <= LONGEST_WAIT_SECONDS && attempt < RETRIES) {
      await sleep(wait * 1000 + Math.random() * 1000);
      continue;
    }
    if (payload === undefined) {
      throw new Error(`${ADDRESS} answered ${status} with something other than madOps's API. Try again in a minute.`);
    }
    if (status >= 400 || payload.error) throw new MadopsError(payload.error ?? {}, status);
    return payload.data;
  }
}

export const callTool = async (connection: Connection, tool: string, changes: boolean, input: Json, options: CallOptions = {}): Promise<unknown> =>
  send(connection, addressOf(tool.split('.').join('/')), changes, input, options);

export interface Place {
  runId: string;
  flowId: string;
  step: string;
}

export function operationIdFor(place: Place, target: string, subAccountId: string, input: Json, given: string): string {
  let parts: string[];
  if (given) parts = ['given', place.flowId, place.step, given];
  else if (/^[0-9A-Za-z]{21}$/.test(place.runId)) parts = ['run', place.runId, place.step, target, subAccountId, JSON.stringify(input)];
  else return `ap.${randomUUID()}`;
  return `ap.${createHash('sha256').update(JSON.stringify(parts)).digest('hex').slice(0, 48)}`;
}

export async function testConnection(connection: Connection): Promise<{ valid: true } | { valid: false; error: string }> {
  try {
    const session = (await callTool(connection, 'session.get', false, {})) as { principal?: unknown } | null | undefined;
    if (session?.principal !== null && typeof session?.principal === 'object') return { valid: true };
    return { valid: false, error: `${ADDRESS} did not answer as madOps's API. Try again in a minute.` };
  } catch (error) {
    if (error instanceof MadopsError && error.status === 401) return { valid: false, error: `madOps refused the API key: ${error.message}` };
    if (error instanceof MadopsError && error.status === 404 && !text(connection.subAccountId)) {
      return { valid: false, error: 'The key works only in a Sub-account: give the Sub-account ID it acts in.' };
    }
    return { valid: false, error: (error as Error).message };
  }
}

const MAX_PAGES = 50;

export async function everyPage<T>(connection: Connection, tool: string, key: string, options: CallOptions = {}): Promise<T[]> {
  const all: T[] = [];
  let cursor: string | null = null;
  for (let page = 0; page < MAX_PAGES; page++) {
    const data = (await callTool(connection, tool, false, { limit: 200, ...(cursor === null ? {} : { cursor }) }, options)) as Json;
    all.push(...((data[key] ?? []) as T[]));
    cursor = text(data['cursor']) || null;
    if (cursor === null) break;
  }
  return all;
}

export const SIGNED_TOLERANCE_SECONDS = 5 * 60;

export function deliverySignature(secret: string, headers: Record<string, string | string[] | undefined>, rawBody: string, nowSeconds: number): 'signed' | 'late' | 'forged' {
  const header = (name: string): string | undefined => {
    const value = headers[name];
    return Array.isArray(value) ? value[0] : value;
  };
  const id = header('webhook-id');
  const timestamp = header('webhook-timestamp');
  const signatures = header('webhook-signature');
  if (!secret || !id || !timestamp || !signatures || !/^\d+$/.test(timestamp)) return 'forged';
  const expected = createHmac('sha256', secret).update(`${id}.${timestamp}.`).update(rawBody).digest();
  let found = false;
  for (const part of signatures.split(' ')) {
    const [version, value] = part.split(',', 2);
    if (version !== 'v1' || value === undefined) continue;
    const given = Buffer.from(value, 'base64');
    if (given.length === expected.length && timingSafeEqual(given, expected)) found = true;
  }
  if (!found) return 'forged';
  return Math.abs(nowSeconds - Number(timestamp)) > SIGNED_TOLERANCE_SECONDS ? 'late' : 'signed';
}
