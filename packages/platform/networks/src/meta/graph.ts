// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { createHmac } from 'node:crypto';
import type { Network } from '@mados/code-runtime';
import { Trouble, callerFor, kindOfStatus, num, obj, retryAfter, str, type Answer, type Call } from '../http.ts';

export const GRAPH_VERSION = 'v24.0';
export const GRAPH_HOST = 'graph.facebook.com';

export interface MetaApp {
  appId: string;
  appSecret: string;
  previousSecrets?: readonly string[];
  version?: string;
}

export interface GraphError {
  status: number;
  code: number | undefined;
  subcode: number | undefined;
  message: string;
  userMessage: string | undefined;
  details: string | undefined;
  retryAfterSeconds: number | undefined;
}

export function graphError(answer: Answer): GraphError | null {
  const body = obj(answer.json());
  if (answer.status >= 200 && answer.status < 300 && body['error'] === undefined) return null;
  const e = obj(body['error']);
  return {
    status: answer.status,
    code: num(e['code']),
    subcode: num(e['error_subcode']),
    message: str(e['message']) ?? `answered ${answer.status}`,
    userMessage: str(e['error_user_msg']),
    details: str(obj(e['error_data'])['details']),
    retryAfterSeconds: retryAfter(answer),
  };
}

export const said = (e: GraphError): string => e.userMessage ?? e.details ?? e.message;

export function isRevoked(e: GraphError): boolean {
  return e.code === 190 || e.code === 102 || (e.subcode !== undefined && [458, 459, 460, 463, 464, 467, 492].includes(e.subcode));
}

export function isRateLimit(e: GraphError): boolean {
  return e.code !== undefined && ([4, 17, 32, 613, 130429, 131048, 131056].includes(e.code) || (e.code >= 80001 && e.code <= 80014));
}

export function graphTrouble(e: GraphError, label: string, what: string): Trouble {
  const extra = { code: e.code === undefined ? String(e.status) : String(e.code), retryAfterSeconds: e.retryAfterSeconds };
  if (isRevoked(e)) return new Trouble('revoked', `${label} no longer accepts this sign-in (${said(e)}). Connect it again.`, extra);
  if (isRateLimit(e)) return new Trouble('throttled', `${label}'s rate limit was reached; it goes again later.`, { ...extra, retryAfterSeconds: e.retryAfterSeconds ?? 60 });
  if (e.code === 2 || e.code === 131016 || e.code === 133004) return new Trouble('unavailable', `${label} is unavailable for now: ${said(e)}`, { ...extra, retryAfterSeconds: e.retryAfterSeconds ?? 30 });
  if (e.code === 100 && e.subcode === 33) return new Trouble('gone', `${label} no longer has it: ${said(e)}`, extra);
  if (e.code === undefined) return new Trouble(kindOfStatus(e.status), `${label} refused ${what}: ${said(e)}`, extra);
  return new Trouble('refused', `${label} refused ${what}: ${said(e)}`, extra);
}

export function appSecretProof(appSecret: string, token: string): string {
  return createHmac('sha256', appSecret).update(token, 'utf8').digest('hex');
}

export interface GraphCall {
  method: Call['method'];
  path: string;
  token?: string;
  query?: Readonly<Record<string, string>>;
  json?: unknown;
  form?: Readonly<Record<string, string>>;
  bytes?: Uint8Array;
  contentType?: string;
  timeoutMs?: number;
  maxBytes?: number;
}

export interface Graph {
  readonly version: string;
  request(call: GraphCall): Promise<Answer>;
  object(call: GraphCall, label: string, what: string): Promise<Record<string, unknown>>;
}

export function graphOf(network: Network, app: MetaApp): Graph {
  const version = app.version ?? GRAPH_VERSION;
  const http = callerFor(network, [GRAPH_HOST]);
  const request = (call: GraphCall): Promise<Answer> => {
    const query = new URLSearchParams({ ...(call.query ?? {}), ...(call.token === undefined ? {} : { appsecret_proof: appSecretProof(app.appSecret, call.token) }) }).toString();
    const headers: Record<string, string> = {};
    if (call.token !== undefined) headers['authorization'] = `Bearer ${call.token}`;
    if (call.contentType !== undefined) headers['content-type'] = call.contentType;
    return http({
      method: call.method,
      url: `https://${GRAPH_HOST}/${version}${call.path}${query === '' ? '' : `?${query}`}`,
      headers,
      ...(call.json === undefined ? {} : { json: call.json }),
      ...(call.form === undefined ? {} : { form: call.form }),
      ...(call.bytes === undefined ? {} : { bytes: call.bytes }),
      ...(call.timeoutMs === undefined ? {} : { timeoutMs: call.timeoutMs }),
      ...(call.maxBytes === undefined ? {} : { maxBytes: call.maxBytes }),
    });
  };
  return {
    version,
    request,
    async object(call, label, what) {
      const answer = await request(call);
      const failed = graphError(answer);
      if (failed !== null) throw graphTrouble(failed, label, what);
      return obj(answer.json());
    },
  };
}

export const appToken = (app: MetaApp): string => `${app.appId}|${app.appSecret}`;

export async function exchangeCode(graph: Graph, app: MetaApp, code: string, label: string, redirectUri?: string): Promise<{ token: string; expiresInSeconds: number | undefined }> {
  const got = await graph.object(
    { method: 'GET', path: '/oauth/access_token', query: { client_id: app.appId, client_secret: app.appSecret, code, ...(redirectUri === undefined ? {} : { redirect_uri: redirectUri }) }, timeoutMs: 30_000 },
    label,
    'the sign-in',
  );
  const token = str(got['access_token']);
  if (token === undefined) throw new Trouble('refused', `${label} handed back no token for the sign-in.`);
  return { token, expiresInSeconds: num(got['expires_in']) };
}

export async function longLived(graph: Graph, app: MetaApp, token: string, label: string): Promise<string> {
  const got = await graph.object(
    { method: 'GET', path: '/oauth/access_token', query: { grant_type: 'fb_exchange_token', client_id: app.appId, client_secret: app.appSecret, fb_exchange_token: token }, timeoutMs: 30_000 },
    label,
    'the long-lived sign-in',
  );
  return str(got['access_token']) ?? token;
}

export async function grantedScopes(graph: Graph, app: MetaApp, token: string, label: string): Promise<{ scope: string; targets: string[] }[]> {
  const got = await graph.object({ method: 'GET', path: '/debug_token', query: { input_token: token, access_token: appToken(app) }, timeoutMs: 30_000 }, label, 'reading what the sign-in granted');
  const data = obj(got['data']);
  if (data['is_valid'] === false) throw new Trouble('revoked', `${label} says the sign-in is no longer valid. Sign in again.`);
  const granular = Array.isArray(data['granular_scopes']) ? data['granular_scopes'].map(obj) : [];
  const scopes = Array.isArray(data['scopes']) ? data['scopes'].filter((s): s is string => typeof s === 'string') : [];
  const out = granular.map((g) => ({ scope: str(g['scope']) ?? '', targets: Array.isArray(g['target_ids']) ? g['target_ids'].filter((t): t is string => typeof t === 'string') : [] }));
  for (const scope of scopes) if (!out.some((g) => g.scope === scope)) out.push({ scope, targets: [] });
  return out;
}
