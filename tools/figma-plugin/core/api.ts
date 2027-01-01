// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: MIT

export const ADDRESS = 'https://api.chtly.com';

export interface Request {
  url: string;
  method: 'GET' | 'POST';
  headers: { [name: string]: string };
  body?: string;
  onProgress?: (part: number) => void;
}

export type Transport = (request: Request) => Promise<{ status: number; text: string }>;

export interface Place {
  address: string;
  apiKey: string;
  subAccountId?: string | undefined;
}

export interface CallOptions {
  operationId?: string;
  approvalId?: string | undefined;
  onProgress?: (part: number) => void;
}

interface ToolErrorBody {
  code?: string;
  message?: string;
  fields?: { path: string; message: string }[];
  next?: string;
  approval?: { id: string };
}

export class MadopsError extends Error {
  readonly code: string;
  readonly approvalId: string | undefined;
  constructor(body: ToolErrorBody, status: number) {
    const fields = (body.fields ?? []).filter((f) => f.message !== body.message).map((f) => f.message);
    const parts = [body.message ?? `madOps answered ${status}.`, ...fields];
    if (body.next) parts.push(body.next);
    if (body.approval) parts.push('A person must approve this in madOps. Once they do, press Retry.');
    super(parts.join(' '));
    this.name = 'MadopsError';
    this.code = body.code ?? 'internal';
    this.approvalId = body.approval?.id;
  }
}

export class UnreachableError extends Error {
  override readonly name = 'UnreachableError';
}

const RETRY_STATUSES = new Set([502, 503, 504]);
const RETRIES = 3;

export function apiKeyOf(raw: string): string {
  const key = raw.trim();
  if (key === '') throw new Error('Enter an API key. You make one in madOps under Settings, API keys.');
  if (!/^[\x21-\x7e]+$/.test(key)) throw new Error('This API key has a space or a character that keys never have. Copy it again from madOps.');
  return key;
}

export function newOperationId(): string {
  const bytes = crypto.getRandomValues(new Uint8Array(16));
  return `figma.${Array.from(bytes, (b) => b.toString(16).padStart(2, '0')).join('')}`;
}

function parsed(text: string): { data?: unknown; error?: ToolErrorBody } | undefined {
  try {
    const value: unknown = JSON.parse(text);
    return value !== null && typeof value === 'object' ? value : undefined;
  } catch {
    return undefined;
  }
}

function queryString(input: object): string {
  const params = new URLSearchParams();
  for (const [key, value] of Object.entries(input) as [string, unknown][]) {
    for (const item of Array.isArray(value) ? (value as unknown[]) : [value]) {
      if (item !== undefined && item !== null) params.append(key, typeof item === 'string' ? item : JSON.stringify(item));
    }
  }
  const text = params.toString();
  return text ? `?${text}` : '';
}

const sleep = (ms: number): Promise<void> => new Promise((resolve) => setTimeout(resolve, ms));

async function call(transport: Transport, place: Place, tool: string, input: object, change: CallOptions | null): Promise<unknown> {
  const headers: { [name: string]: string } = { Accept: 'application/json', Authorization: `Bearer ${place.apiKey}` };
  if (place.subAccountId) headers['Sub-Account-Id'] = place.subAccountId;
  const request: Request = { url: `${place.address}/api/${tool.split('.').join('/')}`, method: 'GET', headers };
  if (change) {
    request.method = 'POST';
    headers['Operation-Id'] = change.operationId ?? newOperationId();
    if (change.approvalId) headers['Approval-Id'] = change.approvalId;
    headers['Content-Type'] = 'application/json';
    request.body = JSON.stringify(input);
    if (change.onProgress) request.onProgress = change.onProgress;
  } else {
    request.url += queryString(input);
  }
  for (let attempt = 0; ; attempt++) {
    if (attempt > 0) await sleep(250 * 2 ** (attempt - 1));
    let response: { status: number; text: string };
    try {
      response = await transport(request);
    } catch (error) {
      if (attempt < RETRIES) continue;
      throw new UnreachableError(`Could not reach ${place.address}. Check your connection.`, { cause: error });
    }
    const answer = parsed(response.text);
    const busy = response.status === 409 && answer?.error?.code === 'operation_in_progress';
    if ((RETRY_STATUSES.has(response.status) || busy) && attempt < RETRIES) continue;
    if (answer === undefined && response.status === 413) throw new MadopsError({ code: 'too_large', message: `The server at ${place.address} refused this file as too large.` }, 413);
    if (answer === undefined) throw new UnreachableError(`${place.address} answered ${response.status}, but not as madOps does. If this network has a sign-in page, sign in there first.`);
    if (response.status >= 400 || answer.error) throw new MadopsError(answer.error ?? {}, response.status);
    return answer.data;
  }
}

export const read = (transport: Transport, place: Place, tool: string, input: object = {}): Promise<unknown> => call(transport, place, tool, input, null);

export const change = (transport: Transport, place: Place, tool: string, input: object, options: CallOptions = {}): Promise<unknown> => call(transport, place, tool, input, options);
