// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { randomBytes } from 'node:crypto';
import { SignJWT, exportJWK, generateKeyPair, type JWK, type CryptoKey } from 'jose';
import type { Driver } from './drivers.ts';
import type { FakeHttp } from './fakes-http.ts';

export interface IdpClaims {
  sub: string;
  email?: string;
  email_verified?: boolean;
  aud?: string | string[];
  azp?: string;
  iss?: string;
}

export interface FakeIdp {
  issuer: string;
  code(clientId: string, claims: IdpClaims, options?: { rogue?: boolean }): string;
  readonly exchanged: { code: string; clientId: string | null; status: number }[];
}

interface Minted {
  clientId: string;
  claims: IdpClaims;
  rogue: boolean;
  used: boolean;
  standing?: true;
}

export interface IdpWorld {
  fakes: { http: Pick<FakeHttp, 'serve'> };
  clock: { now(): number };
}

type Key = { privateKey: CryptoKey; jwk: JWK };

async function newKey(kid: string): Promise<Key> {
  const { privateKey, publicKey } = await generateKeyPair('RS256', { extractable: true });
  return { privateKey, jwk: { ...(await exportJWK(publicKey)), kid, alg: 'RS256', use: 'sig' } };
}

export function fakeIdp(h: IdpWorld, host: string, standing: Readonly<Record<string, { clientId: string; claims: IdpClaims }>> = {}): FakeIdp {
  const issuer = `https://${host}`;
  const keys = Promise.all([newKey(`${host}-1`), newKey(`${host}-1`)]);
  const codes = new Map<string, Minted>(Object.entries(standing).map(([code, m]) => [code, { ...m, rogue: false, used: false, standing: true as const }]));
  const exchanged: FakeIdp['exchanged'] = [];
  const sign = async (minted: Minted): Promise<string> => {
    const at = Math.floor(h.clock.now() / 1000);
    const { aud = minted.clientId, azp = minted.clientId, iss = issuer, ...rest } = minted.claims;
    const [key, rogue] = await keys;
    const signer = minted.rogue ? rogue : key;
    return new SignJWT({ ...rest, azp })
      .setProtectedHeader({ alg: 'RS256', kid: signer.jwk.kid ?? '', typ: 'JWT' })
      .setIssuer(iss)
      .setAudience(aud)
      .setSubject(minted.claims.sub)
      .setIssuedAt(at)
      .setExpirationTime(at + 300)
      .sign(signer.privateKey);
  };
  h.fakes.http.serve(host, async (request) => {
    const url = new URL(request.url);
    if (request.method === 'GET' && url.pathname === '/.well-known/openid-configuration') {
      return {
        status: 200,
        headers: { 'content-type': 'application/json' },
        body: {
          issuer,
          authorization_endpoint: `${issuer}/authorize`,
          token_endpoint: `${issuer}/token`,
          jwks_uri: `${issuer}/keys`,
          response_types_supported: ['code'],
          subject_types_supported: ['public'],
          id_token_signing_alg_values_supported: ['RS256'],
        },
      };
    }
    if (request.method === 'GET' && url.pathname === '/keys') return { status: 200, headers: { 'content-type': 'application/json' }, body: { keys: [(await keys)[0].jwk] } };
    if (request.method === 'POST' && url.pathname === '/token') {
      const form = new URLSearchParams(await request.text());
      const code = form.get('code') ?? '';
      const clientId = form.get('client_id');
      const minted = codes.get(code);
      if (!minted || minted.used || clientId !== minted.clientId || form.get('grant_type') !== 'authorization_code') {
        exchanged.push({ code, clientId, status: 400 });
        return { status: 400, headers: { 'content-type': 'application/json' }, body: { error: 'invalid_grant' } };
      }
      if (!minted.standing) minted.used = true;
      exchanged.push({ code, clientId, status: 200 });
      return { status: 200, headers: { 'content-type': 'application/json' }, body: { access_token: randomBytes(16).toString('hex'), token_type: 'Bearer', expires_in: 300, id_token: await sign(minted) } };
    }
    return { status: 404 };
  });
  return {
    issuer,
    code(clientId, claims, options = {}) {
      const code = randomBytes(18).toString('base64url');
      codes.set(code, { clientId, claims, rogue: options.rogue === true, used: false });
      return code;
    },
    exchanged,
  };
}

export async function proveDomains(h: { fakes: { dns: { publish(records: { type: 'TXT'; host: string; value: string }[]): void } } }, owner: Pick<Driver, 'call'>, id: string): Promise<void> {
  const listed = await owner.call('auth.sso.list', {});
  if (!listed.ok) throw new Error(`listing the connection: ${JSON.stringify(listed.error)}`);
  const { connections } = listed.data as { connections: { id: string; domains: { record: { name: string; value: string } }[] }[] };
  h.fakes.dns.publish((connections.find((c) => c.id === id)?.domains ?? []).map(({ record }) => ({ type: 'TXT' as const, host: record.name, value: record.value })));
  const checked = await owner.call('auth.sso.check', { id });
  if (!checked.ok) throw new Error(`checking the connection's domains: ${JSON.stringify(checked.error)}`);
}
