// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: MIT

export const ADDRESS = 'https://api.chtly.com';

export interface Connection {
  apiKey: string;
  subAccountId?: string;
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
  readonly body: ToolErrorBody;
  constructor(body: ToolErrorBody, status: number) {
    const fields = (body.fields ?? []).filter((f) => f.message !== body.message).map((f) => `${f.path === '' ? 'the input' : f.path}: ${f.message.replace(/\.$/, '')}`);
    const parts = [body.message ?? `madOps answered ${status}.`];
    if (fields.length > 0) parts.push(`Fields at fault: ${fields.join('; ')}.`);
    if (body.next) parts.push(body.next);
    if (body.approval) parts.push('A person must approve this in madOps first.');
    super(parts.join(' '));
    this.name = 'MadopsError';
    this.code = body.code ?? 'internal';
    this.status = status;
    this.body = body;
  }
}

export class Unreachable extends Error {}

const RETRY_STATUSES = new Set([502, 503, 504]);
const RETRIES = 3;
const QUOTA_WAITS = 6;
const TIMEOUT_MS = 60_000;

export function queryString(input: { [key: string]: unknown }): string {
  const params = new URLSearchParams();
  for (const [key, value] of Object.entries(input)) {
    for (const item of Array.isArray(value) ? (value as unknown[]) : [value]) {
      if (item !== undefined && item !== null) params.append(key, typeof item === 'string' ? item : JSON.stringify(item));
    }
  }
  const text = params.toString();
  return text ? `?${text}` : '';
}

const sleep = (ms: number): Promise<void> => new Promise((resolve) => setTimeout(resolve, ms));

export const CALL_GAP_MS = 125;

let nextStart = 0;

async function turn(): Promise<void> {
  const now = Date.now();
  const at = Math.max(now, nextStart);
  nextStart = at + CALL_GAP_MS;
  if (at > now) await sleep(at - now);
}

export interface CallOptions {
  operationId?: string;
  stopped?: () => boolean;
}

async function answered(url: string, init: RequestInit): Promise<{ status: number; payload: { data?: unknown; error?: ToolErrorBody } | undefined }> {
  const abort = new AbortController();
  const timer = setTimeout(() => abort.abort(new Error('it took too long to answer')), TIMEOUT_MS);
  try {
    const response = await fetch(url, { ...init, signal: abort.signal, credentials: 'omit', referrerPolicy: 'no-referrer', cache: 'no-store' });
    const text = await response.text();
    let payload: unknown;
    try {
      payload = JSON.parse(text);
    } catch {
      payload = undefined;
    }
    return { status: response.status, payload: payload !== null && typeof payload === 'object' ? payload : undefined };
  } finally {
    clearTimeout(timer);
  }
}

export async function callTool(connection: Connection, tool: string, changes: boolean, input: { [key: string]: unknown }, options: CallOptions = {}): Promise<unknown> {
  const headers: { [name: string]: string } = { accept: 'application/json', authorization: `Bearer ${connection.apiKey}` };
  if (connection.subAccountId) headers['Sub-Account-Id'] = connection.subAccountId;
  let url = `${ADDRESS}/api/${tool.split('.').join('/')}`;
  let body: string | undefined;
  if (changes) {
    if (!options.operationId) throw new Error(`${tool} needs an Operation-Id.`);
    headers['Operation-Id'] = options.operationId;
    headers['content-type'] = 'application/json';
    body = JSON.stringify(input);
  } else {
    url += queryString(input);
  }
  let quotaWaits = 0;
  for (let attempt = 0; ; attempt++) {
    if (attempt > 0) await sleep(250 * 2 ** (attempt - 1));
    await turn();
    let answer: Awaited<ReturnType<typeof answered>>;
    try {
      answer = await answered(url, { method: changes ? 'POST' : 'GET', headers, ...(body === undefined ? {} : { body }) });
    } catch {
      if (attempt < RETRIES && !options.stopped?.()) continue;
      throw new Unreachable('Could not reach madOps. Check your internet connection.');
    }
    const { status, payload } = answer;
    if (status === 429 && quotaWaits < QUOTA_WAITS && !options.stopped?.()) {
      quotaWaits++;
      attempt--;
      const seconds = Math.min(30, Math.max(1, payload?.error?.retryAfterSeconds ?? 10));
      nextStart = Math.max(nextStart, Date.now() + seconds * 1000);
      continue;
    }
    const busy = status === 409 && payload?.error?.code === 'operation_in_progress';
    if ((RETRY_STATUSES.has(status) || busy) && attempt < RETRIES) continue;
    if (payload === undefined) throw new Unreachable('Something other than madOps answered. If this network has a sign-in page, sign in there first.');
    if (status >= 400 || payload.error) throw new MadopsError(payload.error ?? {}, status);
    return payload.data;
  }
}

