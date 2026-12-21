// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { createHash, randomBytes } from 'node:crypto';

export const RELAY_CONNECT_PATH = '/connect';
export const RELAY_EXCHANGE_PATH = '/v1/connect/exchange';

const CODE_MS = 5 * 60_000;
const UNRESERVED = /^[A-Za-z0-9._~-]+$/;
const isState = (value: string) => value.length >= 8 && value.length <= 512 && UNRESERVED.test(value);
const isVerifier = (value: string) => value.length >= 43 && value.length <= 128 && UNRESERVED.test(value);

export interface Connected {
  installId: string;
  key: { id: string; secret: string };
  level: string;
}

export function pkceChallenge(verifier: string): string {
  return createHash('sha256').update(verifier, 'ascii').digest('base64url');
}

export function redirectAllowed(redirectUri: string): boolean {
  let url: URL;
  try {
    url = new URL(redirectUri);
  } catch {
    return false;
  }
  if (url.username !== '' || url.password !== '' || url.hash !== '' || redirectUri.includes('#')) return false;
  if (url.protocol === 'https:') return true;
  const host = url.hostname;
  return url.protocol === 'http:' && (host === 'localhost' || host === '127.0.0.1' || host === '[::1]' || host.endsWith('.localhost'));
}

export interface ConnectOptions {
  issue: (ask: { redirectUri: string }) => Promise<Connected> | Connected;
  agree?: (ask: { redirectUri: string }) => Promise<boolean> | boolean;
  now?: () => number;
}

export function createConnect(options: ConnectOptions): { fetch(request: Request): Promise<Response | null> } {
  const now = options.now ?? Date.now;
  const codes = new Map<string, { challenge: string; redirectUri: string; until: number }>();
  const refusal = (reason: string) => Response.json({ reason }, { status: 400, headers: { 'cache-control': 'no-store' } });
  return {
    async fetch(request) {
      const url = new URL(request.url);
      if (request.method === 'GET' && url.pathname.endsWith(RELAY_CONNECT_PATH)) {
        const redirectUri = url.searchParams.get('redirect_uri') ?? '';
        const state = url.searchParams.get('state') ?? '';
        const challenge = url.searchParams.get('code_challenge') ?? '';
        if (!redirectAllowed(redirectUri)) return refusal('redirect_uri is not an address the relay sends a browser back to.');
        if (!isState(state)) return refusal('state is 8 to 512 characters of A-Z a-z 0-9 . _ ~ -.');
        if (url.searchParams.get('code_challenge_method') !== 'S256' || !/^[A-Za-z0-9_-]{43}$/.test(challenge)) return refusal('code_challenge is the S256 challenge of a verifier.');
        const back = new URL(redirectUri);
        back.searchParams.set('state', state);
        if (await (options.agree ?? (() => true))({ redirectUri })) {
          const code = randomBytes(32).toString('base64url');
          codes.set(code, { challenge, redirectUri, until: now() + CODE_MS });
          back.searchParams.set('code', code);
        } else {
          back.searchParams.set('error', 'access_denied');
        }
        return new Response(null, { status: 302, headers: { location: back.toString(), 'cache-control': 'no-store' } });
      }
      if (request.method === 'POST' && url.pathname.endsWith(RELAY_EXCHANGE_PATH)) {
        const body = (await request.json().catch(() => null)) as { code?: unknown; code_verifier?: unknown; redirect_uri?: unknown } | null;
        const code = typeof body?.code === 'string' ? body.code : '';
        const asked = codes.get(code);
        codes.delete(code);
        const verifier = typeof body?.code_verifier === 'string' ? body.code_verifier : '';
        if (!asked || asked.until < now() || body?.redirect_uri !== asked.redirectUri || !isVerifier(verifier) || pkceChallenge(verifier) !== asked.challenge) {
          return refusal('The code is not one the relay gave for this connect, or it was used or is more than 5 minutes old. Click Connect again.');
        }
        const made = await options.issue({ redirectUri: asked.redirectUri });
        return Response.json({ install_id: made.installId, key: made.key, level: made.level }, { headers: { 'cache-control': 'no-store' } });
      }
      return null;
    },
  };
}
