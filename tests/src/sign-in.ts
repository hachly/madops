// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { createHash, randomBytes, randomUUID, timingSafeEqual } from 'node:crypto';
import { SignInRefusal, issuedTo, issuerForHost, signInEndpoints, zitadelSignIn, type AppClient, type AppClientService, type SignInPassThrough } from '@mados/identity';
import { verifyAuthenticationResponse, verifyRegistrationResponse, type AuthenticationResponseJSON, type RegistrationResponseJSON, type WebAuthnCredential } from '@simplewebauthn/server';
import { createLocalJWKSet, jwtVerify, type JSONWebKeySet } from 'jose';
import { Secret, TOTP } from 'otpauth';
import type pg from 'pg';
import type { Harness } from './boot.ts';
import { restDriver, type Driver, type Outcome } from './drivers.ts';

export const SIGN_IN_PATHS = {
  authorization: new URL(signInEndpoints('host.invalid').authorization).pathname,
  token: new URL(signInEndpoints('host.invalid').token).pathname,
} as const;

export const REVOKE_PATH = '/oauth/v2/revoke';

export const STAND_IN_ORIGIN = 'https://sign-in-service.harness.internal';

const INSTANCE_HEADER = 'x-mados-instance-host';
const PUBLIC_HOST_HEADER = 'x-mados-public-host';

export const SOCIAL = {
  google: { issuer: 'https://accounts.google.com', clientId: 'sign-in-service.apps.googleusercontent.com', clientSecret: 'sign-in-service-google-secret' },
  microsoft: { issuer: 'https://login.microsoftonline.com/common/v2.0', clientId: 'sign-in-service-microsoft', clientSecret: 'sign-in-service-microsoft-secret' },
  apple: { issuer: 'https://appleid.apple.com', clientId: 'com.sign-in-service', clientSecret: 'sign-in-service-apple-secret' },
} as const;

const CODE_LIFETIME_MS = 60_000;

export const LOCKOUT_AFTER = 5;
export const LOCKOUT_MS = 5 * 60_000;

const totpOf = (secret: string) => new TOTP({ secret: Secret.fromBase32(secret), algorithm: 'SHA1', digits: 6, period: 30 });

export interface SignInService {
  setPassword(user: string, password?: string): string;
  setPasswordFor(accountId: string, email: string, password: string): void;
  checkPassword(host: string, email: string, password: string): Promise<boolean>;
  page(host: string): Driver;
  open(link: string): Promise<{ status: number; text: string }>;
  acceptInvitation(link: string, password: string): Promise<{ status: number; text: string }>;
  addAuthenticator(host: string, email: string): Promise<{ secret: string }>;
  addRecoveryCodes(host: string, email: string): Promise<{ codes: string[] }>;
  checkSecondFactor(host: string, email: string, code: string): Promise<'passed' | 'wrong' | 'paused'>;
  removeAuthenticator(host: string, email: string): Promise<void>;
  removeRecoveryCodes(host: string, email: string): Promise<void>;
  removePasskeys(host: string, email: string, which: { passkeyId: string } | { keep: readonly string[] }): Promise<void>;
  codeFor(secret: string): string;
  addIdentityProvider(host: string, provider: { issuer: string; clientId: string; clientSecret: string }): Promise<{ id: string }>;
  signInExternally(host: string, provider: string, code: string): Promise<{ email: string } | null>;
  identifyExternally(host: string, provider: 'google' | 'microsoft' | 'apple', code: string): Promise<{ email: string; name: string | null; verified: boolean } | null>;
  linkExternal(host: string, email: string, provider: 'google' | 'microsoft' | 'apple', code: string): Promise<boolean>;
  addPasskey(host: string, email: string, registration: unknown): Promise<boolean>;
  checkPasskey(host: string, email: string, assertion: unknown): Promise<boolean>;
  passkeyChallenge(host: string): string;
  startPasskey(host: string, email: string): Promise<{ passkeyId: string; options: unknown } | null>;
  startPasskeyCheck(host: string, email: string): Promise<{ session: string; options: unknown } | null>;
  socialProviders(host: string): Promise<('google' | 'microsoft' | 'apple')[]>;
  readonly social: Readonly<Record<'google' | 'microsoft' | 'apple', { issuer: string; clientId: string; clientSecret: string }>>;
  redirectUri(host: string): string;
  addPerson(account: string, email: string, password: string): Promise<{ id: string }>;
  refuse(host: string): Promise<void>;
  authRequest(host: string, id: string): Promise<{ clientId: string; redirectUri?: string } | null>;
  finishSignIn(host: string, id: string, email: string): Promise<{ callbackUrl: string } | null>;
  finishSignInVouched(host: string, id: string, email: string): Promise<{ callbackUrl: string } | null>;
  finishMemberSignIn(id: string, member: { accountId: string; brandId: string; subject: string }): Promise<{ callbackUrl: string } | null>;
  registerClient(host: string, redirectUris: readonly string[]): Promise<{ clientId: string }>;
  readonly appClients: AppClientService;
  appClientsOn(host: string): ReadonlyMap<string, AppClient>;
  authorize(request: Request, host?: string): Promise<Response>;
  token(request: Request, host?: string): Promise<Response>;
  revoke(request: Request, host?: string): Promise<Response>;
  serve(request: Request): Promise<Response>;
  removePerson(host: string, email: string): Promise<void>;
  setActive(host: string, email: string, active: boolean): Promise<void>;
  setName(host: string, email: string, name: { firstName: string; lastName: string; displayName: string }): Promise<void>;
  nameOf(accountId: string, email: string): { firstName: string; lastName: string; displayName: string } | null;
}

interface Code {
  host: string;
  clientId: string;
  redirectUri: string;
  subject: string;
  scope: string;
  challenge: { value: string; method: 'S256' | 'plain' } | null;
  expiresAt: number;
  firstParty?: { audience: string };
}

interface AuthRequest {
  host: string;
  accountId: string;
  clientId: string;
  audience: string;
  redirectUri: string;
  scope: string;
  state: string | null;
  challenge: string;
  done: boolean;
}

