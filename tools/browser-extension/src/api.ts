// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: MIT

import { ADDRESS } from './address.ts';

export interface Connection {
  key: string;
  subAccountId?: string;
}

export type Trouble =
  | 'offline'
  | 'unreachable'
  | 'no-access'
  | 'wrong-key'
  | 'not-allowed'
  | 'approval'
  | 'refused'
  | 'disconnected';

export interface Problem {
  trouble: Trouble;
  message: string;
  approvalId?: string;
}

export class CallError extends Error {
  readonly problem: Problem;
  readonly code: string | undefined;
  readonly fields: string[];
  constructor(trouble: Trouble, message: string, approvalId?: string, code?: string, fields: string[] = []) {
    super(message);
    this.name = 'CallError';
    this.code = code;
    this.fields = fields;
    this.problem = { trouble, message, ...(approvalId ? { approvalId } : {}) };
  }
}

export function problemOf(error: unknown): Problem {
  return error instanceof CallError ? error.problem : { trouble: 'refused', message: error instanceof Error ? error.message : String(error) };
}

export function subAccountIn(link: string): string {
  const [, id] = /\/s\/([0-9a-f-]{36})(?:[/?#]|$)/i.exec(link.trim()) ?? [];
  if (!id) throw new Error('Copy the address while you have the Sub-account open. It has /s/ in it.');
  return id;
}

export const ACCESS = { origins: [`${new URL(ADDRESS).protocol}//${new URL(ADDRESS).hostname}/*`] };

export function queryString(input: Record<string, unknown>): string {
  const params = new URLSearchParams();
  for (const [key, value] of Object.entries(input)) {
    for (const item of Array.isArray(value) ? (value as unknown[]) : [value]) {
      if (item !== undefined) params.append(key, typeof item === 'string' ? item : JSON.stringify(item));
    }
  }
  const text = params.toString();
  return text ? `?${text}` : '';
}

interface ErrorBody {
  code?: string;
  message?: string;
  fields?: { path: string; message: string }[];
  approval?: { id: string };
}

export interface CallOptions {
  signal: AbortSignal;
  connection: () => Promise<Connection>;
  operationId?: string;
  approvalId?: string | undefined;
}

const RETRY_STATUSES = new Set([502, 503, 504]);
const RETRIES = 3;
const PATIENCE_MS = 10_000;

const sleep = (ms: number): Promise<void> => new Promise((resolve) => setTimeout(resolve, ms));

function parsed(text: string): { data?: unknown; operation?: { entryId?: string } | null; error?: ErrorBody } | undefined {
  try {
    const value: unknown = JSON.parse(text);
    return value !== null && typeof value === 'object' ? value : undefined;
  } catch {
    return undefined;
  }
}

function refusal(status: number, error: ErrorBody): CallError {
  const fields = (error.fields ?? []).map((field) => field.message).filter((message) => message !== error.message);
  const message = [error.message ?? `madOps answered ${status}.`, ...new Set(fields)].join(' ');
  if (status === 401) return new CallError('wrong-key', message);
  if (error.code === 'approval_required') return new CallError('approval', message, error.approval?.id);
  if (error.code === 'forbidden' || error.code === 'closed_to_surface') return new CallError('not-allowed', message);
  return new CallError('refused', message, undefined, error.code, (error.fields ?? []).map(({ path }) => path));
}

export interface Reply {
  data: unknown;
  entryId: string | null;
}

export async function callTool(tool: string, input: Record<string, unknown>, options: CallOptions): Promise<Reply> {
  const { operationId } = options;
  for (let attempt = 0; ; attempt++) {
    if (attempt > 0) await sleep(250 * 2 ** (attempt - 1));
    const { key, subAccountId } = await options.connection();
    const url = `${ADDRESS}/api/${tool.split('.').join('/')}`;
    let response: Response;
    let text: string;
    try {
      response = await fetch(operationId === undefined ? url + queryString(input) : url, {
        method: operationId === undefined ? 'GET' : 'POST',
        headers: {
          accept: 'application/json',
          authorization: `Bearer ${key}`,
          ...(subAccountId ? { 'Sub-Account-Id': subAccountId } : {}),
          ...(operationId === undefined ? {} : { 'Operation-Id': operationId, 'content-type': 'application/json' }),
          ...(options.approvalId ? { 'Approval-Id': options.approvalId } : {}),
        },
        ...(operationId === undefined ? {} : { body: JSON.stringify(input) }),
        credentials: 'omit',
        redirect: 'error',
        cache: 'no-store',
        referrerPolicy: 'no-referrer',
        signal: AbortSignal.any([options.signal, AbortSignal.timeout(PATIENCE_MS)]),
      });
      text = await response.text();
    } catch (error) {
      if (options.signal.aborted) throw new CallError('disconnected', 'madOps was disconnected.');
      if (!navigator.onLine) throw new CallError('offline', "You're offline.");
      if (attempt < RETRIES) continue;
      const slow = error instanceof DOMException && error.name === 'TimeoutError';
      throw new CallError('unreachable', slow ? 'madOps is taking too long to answer.' : "Can't reach madOps.");
    }
    const payload = parsed(text);
    const busy = response.status === 409 && payload?.error?.code === 'operation_in_progress';
    if ((RETRY_STATUSES.has(response.status) || busy) && attempt < RETRIES) continue;
    if (RETRY_STATUSES.has(response.status)) throw new CallError('unreachable', "madOps isn't answering right now.");
    if (payload === undefined) throw new CallError('unreachable', 'Something between you and madOps answered instead of it. If this network has a sign-in page, sign in there first.');
    if (response.status >= 400 || payload.error) throw refusal(response.status, payload.error ?? {});
    return { data: payload.data, entryId: payload.operation?.entryId ?? null };
  }
}
