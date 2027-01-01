// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { JWTVerifyGetKey } from 'jose';

export interface OidcProvider {
  keys(issuer: string): JWTVerifyGetKey;
}

export interface PasswordService {
  checkPassword(host: string, email: string, password: string): Promise<boolean>;
  addPerson(host: string, email: string, password: string): Promise<{ subject: string }>;
  addPersonOf?(accountId: string, email: string, password: string): Promise<{ subject: string }>;
  removePerson?(host: string, email: string): Promise<void>;
  endSessions?(host: string, email: string): Promise<void>;
  setActive?(host: string, email: string, active: boolean): Promise<void>;
  setName?(host: string, email: string, name: { firstName: string; lastName: string; displayName: string }): Promise<void>;
  addAuthenticator(host: string, email: string): Promise<{ secret: string }>;
  addRecoveryCodes(host: string, email: string): Promise<{ codes: string[] }>;
  checkSecondFactor(host: string, email: string, code: string): Promise<'passed' | 'wrong' | 'paused'>;
  removeAuthenticator?(host: string, email: string): Promise<void>;
  removeRecoveryCodes?(host: string, email: string): Promise<void>;
  removePasskeys?(host: string, email: string, which: { passkeyId: string } | { keep: readonly string[] }): Promise<void>;
  addIdentityProvider(host: string, provider: { issuer: string; clientId: string; clientSecret: string }): Promise<{ id: string }>;
  signInExternally(host: string, provider: string, code: string): Promise<{ email: string } | null>;
  linkExternal(host: string, email: string, provider: 'google' | 'microsoft' | 'apple', code: string): Promise<boolean>;
  identifyExternally?(host: string, provider: 'google' | 'microsoft' | 'apple', code: string): Promise<{ email: string; name: string | null; verified: boolean } | null>;
  socialProviders?(host: string): Promise<('google' | 'microsoft' | 'apple')[]>;
  startExternal?(host: string, provider: string, urls: { success: string; failure: string }): Promise<{ url: string } | null>;
  startPasskeyCheck?(host: string, email: string): Promise<{ session: string; options: unknown } | null>;
  startPasskey?(host: string, email: string): Promise<{ passkeyId: string; options: unknown } | null>;
  addPasskey(host: string, email: string, registration: unknown): Promise<boolean>;
  checkPasskey(host: string, email: string, assertion: unknown): Promise<boolean>;
  refuse?(host: string): Promise<void>;
  authRequest?(host: string, id: string): Promise<{ clientId: string; redirectUri?: string } | null>;
  finishSignIn?(host: string, id: string, email: string): Promise<{ callbackUrl: string } | null>;
  finishSignInVouched?(host: string, id: string, email: string): Promise<{ callbackUrl: string } | null>;
}

export function issuedTo(claims: { readonly aud?: unknown; readonly azp?: unknown }, clientId: string): boolean {
  const aud = typeof claims.aud === 'string' ? [claims.aud] : Array.isArray(claims.aud) ? claims.aud.filter((a): a is string => typeof a === 'string') : [];
  if (clientId === '' || !aud.includes(clientId)) return false;
  if (claims.azp !== undefined || aud.length > 1) return claims.azp === clientId;
  return true;
}

export class SignInRefusal extends Error {
  override name = 'SignInRefusal';
}

export function issuerForHost(host: string): string {
  return `https://${host}`;
}

export function protectedResourceMetadata(host: string, resourceName?: string, tools?: string | null): Record<string, unknown> {
  const issuer = issuerForHost(host);
  const surface = tools === 'lean' || tools === 'code' ? `?tools=${tools}` : '';
  return {
    resource: `${issuer}/mcp${surface}`,
    authorization_servers: [issuer],
    bearer_methods_supported: ['header'],
    scopes_supported: ['openid', 'profile', 'email', 'offline_access'],
    ...(resourceName === undefined ? {} : { resource_name: resourceName }),
  };
}

export function signInEndpoints(host: string): { issuer: string; authorization: string; token: string; keys: string; discovery: string } {
  const issuer = issuerForHost(host);
  return {
    issuer,
    authorization: `${issuer}/oauth/v2/authorize`,
    token: `${issuer}/oauth/v2/token`,
    keys: `${issuer}/oauth/v2/keys`,
    discovery: `${issuer}/.well-known/openid-configuration`,
  };
}

export interface AppClient {
  host: string;
  clientId: string;
  name: string;
  secretHash: string;
  redirectUris: readonly string[];
}

export interface AppClientService {
  put(client: AppClient): Promise<{ clientId: string } | void>;
  remove(client: { host: string; clientId: string }): Promise<void>;
}
