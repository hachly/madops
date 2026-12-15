// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: MIT

import { createHash, createHmac, randomUUID, timingSafeEqual } from 'node:crypto';
import type {
  ICredentialTestFunctions,
  ICredentialsDecrypted,
  IDataObject,
  IExecuteFunctions,
  IHookFunctions,
  ILoadOptionsFunctions,
  IN8nHttpFullResponse,
  INodeCredentialTestResult,
  INodePropertyOptions,
} from '../../n8n.ts';

export const CREDENTIAL = 'madopsApi';

type Caller = IExecuteFunctions | ILoadOptionsFunctions | IHookFunctions;

export interface CallOptions {
  subAccountId?: string;
  accountScope?: boolean;
  operationId?: string;
  approvalId?: string;
}

export interface ToolErrorBody {
  code?: string;
  message?: string;
  fields?: { path: string; message: string }[];
  next?: string;
  approval?: { id: string; url?: string };
}

export class MadopsError extends Error {
  readonly code: string;
  readonly body: ToolErrorBody;
  constructor(body: ToolErrorBody, status: number) {
    const fields = (body.fields ?? []).filter((f) => f.message !== body.message).map((f) => `${f.path === '' ? 'the input' : f.path}: ${f.message}`);
    const parts = [body.message ?? `madOps answered ${status}.`];
    if (fields.length > 0) parts.push(`Fields at fault: ${fields.join('; ')}.`);
    if (body.next) parts.push(body.next);
    if (body.approval) parts.push(`A person must approve this in madOps; once they do, run it again with Approval ID ${body.approval.id}.`);
    super(parts.join(' '));
    this.name = 'MadopsError';
    this.code = body.code ?? 'internal';
    this.body = body;
  }
}

const RETRY_STATUSES = new Set([502, 503, 504]);
const RETRIES = 3;
const LOOPBACK = new Set(['localhost', '127.0.0.1', '[::1]']);

export function baseUrlOf(raw: unknown): string {
  const given = typeof raw === 'string' ? raw.trim() : '';
  let url: URL;
  try {
    url = new URL(given);
  } catch {
    throw new Error(`"${given}" is not a web address. Give the app's address, such as https://app.youragency.com, in the madOps API credential.`);
  }
  if (url.protocol !== 'https:' && !(url.protocol === 'http:' && LOOPBACK.has(url.hostname))) {
    throw new Error(`${url.href} must start with https:// (http:// only for localhost), so the API key never crosses the network in clear.`);
  }
  return url.href.replace(/\/+$/, '');
}

export function queryString(input: IDataObject): string {
  const params = new URLSearchParams();
  for (const [key, value] of Object.entries(input)) {
    if (Array.isArray(value) && value.length === 0) {
      params.append(key, '');
      continue;
    }
    for (const item of Array.isArray(value) ? (value as unknown[]) : [value]) {
      if (item !== undefined && item !== null) params.append(key, typeof item === 'string' ? item : JSON.stringify(item));
    }
  }
  const text = params.toString();
  return text ? `?${text}` : '';
}

const sleep = (ms: number): Promise<void> => new Promise((resolve) => setTimeout(resolve, ms));

function parsed(body: unknown): { data?: unknown; error?: ToolErrorBody } | undefined {
  let value = body;
  if (Buffer.isBuffer(value)) value = value.toString('utf8');
  if (typeof value === 'string') {
    try {
      value = JSON.parse(value);
    } catch {
      return undefined;
    }
  }
  return value !== null && typeof value === 'object' ? value : undefined;
}

export async function callTool(ctx: Caller, tool: string, changes: boolean, input: IDataObject, options: CallOptions = {}): Promise<unknown> {
  const credentials = await ctx.getCredentials(CREDENTIAL);
  const base = baseUrlOf(credentials['baseUrl']);
  const headers: { [name: string]: string } = { accept: 'application/json', authorization: `Bearer ${typeof credentials['apiKey'] === 'string' ? credentials['apiKey'].trim() : ''}` };
  const fallback = credentials['subAccountId'];
  const subAccountId = options.subAccountId ?? (typeof fallback === 'string' && fallback.trim() ? fallback.trim() : undefined);
  if (subAccountId && !options.accountScope) headers['Sub-Account-Id'] = subAccountId;
  if (options.approvalId) headers['Approval-Id'] = options.approvalId;
  let url = `${base}/${tool.split('.').join('/')}`;
  let body: string | undefined;
  if (changes) {
    headers['Operation-Id'] = options.operationId ?? `n8n.${randomUUID()}`;
    headers['content-type'] = 'application/json';
    body = JSON.stringify(input);
  } else {
    url += queryString(input);
  }
  for (let attempt = 0; ; attempt++) {
    if (attempt > 0) await sleep(250 * 2 ** (attempt - 1));
    let response: IN8nHttpFullResponse;
    try {
      response = await ctx.helpers.httpRequest({
        url,
        method: changes ? 'POST' : 'GET',
        headers,
        ...(body === undefined ? {} : { body }),
        json: false,
        encoding: 'text',
        returnFullResponse: true,
        ignoreHttpStatusErrors: true,
      });
    } catch (error) {
      if (attempt < RETRIES) continue;
      throw new Error(`Could not reach ${base}: ${(error as Error).message}. Check the app's address in the madOps API credential.`, { cause: error });
    }
    const payload = parsed(response.body);
    const busy = response.statusCode === 409 && payload?.error?.code === 'operation_in_progress';
    if ((RETRY_STATUSES.has(response.statusCode) || busy) && attempt < RETRIES) continue;
    if (payload === undefined) {
      throw new Error(`${base} answered ${response.statusCode} with something other than madOps's API. Check the app's address in the madOps API credential.`);
    }
    if (response.statusCode >= 400 || payload.error) throw new MadopsError(payload.error ?? { message: `madOps answered ${response.statusCode}.` }, response.statusCode);
    return payload.data;
  }
}

