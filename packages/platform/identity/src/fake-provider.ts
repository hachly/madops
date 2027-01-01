// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { randomBytes, randomUUID } from 'node:crypto';
import {
  SignJWT,
  createLocalJWKSet,
  errors,
  exportJWK,
  generateKeyPair,
  type CryptoKey,
  type JSONWebKeySet,
  type JWTVerifyGetKey,
} from 'jose';
import { issuerForHost, type OidcProvider } from './provider.ts';

export interface FakeIssueOptions {
  host: string;
  clientId: string;
  subject: string;
  audience: readonly string[];
  lifetimeSeconds?: number;
}

export interface FakeTokens {
  accessToken: string;
  refreshToken: string;
  expiresAt: number;
}

export interface FakeOidcProvider extends OidcProvider {
  addInstance(hosts: readonly string[]): Promise<string>;
  addHost(instanceId: string, host: string): void;
  removeHost(host: string): void;
  issue(options: FakeIssueOptions): Promise<FakeTokens>;
  issueOpaque(options: Omit<FakeIssueOptions, 'audience'>): string;
  refresh(options: { host: string; clientId: string; refreshToken: string }): Promise<FakeTokens | null>;
  jwks(issuer: string): JSONWebKeySet | null;
  setRefreshOnAnyHost(on: boolean): void;
  revokeSubject(options: { subject: string }): void;
}

export interface FakeOidcProviderOptions {
  now?: () => number;
  refreshOnAnyHost?: boolean;
}

interface Instance {
  id: string;
  kid: string;
  privateKey: CryptoKey;
  jwks: JSONWebKeySet;
  getKey: JWTVerifyGetKey;
}

interface Grant {
  instanceId: string;
  host: string;
  clientId: string;
  subject: string;
  audience: readonly string[];
}

const DEFAULT_LIFETIME_SECONDS = 3600;

export function createFakeOidcProvider(options: FakeOidcProviderOptions = {}): FakeOidcProvider {
  const now = options.now ?? Date.now;
  let refreshOnAnyHost = options.refreshOnAnyHost ?? false;
  const instances = new Map<string, Instance>();
  const hosts = new Map<string, Instance>();
  const refreshTokens = new Map<string, Grant>();

  const seconds = () => Math.floor(now() / 1000);

  function forIssuer(issuer: string): Instance | null {
    const prefix = 'https://';
    if (!issuer.startsWith(prefix)) return null;
    return hosts.get(issuer.slice(prefix.length)) ?? null;
  }

  function forHost(host: string): Instance {
    const instance = hosts.get(host);
    if (!instance) throw new Error(`the fake provider serves no host ${host}`);
    return instance;
  }

  function addHost(instanceId: string, host: string): void {
    const instance = instances.get(instanceId);
    if (!instance) throw new Error(`no fake instance ${instanceId}`);
    if (hosts.has(host)) throw new Error(`the fake provider already serves ${host}`);
    hosts.set(host, instance);
  }

  async function sign(grant: Grant, lifetimeSeconds: number): Promise<FakeTokens> {
    const instance = forHost(grant.host);
    const issuedAt = seconds();
    const expiresAt = issuedAt + lifetimeSeconds;
    const accessToken = await new SignJWT({ client_id: grant.clientId })
      .setProtectedHeader({ alg: 'RS256', typ: 'JWT', kid: instance.kid })
      .setIssuer(issuerForHost(grant.host))
      .setSubject(grant.subject)
      .setAudience([...grant.audience])
      .setIssuedAt(issuedAt)
      .setNotBefore(issuedAt)
      .setExpirationTime(expiresAt)
      .setJti(randomUUID())
      .sign(instance.privateKey);
    const refreshToken = randomBytes(32).toString('base64url');
    refreshTokens.set(refreshToken, grant);
    return { accessToken, refreshToken, expiresAt };
  }

  return {
    async addInstance(instanceHosts) {
      const { publicKey, privateKey } = await generateKeyPair('RS256', { extractable: true });
      const kid = randomUUID();
      const jwks: JSONWebKeySet = { keys: [{ ...(await exportJWK(publicKey)), kid, alg: 'RS256', use: 'sig' }] };
      const instance: Instance = { id: randomUUID(), kid, privateKey, jwks, getKey: createLocalJWKSet(jwks) };
      instances.set(instance.id, instance);
      for (const host of instanceHosts) addHost(instance.id, host);
      return instance.id;
    },

    addHost,

    removeHost(host) {
      hosts.delete(host);
    },

    async issue({ lifetimeSeconds = DEFAULT_LIFETIME_SECONDS, ...rest }) {
      const instance = forHost(rest.host);
      return await sign({ ...rest, instanceId: instance.id }, lifetimeSeconds);
    },

    issueOpaque({ host }) {
      forHost(host);
      return randomBytes(32).toString('base64url');
    },

    async refresh({ host, clientId, refreshToken }) {
      const grant = refreshTokens.get(refreshToken);
      const instance = hosts.get(host);
      if (!grant || !instance || grant.clientId !== clientId || !hosts.has(grant.host)) return null;
      const sameHost = grant.host === host;
      if (!sameHost && !(refreshOnAnyHost && instance.id === grant.instanceId)) return null;
      refreshTokens.delete(refreshToken);
      return sign({ ...grant, host }, DEFAULT_LIFETIME_SECONDS);
    },

    jwks(issuer) {
      return forIssuer(issuer)?.jwks ?? null;
    },

    keys(issuer) {
      return (header, token) => {
        const instance = forIssuer(issuer);
        if (!instance) throw new errors.JWKSNoMatchingKey();
        return instance.getKey(header, token);
      };
    },

    setRefreshOnAnyHost(on) {
      refreshOnAnyHost = on;
    },

    revokeSubject({ subject }) {
      for (const [token, grant] of refreshTokens) if (grant.subject === subject) refreshTokens.delete(token);
    },
  };
}