const HOLD_MS = 60_000;

const sha256hex = (text: string) => createHash('sha256').update(text).digest('hex');
const same = (a: string, b: string) => a.length === b.length && timingSafeEqual(Buffer.from(a), Buffer.from(b));

function oauthJson(status: number, body: Record<string, unknown>, extra: Record<string, string> = {}): Response {
  return new Response(JSON.stringify(body), { status, headers: { 'content-type': 'application/json', 'cache-control': 'no-store', pragma: 'no-cache', ...extra } });
}
const oauthError = (status: number, error: string, description: string, extra: Record<string, string> = {}) => oauthJson(status, { error, error_description: description }, extra);

const services = new WeakMap<Harness, SignInService>();

export function hashable(password: string): string {
  if (Buffer.byteLength(password) > 72) throw new Error('Zitadel answered 500 to POST /v2/users/human: bcrypt: password length exceeds 72 bytes ()');
  return password;
}

export function newPassword(): string {
  return `pw-${randomBytes(9).toString('base64url')}`;
}

export async function enrolApp(h: Harness, person: Driver, proof?: string): Promise<{ secret: string; outcome: Outcome }> {
  const started = await person.call('auth.mfa.enrol', { method: 'authenticator', ...(proof === undefined ? {} : { proof }) });
  if (!started.ok) return { secret: '', outcome: started };
  const { secret, setUp } = started.data as { secret: string; setUp: string };
  return { secret, outcome: await person.call('auth.mfa.enrol', { method: 'authenticator', setUp, code: signIn(h).codeFor(secret) }) };
}