const FIRST_EXECUTION = 'madopsFirstExecution';

function firstExecution(ctx: IExecuteFunctions): string {
  const custom = ctx.getWorkflowDataProxy(0).$execution?.customData;
  const kept = custom?.get(FIRST_EXECUTION);
  if (kept) return kept;
  const id = ctx.getExecutionId();
  custom?.set(FIRST_EXECUTION, id);
  return id;
}

export function operationIdFor(ctx: IExecuteFunctions, itemIndex: number, given: string): string {
  const node = ctx.getNode().id;
  const parts = given.trim()
    ? ['given', node, given.trim()]
    : ['run', ctx.getWorkflow().id ?? '', firstExecution(ctx), node, String(ctx.getWorkflowDataProxy(itemIndex).$thisRunIndex), String(itemIndex)];
  return `n8n.${createHash('sha256').update(parts.join('\n')).digest('hex').slice(0, 48)}`;
}

export async function testCredential(this: ICredentialTestFunctions, credential: ICredentialsDecrypted): Promise<INodeCredentialTestResult> {
  const data = credential.data ?? {};
  let base: string;
  try {
    base = baseUrlOf(data['baseUrl']);
  } catch (error) {
    return { status: 'Error', message: (error as Error).message };
  }
  const key = typeof data['apiKey'] === 'string' ? data['apiKey'].trim() : '';
  const sub = typeof data['subAccountId'] === 'string' ? data['subAccountId'].trim() : '';
  let response: { statusCode: number; body: unknown };
  try {
    response = (await this.helpers.request({
      method: 'GET',
      uri: `${base}/session/get`,
      headers: { accept: 'application/json', authorization: `Bearer ${key}`, ...(sub ? { 'Sub-Account-Id': sub } : {}) },
      json: true,
      simple: false,
      resolveWithFullResponse: true,
    })) as { statusCode: number; body: unknown };
  } catch (error) {
    return { status: 'Error', message: `Could not reach ${base}: ${(error as Error).message}` };
  }
  const answer = parsed(response.body);
  const principal = (answer?.data as { principal?: unknown } | undefined)?.principal;
  if (response.statusCode < 400 && principal !== null && typeof principal === 'object') return { status: 'OK', message: 'Connection successful' };
  if (response.statusCode < 400) return { status: 'Error', message: `${base} did not answer as madOps's API. Check the app address: the one you open madOps at.` };
  if (response.statusCode === 404 && !sub) return { status: 'Error', message: 'The key works only in a Sub-account: give the Sub-account ID it acts in, or check the app address.' };
  const refusal = answer?.error;
  if (response.statusCode === 401) return { status: 'Error', message: `madOps refused the API key${refusal?.message ? `: ${refusal.message}` : '.'}` };
  return { status: 'Error', message: refusal?.message ?? `madOps answered ${response.statusCode}. Check the app address.` };
}

const MAX_PAGES = 50;

export async function everyPage<T>(ctx: Caller, tool: string, key: string, options: CallOptions = {}): Promise<T[]> {
  const all: T[] = [];
  let cursor: string | null = null;
  for (let page = 0; page < MAX_PAGES; page++) {
    const data = (await callTool(ctx, tool, false, { limit: 200, ...(cursor === null ? {} : { cursor }) }, options)) as IDataObject;
    all.push(...((data[key] ?? []) as T[]));
    cursor = typeof data['cursor'] === 'string' && data['cursor'] !== '' ? data['cursor'] : null;
    if (cursor === null) break;
  }
  return all;
}

export async function choices(load: () => Promise<INodePropertyOptions[]>): Promise<INodePropertyOptions[]> {
  try {
    return await load();
  } catch (error) {
    if (error instanceof MadopsError && (error.code === 'forbidden' || error.code === 'not_found')) return [];
    throw error;
  }
}

export function subAccountOf(value: unknown): CallOptions {
  return typeof value === 'string' && value.trim() ? { subAccountId: value.trim() } : {};
}

export const SIGNED_TOLERANCE_SECONDS = 5 * 60;

export function deliveryIsSigned(secret: string, headers: { [name: string]: string | string[] | undefined }, rawBody: Buffer, nowSeconds: number): boolean {
  const header = (name: string): string | undefined => {
    const value = headers[name];
    return Array.isArray(value) ? value[0] : value;
  };
  const id = header('webhook-id');
  const timestamp = header('webhook-timestamp');
  const signatures = header('webhook-signature');
  if (!id || !timestamp || !signatures || !/^\d+$/.test(timestamp)) return false;
  if (Math.abs(nowSeconds - Number(timestamp)) > SIGNED_TOLERANCE_SECONDS) return false;
  const expected = createHmac('sha256', secret).update(`${id}.${timestamp}.`).update(rawBody).digest();
  let found = false;
  for (const part of signatures.split(' ')) {
    const [version, value] = part.split(',', 2);
    if (version !== 'v1' || value === undefined) continue;
    const given = Buffer.from(value, 'base64');
    if (given.length === expected.length && timingSafeEqual(given, expected)) found = true;
  }
  return found;
}
