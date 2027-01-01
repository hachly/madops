// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: MIT

import { createHash, createHmac, randomUUID, timingSafeEqual } from 'node:crypto';
import {
  NodeApiError,
  NodeOperationError,
  sleep,
  type IDataObject,
  type IExecuteFunctions,
  type IHookFunctions,
  type ILoadOptionsFunctions,
  type IN8nHttpFullResponse,
  type INode,
  type INodePropertyOptions,
} from 'n8n-workflow';
import { apiOf, baseUrlOf } from './address.ts';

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

export class MadopsError extends NodeApiError {
  readonly code: string;
  constructor(node: INode, body: ToolErrorBody, status: number) {
    const fields = (body.fields ?? []).filter((f) => f.message !== body.message).map((f) => `${f.path === '' ? 'the input' : f.path}: ${f.message.replace(/\.$/, '')}`);
    const message = [body.message ?? `madOps answered ${status}.`, ...(fields.length > 0 ? [`Fields at fault: ${fields.join('; ')}.`] : [])].join(' ');
    const next = [
      ...(body.next ? [body.next] : []),
      ...(body.approval ? [`A person must approve this in madOps; once they do, run it again with Approval ID ${body.approval.id}.`] : []),
    ].join(' ');
    super(node, { ...body }, { message, httpCode: String(status), ...(next ? { description: next } : {}) });
    if (!next) this.description = null;
    this.code = body.code ?? 'internal';
  }
}

export function nodeErrorOf(node: INode, error: unknown, itemIndex?: number): NodeApiError | NodeOperationError {
  const known = error instanceof NodeApiError || error instanceof NodeOperationError ? error : new NodeOperationError(node, error instanceof Error ? error : String(error));
  if (itemIndex !== undefined) known.context['itemIndex'] = itemIndex;
  return known;
}

const RETRY_STATUSES = new Set([502, 503, 504]);
const RETRIES = 3;
const CHECK_ADDRESS = 'Check the App Address in the madOps API credential.';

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
  const node = ctx.getNode();
  const credentials = await ctx.getCredentials(CREDENTIAL);
  const base = baseUrlOf(credentials['baseUrl']);
  const headers: { [name: string]: string } = { accept: 'application/json' };
  const fallback = credentials['subAccountId'];
  const subAccountId = options.subAccountId ?? (typeof fallback === 'string' && fallback.trim() ? fallback.trim() : undefined);
  if (subAccountId && !options.accountScope) headers['Sub-Account-Id'] = subAccountId;
  if (options.approvalId) headers['Approval-Id'] = options.approvalId;
  let url = `${apiOf(base)}/${tool.split('.').join('/')}`;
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
      response = (await ctx.helpers.httpRequestWithAuthentication.call(ctx, CREDENTIAL, {
        url,
        method: changes ? 'POST' : 'GET',
        headers,
        ...(body === undefined ? {} : { body }),
        json: false,
        encoding: 'text',
        returnFullResponse: true,
        ignoreHttpStatusErrors: true,
      })) as IN8nHttpFullResponse;
    } catch (error) {
      if (attempt < RETRIES) continue;
      throw new NodeOperationError(node, `Could not reach ${base}: ${(error as Error).message}`, { description: CHECK_ADDRESS });
    }
    const payload = parsed(response.body);
    const busy = response.statusCode === 409 && payload?.error?.code === 'operation_in_progress';
    if ((RETRY_STATUSES.has(response.statusCode) || busy) && attempt < RETRIES) continue;
    if (payload === undefined) throw new NodeOperationError(node, `${base} answered ${response.statusCode} with something other than madOps's API`, { description: CHECK_ADDRESS });
    if (response.statusCode >= 400 || payload.error) throw new MadopsError(node, payload.error ?? {}, response.statusCode);
    return payload.data;
  }
}

const FIRST_EXECUTION = 'madopsFirstExecution';

function firstExecution(ctx: IExecuteFunctions): string {
  const custom = (ctx.getWorkflowDataProxy(0)['$execution'] as { customData?: { get(key: string): string | undefined; set(key: string, value: string): void } } | undefined)?.customData;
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

export async function choices(ctx: ILoadOptionsFunctions, load: () => Promise<INodePropertyOptions[]>): Promise<INodePropertyOptions[]> {
  try {
    return await load();
  } catch (error) {
    if (error instanceof MadopsError && (error.code === 'forbidden' || error.code === 'not_found')) return [];
    throw nodeErrorOf(ctx.getNode(), error);
  }
}

export async function subAccountChoices(ctx: ILoadOptionsFunctions): Promise<INodePropertyOptions[]> {
  const own: INodePropertyOptions = { name: 'Default', value: '', description: "The credential's Sub-account, or the key's own" };
  const listed = await choices(ctx, async () => (await everyPage<{ id: string; name: string }>(ctx, 'clients.list', 'clients', { accountScope: true })).map((c) => ({ name: c.name, value: c.id })));
  return [own, ...listed];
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