export function signIn(h: Harness): SignInService {
  const known = services.get(h);
  if (known) return known;
  const passwords = new Map<string, string>();
  const authenticators = new Map<string, string>();
  const recoveryCodes = new Map<string, Set<string>>();
  const wrongCodes = new Map<string, { count: number; pausedUntil: number }>();
  const identityProviders = new Map<string, { accountId: string; issuer: string; clientId: string; clientSecret: string; tokenEndpoint: string; jwksUri: string }>();
  const socialLinks = new Map<string, string>();
  const passkeys = new Map<string, WebAuthnCredential[]>();
  const passkeyIds = new Map<string, string>();
  const challenges = new Set<string>();
  const outside = async (url: string, init: RequestInit = {}): Promise<Response> => {
    const target = new URL(url);
    if (target.protocol !== 'https:') throw new SignInRefusal('the provider must be reached over https');
    const [address] = await h.fakes.http.lookup(target.hostname);
    if (address === undefined) throw new SignInRefusal(`${target.hostname} does not resolve`);
    return h.fakes.http.send(address, new Request(url, init));
  };
  const discover = async (issuer: string): Promise<{ tokenEndpoint: string; jwksUri: string }> => {
    const base = issuer.replace(/\/+$/, '');
    let doc: Record<string, unknown>;
    try {
      const answer = await outside(`${base}/.well-known/openid-configuration`, { headers: { accept: 'application/json' } });
      if (!answer.ok) throw new SignInRefusal(`its discovery document answered ${answer.status}`);
      doc = (await answer.json()) as Record<string, unknown>;
    } catch (error) {
      if (error instanceof SignInRefusal) throw error;
      throw new SignInRefusal(`its discovery document could not be read (${error instanceof Error ? error.message : String(error)})`);
    }
    const named = typeof doc['issuer'] === 'string' ? doc['issuer'].replace(/\/+$/, '') : null;
    if (named !== base) throw new SignInRefusal(`its discovery document names another issuer (${String(doc['issuer'])})`);
    const tokenEndpoint = doc['token_endpoint'];
    const jwksUri = doc['jwks_uri'];
    if (typeof tokenEndpoint !== 'string' || typeof jwksUri !== 'string' || typeof doc['authorization_endpoint'] !== 'string') throw new SignInRefusal('its discovery document lacks the authorization, token or keys endpoint');
    return { tokenEndpoint, jwksUri };
  };
  const exchange = async (host: string, provider: { issuer: string; clientId: string; clientSecret: string; tokenEndpoint: string; jwksUri: string }, code: string): Promise<Record<string, unknown> | null> => {
    try {
      const body = new URLSearchParams({ grant_type: 'authorization_code', code, redirect_uri: service.redirectUri(host), client_id: provider.clientId, client_secret: provider.clientSecret });
      const answer = await outside(provider.tokenEndpoint, { method: 'POST', headers: { 'content-type': 'application/x-www-form-urlencoded', accept: 'application/json' }, body: body.toString() });
      if (!answer.ok) return null;
      const idToken = ((await answer.json()) as Record<string, unknown>)['id_token'];
      if (typeof idToken !== 'string') return null;
      const keys = await outside(provider.jwksUri, { headers: { accept: 'application/json' } });
      if (!keys.ok) return null;
      const { payload } = await jwtVerify(idToken, createLocalJWKSet((await keys.json()) as JSONWebKeySet), { issuer: provider.issuer.replace(/\/+$/, ''), audience: provider.clientId, currentDate: h.clock.date() });
      return issuedTo(payload, provider.clientId) ? payload : null;
    } catch {
      return null;
    }
  };
  const socialProvider = async (name: 'google' | 'microsoft' | 'apple') => {
    const conf = SOCIAL[name];
    return { ...conf, ...(await discover(conf.issuer)) };
  };
  const accountOfHost = async (host: string): Promise<string | null> => {
    const seeded = h.world.brands.find((b) => b.host === host);
    if (seeded) return seeded.accountId;
    const { rows } = await h.pools.migrator.query<{ account_id: string }>('SELECT account_id FROM identity.hosts WHERE host = $1 AND removed_at IS NULL', [host]);
    return rows[0]?.account_id ?? null;
  };
  const fetchLink = async (link: string, init: { method: string; body?: string }): Promise<{ status: number; text: string }> => {
    const url = new URL(link);
    const response = await h.fetch(url.toString(), {
      method: init.method,
      headers: { host: url.host, ...(init.body === undefined ? {} : { 'content-type': 'application/json' }) },
      ...(init.body === undefined ? {} : { body: init.body }),
    });
    return { status: response.status, text: await response.text() };
  };
  const clients = new Map<string, AppClient>();
  const codes = new Map<string, Code>();
  const refreshes = new Map<string, { scope: string; clientId: string; accountId: string | null; subject: string }>();
  const inactive = new Set<string>();
  const names = new Map<string, { firstName: string; lastName: string; displayName: string }>();
  const keep = async (refreshToken: string, o: { host: string; scope: string; clientId: string; subject: string }) => {
    refreshes.set(refreshToken, { scope: o.scope, clientId: o.clientId, accountId: await accountOfHost(o.host), subject: o.subject });
  };
  const renew = async (host: string, clientId: string, old: string): Promise<Response> => {
    const held = refreshes.get(old);
    if (held === undefined || held.clientId !== clientId) return oauthError(400, 'invalid_grant', 'the refresh token is not valid here');
    if (inactive.has(`${held.accountId} ${held.subject}`)) return oauthError(400, 'invalid_grant', 'Errors.User.NotActive');
    const fresh = await h.provider.refresh({ host, clientId, refreshToken: old });
    if (!fresh) return oauthError(400, 'invalid_grant', 'the refresh token is not valid here');
    refreshes.delete(old);
    refreshes.set(fresh.refreshToken, held);
    return oauthJson(200, { access_token: fresh.accessToken, token_type: 'Bearer', expires_in: Math.max(0, fresh.expiresAt - Math.floor(h.clock.now() / 1000)), scope: held.scope, refresh_token: fresh.refreshToken });
  };
  const authRequests = new Map<string, AuthRequest>();
  const dynamicClients = new Map<string, { accountId: string; redirectUris: string[] }>();
  const passedUntil = new Map<string, number>();
  const passed = async (host: string, email: string) => {
    const accountId = await accountOfHost(host);
    if (accountId !== null) passedUntil.set(`${accountId} ${email.trim().toLowerCase()}`, h.clock.now() + HOLD_MS);
  };
  const firstParty = async (host: string, clientId: string): Promise<{ surface: string; audience: string } | null> => {
    const dynamic = dynamicClients.get(clientId);
    if (dynamic !== undefined) return dynamic.accountId === (await accountOfHost(host)) ? { surface: 'mcp', audience: clientId } : null;
    const { rows } = await h.pools.migrator.query<{ surface: string; audience: string }>('SELECT surface, audience FROM identity.host_client($1, $2)', [host, clientId]);
    const found = rows[0];
    return found && (found.surface === 'web' || found.surface === 'cli' || found.surface === 'portal') ? found : null;
  };
  const firstPartyRedirect = (host: string, surface: string, uri: string, clientId = ''): boolean => {
    if (surface === 'mcp') return dynamicClients.get(clientId)?.redirectUris.includes(uri) === true;
    if (surface === 'cli') return /^http:\/\/127\.0\.0\.1(:\d{1,5})?\/callback$/.test(uri);
    return uri === `https://${host}/sign-in/callback`;
  };
  const hostOf = (request: Request) => (request.headers.get('host') ?? new URL(request.url).host).toLowerCase();
  const serves = async (host: string): Promise<boolean> => {
    const { rows } = await h.pools.migrator.query<{ ok: boolean }>(`SELECT EXISTS (SELECT 1 FROM identity.hosts WHERE host = $1 AND kind = 'app' AND removed_at IS NULL) AS ok`, [host]);
    return rows[0]?.ok === true;
  };
  const person = async (request: Request, host: string): Promise<string | null> => {
    const bearer = /^Bearer\s+(\S+)\s*$/i.exec(request.headers.get('authorization') ?? '')?.[1];
    if (!bearer) return null;
    const issuer = issuerForHost(host);
    try {
      const { payload } = await jwtVerify(bearer, h.provider.keys(issuer), { issuer, algorithms: ['RS256'], currentDate: h.clock.date() });
      return typeof payload.sub === 'string' ? payload.sub : null;
    } catch {
      return null;
    }
  };
  const clientOf = (request: Request, host: string, form: URLSearchParams): AppClient | Response => {
    const basic = /^Basic\s+([A-Za-z0-9+/=]+)\s*$/i.exec(request.headers.get('authorization') ?? '')?.[1];
    let id: string | null = form.get('client_id');
    let secret: string | null = form.get('client_secret');
    if (basic) {
      const decoded = Buffer.from(basic, 'base64').toString('utf8');
      const colon = decoded.indexOf(':');
      const part = (text: string) => {
        try {
          return decodeURIComponent(text.replace(/\+/g, ' '));
        } catch {
          return null;
        }
      };
      id = colon < 0 ? null : part(decoded.slice(0, colon));
      secret = colon < 0 ? null : part(decoded.slice(colon + 1));
    }
    const challenge = basic ? { 'www-authenticate': 'Basic realm="token"' } : {};
    const client = id === null ? undefined : clients.get(`${host} ${id}`);
    if (!client || secret === null || !same(sha256hex(secret), client.secretHash)) return oauthError(401, 'invalid_client', 'client authentication failed', challenge);
    return client;
  };
  const tokens = async (client: AppClient, subject: string, scope: string): Promise<Response> => {
    const issued = await h.provider.issue({ host: client.host, clientId: client.clientId, subject, audience: [client.clientId] });
    const offline = scope.split(' ').includes('offline_access');
    if (offline) await keep(issued.refreshToken, { host: client.host, scope, clientId: client.clientId, subject });
    return oauthJson(200, {
      access_token: issued.accessToken,
      token_type: 'Bearer',
      expires_in: Math.max(0, issued.expiresAt - Math.floor(h.clock.now() / 1000)),
      scope,
      ...(offline ? { refresh_token: issued.refreshToken } : {}),
    });
  };

  const service: SignInService = {
    setPassword(user, password = newPassword()) {
      const u = h.world.user(user);
      passwords.set(`${u.accountId} ${u.email.toLowerCase()}`, password);
      return password;
    },
    setPasswordFor(accountId, email, password) {
      passwords.set(`${accountId} ${email.trim().toLowerCase()}`, hashable(password));
    },
    async checkPassword(host, email, password) {
      const accountId = await accountOfHost(host);
      const holds = accountId !== null && passwords.get(`${accountId} ${email.trim().toLowerCase()}`) === password;
      if (holds) await passed(host, email);
      return holds;
    },
    async addAuthenticator(host, email) {
      const accountId = await accountOfHost(host);
      if (accountId === null) throw new Error(`the sign-in service serves no host ${host}`);
      const secret = new Secret({ size: 20 }).base32;
      authenticators.set(`${accountId} ${email.trim().toLowerCase()}`, secret);
      return { secret };
    },
    async addRecoveryCodes(host, email) {
      const accountId = await accountOfHost(host);
      if (accountId === null) throw new Error(`the sign-in service serves no host ${host}`);
      const codes = Array.from({ length: 8 }, () => randomBytes(5).toString('hex'));
      recoveryCodes.set(`${accountId} ${email.trim().toLowerCase()}`, new Set(codes));
      return { codes };
    },
    async checkSecondFactor(host, email, code) {
      const accountId = await accountOfHost(host);
      const person = `${accountId} ${email.trim().toLowerCase()}`;
      const secret = accountId === null ? undefined : authenticators.get(person);
      const now = h.clock.now();
      const tries = wrongCodes.get(person) ?? { count: 0, pausedUntil: 0 };
      if (tries.pausedUntil > now) return 'paused';
      if (secret !== undefined && /^\d{6}$/.test(code.trim()) && totpOf(secret).validate({ token: code.trim(), timestamp: now, window: 1 }) !== null) {
        wrongCodes.delete(person);
        await passed(host, email);
        return 'passed';
      }
      if (accountId !== null && recoveryCodes.get(person)?.delete(code.trim().toLowerCase())) {
        wrongCodes.delete(person);
        await passed(host, email);
        return 'passed';
      }
      const count = tries.count + 1;
      wrongCodes.set(person, count >= LOCKOUT_AFTER ? { count: 0, pausedUntil: now + LOCKOUT_MS } : { count, pausedUntil: 0 });
      return 'wrong';
    },
    async removeAuthenticator(host, email) {
      const accountId = await accountOfHost(host);
      if (accountId === null) throw new Error(`the sign-in service serves no host ${host}`);
      authenticators.delete(`${accountId} ${email.trim().toLowerCase()}`);
    },
    async removeRecoveryCodes(host, email) {
      const accountId = await accountOfHost(host);
      if (accountId === null) throw new Error(`the sign-in service serves no host ${host}`);
      recoveryCodes.delete(`${accountId} ${email.trim().toLowerCase()}`);
    },
    async removePasskeys(host, email, which) {
      const accountId = await accountOfHost(host);
      if (accountId === null) throw new Error(`the sign-in service serves no host ${host}`);
      const mine = (key: string) => key.startsWith(`${accountId} `) && key.endsWith(` ${email.trim().toLowerCase()}`);
      const goes = (credential: WebAuthnCredential) => {
        const id = passkeyIds.get(credential.id);
        return 'passkeyId' in which ? id === which.passkeyId : id === undefined || !which.keep.includes(id);
      };
      for (const [key, made] of passkeys) if (mine(key)) passkeys.set(key, made.filter((credential) => !goes(credential)));
    },
    codeFor(secret) {
      return totpOf(secret).generate({ timestamp: h.clock.now() });
    },
    social: SOCIAL,
    redirectUri(host) {
      return `https://${host}/ui/login/login/externalidp/callback`;
    },
    async addIdentityProvider(host, provider) {
      const accountId = await accountOfHost(host);
      if (accountId === null) throw new Error(`the sign-in service serves no host ${host}`);
      const found = await discover(provider.issuer);
      const id = randomUUID();
      identityProviders.set(id, { accountId, issuer: provider.issuer, clientId: provider.clientId, clientSecret: provider.clientSecret, ...found });
      return { id };
    },
    async signInExternally(host, provider, code) {
      const accountId = await accountOfHost(host);
      if (accountId === null) return null;
      if (provider === 'google' || provider === 'microsoft' || provider === 'apple') {
        const claims = await socialProvider(provider).then((conf) => exchange(host, conf, code), () => null);
        const email = typeof claims?.['sub'] === 'string' ? socialLinks.get(`${accountId} ${provider} ${claims['sub']}`) : undefined;
        if (email !== undefined) await passed(host, email);
        return email === undefined ? null : { email };
      }
      const idp = identityProviders.get(provider);
      if (!idp || idp.accountId !== accountId) return null;
      const claims = await exchange(host, idp, code);
      const email = claims?.['email'];
      if (typeof email !== 'string' || claims?.['email_verified'] === false) return null;
      await passed(host, email);
      return { email: email.trim().toLowerCase() };
    },
    async identifyExternally(host, provider, code) {
      if ((await accountOfHost(host)) === null) return null;
      const claims = await socialProvider(provider).then((conf) => exchange(host, conf, code), () => null);
      const email = claims?.['email'];
      if (typeof email !== 'string') return null;
      const name = typeof claims?.['name'] === 'string' ? claims['name'] : null;
      return { email: email.trim().toLowerCase(), name, verified: claims?.['email_verified'] === true };
    },
    async linkExternal(host, email, provider, code) {
      const accountId = await accountOfHost(host);
      if (accountId === null) return false;
      const claims = await socialProvider(provider).then((conf) => exchange(host, conf, code), () => null);
      if (typeof claims?.['sub'] !== 'string') return false;
      socialLinks.set(`${accountId} ${provider} ${claims['sub']}`, email.trim().toLowerCase());
      return true;
    },
    async startPasskey(host, email) {
      const accountId = await accountOfHost(host);
      if (accountId === null) return null;
      const person = `${accountId} ${host} ${email.trim().toLowerCase()}`;
      return {
        passkeyId: randomBytes(8).toString('hex'),
        options: {
          publicKey: {
            challenge: service.passkeyChallenge(host),
            rp: { id: host.replace(/:\d+$/, ''), name: host },
            user: { id: Buffer.from(person).toString('base64url').slice(0, 64), name: email, displayName: email },
            pubKeyCredParams: [{ type: 'public-key', alg: -7 }, { type: 'public-key', alg: -257 }],
            authenticatorSelection: { residentKey: 'preferred', userVerification: 'preferred' },
            timeout: 60_000,
          },
        },
      };
    },
    async startPasskeyCheck(host, email) {
      const accountId = await accountOfHost(host);
      const made = accountId === null ? [] : (passkeys.get(`${accountId} ${host} ${email.trim().toLowerCase()}`) ?? []);
      if (made.length === 0) return null;
      const challenge = service.passkeyChallenge(host);
      return {
        session: randomBytes(16).toString('base64url'),
        options: { publicKey: { challenge, rpId: host.replace(/:\d+$/, ''), allowCredentials: made.map((c) => ({ type: 'public-key', id: c.id })), userVerification: 'preferred', timeout: 60_000 } },
      };
    },
    socialProviders() {
      return Promise.resolve(['google', 'microsoft', 'apple'] as ('google' | 'microsoft' | 'apple')[]);
    },
    passkeyChallenge(host) {
      const challenge = Buffer.from(`${randomBytes(24).toString('hex')}.${host}`).toString('base64url');
      challenges.add(challenge);
      return challenge;
    },
    async addPasskey(host, email, registration) {
      const accountId = await accountOfHost(host);
      if (accountId === null) return false;
      try {
        const given = registration as { credential?: unknown } | null;
        const verified = await verifyRegistrationResponse({
          response: (given !== null && typeof given === 'object' && 'credential' in given ? given.credential : registration) as RegistrationResponseJSON,
          expectedChallenge: (challenge) => challenges.delete(challenge),
          expectedOrigin: `https://${host}`,
          expectedRPID: host.replace(/:\d+$/, ''),
          requireUserVerification: false,
        });
        if (!verified.verified) return false;
        const person = `${accountId} ${host} ${email.trim().toLowerCase()}`;
        passkeys.set(person, [...(passkeys.get(person) ?? []), verified.registrationInfo.credential]);
        const passkeyId = given !== null && typeof given === 'object' && 'passkeyId' in given ? (given as { passkeyId?: unknown }).passkeyId : undefined;
        if (typeof passkeyId === 'string') passkeyIds.set(verified.registrationInfo.credential.id, passkeyId);
        return true;
      } catch {
        return false;
      }
    },
    async checkPasskey(host, email, assertion) {
      const accountId = await accountOfHost(host);
      if (accountId === null) return false;
      const person = `${accountId} ${host} ${email.trim().toLowerCase()}`;
      const given = assertion as { credential?: unknown } | null;
      const response = (given !== null && typeof given === 'object' && 'credential' in given ? given.credential : assertion) as AuthenticationResponseJSON;
      const credential = (passkeys.get(person) ?? []).find((c) => c.id === response?.id);
      if (!credential) return false;
      try {
        const verified = await verifyAuthenticationResponse({
          response,
          expectedChallenge: (challenge) => challenges.delete(challenge),
          expectedOrigin: `https://${host}`,
          expectedRPID: host.replace(/:\d+$/, ''),
          credential,
          requireUserVerification: false,
        });
        if (!verified.verified) return false;
        credential.counter = verified.authenticationInfo.newCounter;
        await passed(host, email);
        return true;
      } catch {
        return false;
      }
    },
    page(host) {
      return restDriver({ registry: h.registry, client: h.client, fetch: h.fetch, host, subAccountId: null, token: () => Promise.resolve(null) });
    },
    open(link) {
      return fetchLink(link, { method: 'GET' });
    },
    async acceptInvitation(link, password) {
      const opened = await fetchLink(link, { method: 'GET' });
      if (opened.status >= 400) return opened;
      const accepted = await fetchLink(link, { method: 'POST', body: JSON.stringify({ password }) });
      if (accepted.status < 400) {
        const accountId = await accountOfHost(new URL(link).host);
        const email = /[^\s"'<>@]+@[^\s"'<>@]+\.[a-z]{2,}/i.exec(opened.text)?.[0];
        if (accountId !== null && email !== undefined) passwords.set(`${accountId} ${email.toLowerCase()}`, password);
      }
      return accepted;
    },
    async addPerson(accountName, email, password) {
      const account = h.world.account(accountName);
      const id = randomUUID();
      const address = email.trim().toLowerCase();
      const client = await h.pools.migrator.connect();
      try {
        await client.query('BEGIN');
        await client.query(`INSERT INTO users (account_id, id, email, name, reach) VALUES ($1, $2, $3, $4, 'all')`, [account.id, id, address, address.split('@')[0] ?? address]);
        await client.query('INSERT INTO identity.subjects (account_id, subject, user_id) VALUES ($1, $2, $3)', [account.id, `person-${id}`, id]);
        await client.query(`INSERT INTO account_user_roles (account_id, user_id, built_in) VALUES ($1, $2, 'user')`, [account.id, id]);
        await client.query('COMMIT');
      } catch (error) {
        await client.query('ROLLBACK');
        throw error;
      } finally {
        client.release();
      }
      passwords.set(`${account.id} ${address}`, password);
      return { id };
    },
    refuse() {
      return Promise.resolve();
    },
    async authRequest(host, id) {
      const found = authRequests.get(id);
      const accountId = await accountOfHost(host);
      return found && !found.done && accountId !== null && found.accountId === accountId ? { clientId: found.clientId, redirectUri: found.redirectUri } : null;
    },
    async finishSignInVouched(host, id, email) {
      const accountId = await accountOfHost(host);
      if (accountId !== null) passedUntil.set(`${accountId} ${email.trim().toLowerCase()}`, h.clock.now() + HOLD_MS);
      return service.finishSignIn(host, id, email);
    },
    async registerClient(host, redirectUris) {
      const accountId = await accountOfHost(host);
      if (accountId === null) throw new Error(`the sign-in service serves no host ${host}`);
      const clientId = `dcr${randomBytes(12).toString('hex')}`;
      dynamicClients.set(clientId, { accountId, redirectUris: [...redirectUris] });
      return { clientId };
    },
    async finishMemberSignIn(id, member) {
      const found = authRequests.get(id);
      if (!found || found.done || found.accountId !== member.accountId) return null;
      const { rows } = await h.pools.migrator.query<{ ok: boolean }>(
        `SELECT EXISTS (SELECT 1 FROM identity.clients c JOIN identity.hosts h ON h.account_id = c.account_id AND h.brand_id = c.brand_id AND h.host = c.host
          WHERE c.account_id = $1 AND c.brand_id = $2 AND c.client_id = $3 AND c.surface = 'portal' AND h.kind = 'portal' AND h.removed_at IS NULL) AS ok`,
        [member.accountId, member.brandId, found.clientId],
      );
      if (rows[0]?.ok !== true) return null;
      found.done = true;
      const code = randomBytes(32).toString('base64url');
      codes.set(code, {
        host: found.host,
        clientId: found.clientId,
        redirectUri: found.redirectUri,
        subject: member.subject,
        scope: found.scope,
        challenge: { value: found.challenge, method: 'S256' },
        expiresAt: h.clock.now() + CODE_LIFETIME_MS,
        firstParty: { audience: found.audience },
      });
      const url = new URL(found.redirectUri);
      url.searchParams.set('code', code);
      if (found.state !== null) url.searchParams.set('state', found.state);
      return { callbackUrl: url.toString() };
    },
    async finishSignIn(host, id, email) {
      const found = authRequests.get(id);
      const accountId = await accountOfHost(host);
      const person = `${accountId} ${email.trim().toLowerCase()}`;
      if (!found || found.done || accountId === null || found.accountId !== accountId || (passedUntil.get(person) ?? 0) <= h.clock.now()) return null;
      const { rows } = await h.pools.migrator.query<{ subject: string }>(
        'SELECT s.subject FROM identity.subjects s JOIN users u ON u.account_id = s.account_id AND u.id = s.user_id WHERE s.account_id = $1 AND lower(u.email) = $2',
        [accountId, email.trim().toLowerCase()],
      );
      const subject = rows[0]?.subject;
      if (subject === undefined) return null;
      found.done = true;
      passedUntil.delete(person);
      const code = randomBytes(32).toString('base64url');
      codes.set(code, {
        host: found.host,
        clientId: found.clientId,
        redirectUri: found.redirectUri,
        subject,
        scope: found.scope,
        challenge: { value: found.challenge, method: 'S256' },
        expiresAt: h.clock.now() + CODE_LIFETIME_MS,
        firstParty: { audience: found.audience },
      });
      const url = new URL(found.redirectUri);
      url.searchParams.set('code', code);
      if (found.state !== null) url.searchParams.set('state', found.state);
      return { callbackUrl: url.toString() };
    },
    appClients: {
      put(client) {
        clients.set(`${client.host} ${client.clientId}`, { ...client, redirectUris: [...client.redirectUris] });
        return Promise.resolve();
      },
      remove({ host, clientId }) {
        clients.delete(`${host} ${clientId}`);
        return Promise.resolve();
      },
    },
    appClientsOn(host) {
      return new Map([...clients.values()].filter((c) => c.host === host).map((c) => [c.clientId, c]));
    },
    async authorize(request, at) {
      const host = at ?? hostOf(request);
      const query = new URL(request.url).searchParams;
      const own = await firstParty(host, query.get('client_id') ?? '');
      if (own !== null) {
        const accountId = await accountOfHost(host);
        const redirectUri = query.get('redirect_uri') ?? '';
        if (accountId === null || !firstPartyRedirect(host, own.surface, redirectUri, query.get('client_id') ?? '')) return oauthError(400, 'invalid_request', 'the redirect_uri is not registered for this client');
        const challengeValue = query.get('code_challenge');
        if (query.get('response_type') !== 'code' || challengeValue === null || query.get('code_challenge_method') !== 'S256') return oauthError(400, 'invalid_request', 'a public client needs the code flow with a S256 code_challenge');
        const id = `V2_${randomBytes(12).toString('hex')}`;
        authRequests.set(id, {
          host,
          accountId,
          clientId: query.get('client_id') ?? '',
          audience: own.audience,
          redirectUri,
          scope: (query.get('scope') ?? '').split(/\s+/).filter(Boolean).join(' '),
          state: query.get('state'),
          challenge: challengeValue,
          done: false,
        });
        return new Response(null, { status: 302, headers: { location: `/sign-in?authRequest=${id}`, 'cache-control': 'no-store' } });
      }
      const client = clients.get(`${host} ${query.get('client_id') ?? ''}`);
      if (!(await serves(host)) || !client) return oauthError(400, 'invalid_request', 'the client is not registered here');
      const redirectUri = query.get('redirect_uri') ?? '';
      if (!client.redirectUris.includes(redirectUri)) return oauthError(400, 'invalid_request', 'the redirect_uri is not registered for this client');
      const state = query.get('state');
      const back = (params: Record<string, string>) => {
        const url = new URL(redirectUri);
        for (const [k, v] of Object.entries(params)) url.searchParams.set(k, v);
        if (state !== null) url.searchParams.set('state', state);
        return new Response(null, { status: 302, headers: { location: url.toString(), 'cache-control': 'no-store' } });
      };
      if (query.get('response_type') !== 'code') return back({ error: 'unsupported_response_type', error_description: 'only the authorization code flow is offered' });
      const challengeValue = query.get('code_challenge');
      const method = query.get('code_challenge_method') ?? 'plain';
      if (challengeValue !== null && method !== 'S256' && method !== 'plain') return back({ error: 'invalid_request', error_description: 'code_challenge_method is S256 or plain' });
      const subject = await person(request, host);
      if (subject === null) return new Response(null, { status: 302, headers: { location: `https://${host}/ui/v2/login/login?authRequest=V2_${randomUUID()}`, 'cache-control': 'no-store' } });
      const code = randomBytes(32).toString('base64url');
      codes.set(code, {
        host,
        clientId: client.clientId,
        redirectUri,
        subject,
        scope: (query.get('scope') ?? '').split(/\s+/).filter(Boolean).join(' '),
        challenge: challengeValue === null ? null : { value: challengeValue, method: method === 'S256' ? 'S256' : 'plain' },
        expiresAt: h.clock.now() + CODE_LIFETIME_MS,
      });
      return back({ code });
    },
    async token(request, at) {
      const host = at ?? hostOf(request);
      if (!(request.headers.get('content-type') ?? '').includes('application/x-www-form-urlencoded')) return oauthError(400, 'invalid_request', 'the token request is form-encoded');
      const form = new URLSearchParams(await request.text());
      if (!(await serves(host)) && (await firstParty(host, form.get('client_id') ?? '')) === null) return oauthError(401, 'invalid_client', 'client authentication failed');
      const own = request.headers.get('authorization') === null ? await firstParty(host, form.get('client_id') ?? '') : null;
      if (own !== null) {
        const clientId = form.get('client_id') ?? '';
        const grant = form.get('grant_type');
        if (grant === 'authorization_code') {
          const code = codes.get(form.get('code') ?? '');
          codes.delete(form.get('code') ?? '');
          const verifier = form.get('code_verifier') ?? '';
          if (!code?.firstParty || code.host !== host || code.clientId !== clientId || code.expiresAt <= h.clock.now() || code.redirectUri !== form.get('redirect_uri')) {
            return oauthError(400, 'invalid_grant', 'the code is not valid, was used or expired, or was given for another client or redirect_uri');
          }
          if (!verifier || !code.challenge || !same(createHash('sha256').update(verifier).digest('base64url'), code.challenge.value)) return oauthError(400, 'invalid_grant', 'the code_verifier does not match');
          const issued = await h.provider.issue({ host, clientId, subject: code.subject, audience: [...new Set([clientId, code.firstParty.audience])] });
          const offline = code.scope.split(' ').includes('offline_access');
          if (offline) await keep(issued.refreshToken, { host, scope: code.scope, clientId, subject: code.subject });
          return oauthJson(200, { access_token: issued.accessToken, token_type: 'Bearer', expires_in: Math.max(0, issued.expiresAt - Math.floor(h.clock.now() / 1000)), scope: code.scope, ...(offline ? { refresh_token: issued.refreshToken } : {}) });
        }
        if (grant === 'refresh_token') return renew(host, clientId, form.get('refresh_token') ?? '');
        return oauthError(400, 'unsupported_grant_type', 'authorization_code or refresh_token');
      }
      const client = clientOf(request, host, form);
      if (client instanceof Response) return client;
      const grant = form.get('grant_type');
      if (grant === 'authorization_code') {
        const code = codes.get(form.get('code') ?? '');
        codes.delete(form.get('code') ?? '');
        if (!code || code.host !== host || code.clientId !== client.clientId || code.expiresAt <= h.clock.now() || code.redirectUri !== form.get('redirect_uri')) {
          return oauthError(400, 'invalid_grant', 'the code is not valid, was used or expired, or was given for another client or redirect_uri');
        }
        if (code.challenge) {
          const verifier = form.get('code_verifier') ?? '';
          const made = code.challenge.method === 'S256' ? createHash('sha256').update(verifier).digest('base64url') : verifier;
          if (!verifier || !same(made, code.challenge.value)) return oauthError(400, 'invalid_grant', 'the code_verifier does not match');
        }
        return tokens(client, code.subject, code.scope);
      }
      if (grant === 'refresh_token') return renew(host, client.clientId, form.get('refresh_token') ?? '');
      return oauthError(400, 'unsupported_grant_type', 'authorization_code or refresh_token');
    },
    async revoke(request, at) {
      const host = at ?? hostOf(request);
      if (!(request.headers.get('content-type') ?? '').includes('application/x-www-form-urlencoded')) return oauthError(400, 'invalid_request', 'the revoke request is form-encoded');
      const form = new URLSearchParams(await request.text());
      const basic = /^Basic\s+([A-Za-z0-9+/=]+)\s*$/i.exec(request.headers.get('authorization') ?? '')?.[1];
      const decoded = basic === undefined ? null : Buffer.from(basic, 'base64').toString('utf8');
      const clientId = decoded === null ? form.get('client_id') : decoded.includes(':') ? decodeURIComponent(decoded.slice(0, decoded.indexOf(':'))) : null;
      if (clientId === null || clientId === '') return oauthError(401, 'invalid_client', 'client_id missing');
      const token = form.get('token') ?? '';
      const held = refreshes.get(token);
      if (held !== undefined && held.accountId === (await accountOfHost(host))) {
        if (held.clientId !== clientId) return oauthError(400, 'invalid_request', 'the token was issued to another client');
        refreshes.delete(token);
      }
      return new Response(null, { status: 200, headers: { 'cache-control': 'no-store' } });
    },
    async serve(request) {
      const url = new URL(request.url);
      if (url.origin !== STAND_IN_ORIGIN) throw new TypeError(`fetch failed: the sign-in service's stand-in serves ${STAND_IN_ORIGIN} only, not ${url.origin}`);
      const instance = (request.headers.get(INSTANCE_HEADER) ?? '').toLowerCase();
      const host = (request.headers.get(PUBLIC_HOST_HEADER) ?? '').toLowerCase();
      const accountId = host === '' ? null : await accountOfHost(host);
      const { rows } = await h.pools.migrator.query<{ account_id: string }>(`SELECT account_id FROM identity.hosts WHERE split_part(host, ':', 1) = $1 AND removed_at IS NULL LIMIT 1`, [instance]);
      if (accountId === null || rows[0]?.account_id !== accountId) return oauthError(404, 'not_found', 'Errors.Instance.NotFound');
      if (request.method === 'POST' && url.pathname === SIGN_IN_PATHS.token) return service.token(request, host);
      if (request.method === 'POST' && url.pathname === REVOKE_PATH) return service.revoke(request, host);
      return oauthError(404, 'not_found', `${request.method} ${url.pathname} is not served by the stand-in`);
    },
    async removePerson(host, email) {
      const accountId = await accountOfHost(host);
      const address = email.trim().toLowerCase();
      for (const held of [passwords, authenticators, recoveryCodes, names]) held.delete(`${accountId} ${address}`);
      for (const [key, linked] of socialLinks) if (key.startsWith(`${accountId} `) && linked === address) socialLinks.delete(key);
      for (const key of passkeys.keys()) if (key.startsWith(`${accountId} `) && key.endsWith(` ${address}`)) passkeys.delete(key);
    },
    async setActive(host, email, active) {
      const accountId = await accountOfHost(host);
      if (accountId === null) return;
      const { rows } = await h.pools.migrator.query<{ subject: string }>(
        'SELECT s.subject FROM identity.subjects s JOIN users u ON u.account_id = s.account_id AND u.id = s.user_id WHERE s.account_id = $1 AND lower(u.email) = lower($2)',
        [accountId, email],
      );
      for (const { subject } of rows) {
        if (active) inactive.delete(`${accountId} ${subject}`);
        else inactive.add(`${accountId} ${subject}`);
      }
    },
    async setName(host, email, name) {
      const accountId = await accountOfHost(host);
      if (accountId === null) return;
      names.set(`${accountId} ${email.toLowerCase()}`, { ...name });
    },
    nameOf(accountId, email) {
      return names.get(`${accountId} ${email.toLowerCase()}`) ?? null;
    },
  };
  services.set(h, service);
  return service;
}

export function tokenHandler(o: { pool: pg.Pool; now: () => number; standIn: () => SignInService }): SignInPassThrough {
  const send = ((input: string | URL | Request, init?: RequestInit) => o.standIn().serve(new Request(input, init))) as typeof fetch;
  const real = globalThis.fetch;
  globalThis.fetch = send;
  try {
    return zitadelSignIn({
      url: STAND_IN_ORIGIN,
      systemKey: 'none: the harness reaches no Zitadel, only the stand-in behind the token handler',
      pool: onHarnessClock(o.pool, o.now),
      sealKey: randomBytes(32),
    }).passThrough;
  } finally {
    globalThis.fetch = real;
  }
}

function onHarnessClock(pool: pg.Pool, now: () => number): pg.Pool {
  const run = pool.query.bind(pool) as unknown as (text: unknown, values?: unknown) => Promise<unknown>;
  const query = (text: unknown, values?: unknown): Promise<unknown> => {
    const starts = typeof text === 'string' && text.includes('INSERT INTO identity.refresh_chains') && Array.isArray(values) && values[5] instanceof Date;
    return run(text, starts ? (values as unknown[]).map((value, i) => (i === 5 ? new Date(now()) : value)) : values);
  };
  return new Proxy(pool, {
    get(target, property) {
      if (property === 'query') return query;
      const value: unknown = Reflect.get(target, property, target);
      return typeof value === 'function' ? (value as (...args: unknown[]) => unknown).bind(target) : value;
    },
  });
}

export interface OAuthFlow {
  authorizationUrl: string;
  tokenUrl: string;
}

export interface OAuthClient {
  flow(): Promise<OAuthFlow | string>;
  authorize(flow: OAuthFlow, bearer: string, scopes: readonly string[]): Promise<{ code: string } | { problem: string }>;
  exchange(flow: OAuthFlow, code: string, clientSecret: string): Promise<{ status: number; body: Record<string, unknown> }>;
}

export function oauthClient(h: Harness, options: { host: string; clientId: string; redirectUri: string; docs: () => Promise<unknown> }): OAuthClient {
  const at = (url: string) => {
    const u = new URL(url, `https://${options.host}`);
    return u;
  };
  return {
    async flow() {
      const docs = (await options.docs()) as { openapi?: { components?: { securitySchemes?: Record<string, { type?: string; flows?: { authorizationCode?: { authorizationUrl?: string; tokenUrl?: string } } }> } } };
      const schemes = Object.values(docs.openapi?.components?.securitySchemes ?? {});
      const code = schemes.find((s) => s.type === 'oauth2' && s.flows?.authorizationCode)?.flows?.authorizationCode;
      if (!code?.authorizationUrl || !code.tokenUrl) return `the REST API's docs name no OAuth authorization code flow (components.securitySchemes has ${JSON.stringify(Object.keys(docs.openapi?.components?.securitySchemes ?? {}))})`;
      return { authorizationUrl: code.authorizationUrl, tokenUrl: code.tokenUrl };
    },
    async authorize(flow, bearer, scopes) {
      const url = at(flow.authorizationUrl);
      const state = randomBytes(8).toString('hex');
      url.search = new URLSearchParams({ response_type: 'code', client_id: options.clientId, redirect_uri: options.redirectUri, scope: scopes.join(' '), state }).toString();
      const response = await h.fetch(url.toString(), { method: 'GET', headers: { host: url.host, authorization: `Bearer ${bearer}` } });
      const location = response.headers.get('location');
      if (location === null) return { problem: `the authorize endpoint answered ${response.status} with no redirect: ${(await response.text()).slice(0, 200)}` };
      const back = new URL(location);
      const code = back.searchParams.get('code');
      if (code === null || back.searchParams.get('state') !== state || !location.startsWith(options.redirectUri)) return { problem: `the authorize endpoint redirected to ${location}` };
      return { code };
    },
    async exchange(flow, code, clientSecret) {
      const url = at(flow.tokenUrl);
      const response = await h.fetch(url.toString(), {
        method: 'POST',
        headers: { host: url.host, 'content-type': 'application/x-www-form-urlencoded' },
        body: new URLSearchParams({ grant_type: 'authorization_code', code, redirect_uri: options.redirectUri, client_id: options.clientId, client_secret: clientSecret }).toString(),
      });
      const text = await response.text();
      let body: Record<string, unknown>;
      try {
        body = JSON.parse(text) as Record<string, unknown>;
      } catch {
        body = { text: text.slice(0, 200) };
      }
      return { status: response.status, body };
    },
  };
}
