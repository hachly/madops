// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { createHmac, timingSafeEqual } from 'node:crypto';
import { gunzipSync, gzipSync } from 'node:zlib';
import type { TokenSource } from './store.ts';

export interface KeptEvent {
  v: 1;
  tool: string;
  input: unknown;
  verified: { connectionId: string; accountId: string; subAccountId: string | null; eventId: string };
  surface: 'web' | 'rest' | 'mcp' | 'cli' | 'workflow' | 'in-app-assistant';
  at: string;
}

export interface PubsubMessage {
  data?: string;
  attributes?: Record<string, string>;
  messageId?: string;
  publishTime?: string;
}

export interface PubsubOptions {
  topic: string;
  endpoint: string;
  token: TokenSource | null;
  fetch?: typeof fetch;
  timeoutMs?: number;
}

const SURFACES = new Set(['web', 'rest', 'mcp', 'cli', 'workflow', 'in-app-assistant']);

const MAX_DATA_BYTES = 9 * 1024 * 1024;

const isObject = (value: unknown): value is Record<string, unknown> => typeof value === 'object' && value !== null && !Array.isArray(value);

function sealOf(key: Buffer, data: string): string {
  return createHmac('sha256', key).update(data, 'utf8').digest('base64url');
}

function call(options: PubsubOptions) {
  const send = options.fetch ?? fetch;
  const base = options.endpoint.replace(/\/+$/, '');
  return async (method: string, path: string, body?: unknown, timeoutMs = options.timeoutMs ?? 5_000): Promise<Response> => {
    const headers: Record<string, string> = { 'content-type': 'application/json' };
    if (options.token) headers['authorization'] = `Bearer ${await options.token()}`;
    return send(`${base}/v1/${path}`, { method, headers, ...(body === undefined ? {} : { body: JSON.stringify(body) }), signal: AbortSignal.timeout(timeoutMs) });
  };
}

async function failed(answer: Response, what: string): Promise<Error> {
  return new Error(`Pub/Sub answered ${answer.status} ${what}: ${(await answer.text().catch(() => '')).slice(0, 300)}`);
}

export function inboundArchive(options: PubsubOptions & { key: Buffer }): { keep(event: KeptEvent): Promise<void>; open(message: unknown): KeptEvent | null } {
  if (options.key.length < 32) throw new Error('the inbound archive is sealed with a key of at least 32 bytes');
  const pubsub = call(options);
  return {
    async keep(event) {
      const data = gzipSync(Buffer.from(JSON.stringify(event), 'utf8')).toString('base64');
      if (data.length > MAX_DATA_BYTES) throw new Error(`an event for ${event.tool} is too large to keep (${data.length} bytes gzipped)`);
      const attributes = { v: '1', tool: event.tool, seal: sealOf(options.key, data) };
      const answer = await pubsub('POST', `${options.topic}:publish`, { messages: [{ data, attributes }] });
      if (!answer.ok) throw await failed(answer, `keeping an event for ${event.tool}`);
    },
    open(message) {
      if (message === null || typeof message !== 'object') return null;
      const { data, attributes } = message as PubsubMessage;
      if (typeof data !== 'string' || data === '' || typeof attributes?.['seal'] !== 'string') return null;
      const given = Buffer.from(attributes['seal'], 'utf8');
      const expected = Buffer.from(sealOf(options.key, data), 'utf8');
      if (given.length !== expected.length || !timingSafeEqual(given, expected)) return null;
      let event: unknown;
      try {
        event = JSON.parse(gunzipSync(Buffer.from(data, 'base64')).toString('utf8'));
      } catch {
        return null;
      }
      if (!isObject(event) || event['v'] !== 1 || typeof event['tool'] !== 'string' || typeof event['at'] !== 'string' || !SURFACES.has(String(event['surface']))) return null;
      const v = event['verified'];
      if (!isObject(v) || typeof v['connectionId'] !== 'string' || typeof v['accountId'] !== 'string' || typeof v['eventId'] !== 'string') return null;
      if (v['subAccountId'] !== null && typeof v['subAccountId'] !== 'string') return null;
      return event as unknown as KeptEvent;
    },
  };
}