export interface SubAccount {
  id: string;
  name: string | null;
  brand: string | null;
}

export type Connected =
  | { state: 'ready'; connection: Connection; subAccount: SubAccount }
  | { state: 'choose'; connection: Connection; subAccounts: { id: string; name: string }[] }
  | { state: 'name'; connection: Connection };

const UPSERT = 'contacts.upsert';
const MAX_PAGES = 50;

interface Session {
  principal?: { kind?: string };
  brand?: { name: string } | null;
  subAccountId?: string | null;
  may?: string[];
}

async function sessionOf(connection: Connection): Promise<Session> {
  const data = await callTool(connection, 'session.get', false, { tools: [UPSERT] });
  const session = (data ?? {}) as Session;
  if (typeof session.principal !== 'object') throw new Unreachable('madOps did not answer as expected. Try again in a minute.');
  return session;
}

const mayNot = (error: unknown): boolean => error instanceof MadopsError && (error.code === 'forbidden' || error.code === 'not_found');

async function everySubAccount(connection: Connection): Promise<{ id: string; name: string }[]> {
  const all: { id: string; name: string }[] = [];
  let cursor: string | null = null;
  try {
    for (let page = 0; page < MAX_PAGES; page++) {
      const data = (await callTool(connection, 'clients.list', false, { limit: 200, cursor })) as { clients?: { id: string; name: string }[]; cursor?: string | null };
      all.push(...(data.clients ?? []).map(({ id, name }) => ({ id, name })));
      cursor = data.cursor ?? null;
      if (!cursor) break;
    }
  } catch (error) {
    if (!mayNot(error)) throw error;
  }
  return all;
}

async function nameOf(connection: Connection, id: string): Promise<string | null> {
  try {
    return ((await callTool(connection, 'clients.get', false, { id })) as { name: string }).name;
  } catch (error) {
    if (mayNot(error)) return null;
    throw error;
  }
}

export async function connect(given: Connection): Promise<Connected> {
  let connection: Connection = { ...given, apiKey: given.apiKey.trim() };
  if (!/^[\x21-\x7e]+$/.test(connection.apiKey)) throw new Error('Paste the whole API key. It starts with psk_ and has no spaces.');
  let session: Session;
  try {
    session = await sessionOf(connection);
  } catch (error) {
    if (error instanceof MadopsError && error.status === 401) throw new Error(connection.subAccountId ? error.message : `madOps refused the API key: ${error.message}`, { cause: error });
    if (error instanceof MadopsError && error.status === 404) {
      if (!connection.subAccountId) return { state: 'name', connection };
      throw new Error('This key does not work in that Sub-account. Check the Sub-account ID.', { cause: error });
    }
    throw error;
  }
  const id = session.subAccountId ?? undefined;
  if (!id) {
    const subAccounts = await everySubAccount(connection);
    return subAccounts.length > 0 ? { state: 'choose', connection, subAccounts } : { state: 'name', connection };
  }
  if (!session.may?.includes(UPSERT)) throw new Error('This key can’t add Contacts. In madOps, give it view, create and edit in Contacts, or make a new key.');
  connection = { ...connection, subAccountId: id };
  return { state: 'ready', connection, subAccount: { id, name: await nameOf(connection, id), brand: session.brand?.name ?? null } };
}
