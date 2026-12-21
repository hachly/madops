// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { createHash, randomBytes } from 'node:crypto';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import { acceptanceTemplate } from '../src/acceptance/index.ts';
import { NEUTRAL_HOST, boot, restDriver, type Driver, type Harness, type Outcome } from '../src/index.ts';
import { newPassword, signIn } from '../src/sign-in.ts';
import { signUpWithCard } from '../src/sign-up.ts';

let h: Harness;
let n = 0;
const GONE = 'This sign-in link was used or has expired.';

beforeAll(async () => {
  h = await boot({ template: await acceptanceTemplate() });
}, 10 * 60_000);
afterAll(async () => {
  await h?.close();
});

const settle = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms));
const said = (outcome: Outcome): string => (outcome.ok ? 'ok' : `${outcome.error.code}: ${outcome.error.message}`);
const sha256 = (text: string) => createHash('sha256').update(text).digest('hex');

function ok<T>(outcome: Outcome, what: string): T {
  if (!outcome.ok) throw new Error(`${what}: ${said(outcome)}`);
  return outcome.data as T;
}

const neutral = (address: string): Driver =>
  restDriver({ registry: h.registry, client: h.client, fetch: (url, init) => h.fetch(url, { ...init, headers: { ...init.headers, 'x-forwarded-for': address } }), host: NEUTRAL_HOST, subAccountId: null, token: () => Promise.resolve(null) });

interface SignedUp {
  email: string;
  accountId: string;
  userId: string;
  host: string;
  next: string;
  code: string;
}

async function mailTo(to: string, mark: number, containing = ''): Promise<string> {
  for (const end = Date.now() + 30_000; Date.now() < end; await settle(250)) {
    const mail = h.fakes.email.sent.slice(mark).find((m) => m.to.some((t) => t.toLowerCase() === to) && `${m.text ?? ''} ${m.html ?? ''}`.includes(containing));
    if (mail) return `${mail.text ?? ''} ${mail.html ?? ''}`;
    await h.clock.advance(0);
  }
  throw new Error(`no email came to ${to}`);
}

const linkIn = (text: string): string | null => /https?:\/\/[^\s"'<>]+/.exec(text)?.[0]?.replace(/&amp;/g, '&') ?? null;

async function confirmEmail(email: string, host: string): Promise<void> {
  for (const end = Date.now() + 30_000; Date.now() < end; await settle(250)) {
    const text = h.fakes.email.sent.filter((m) => m.to.some((t) => t.toLowerCase() === email)).map((m) => `${m.text ?? ''} ${m.html ?? ''}`).join(' ');
    const link = /https?:\/\/[^\s"'<>]+\/auth\/email\/confirm\?[^\s"'<>]+/.exec(text)?.[0]?.replace(/&amp;/g, '&');
    if (link) {
      ok(await signIn(h).page(host).call('auth.email-confirmation.complete', { token: new URL(link).searchParams.get('token') ?? '' }), 'confirming the email');
      return;
    }
    await h.clock.advance(0);
  }
  throw new Error(`no confirmation link came to ${email}`);
}

async function clientsOf(host: string): Promise<{ web: string; cli: string }> {
  let last = '';
  for (const end = Date.now() + 30_000; Date.now() < end; await settle(250)) {
    const read = await signIn(h).page(host).call('auth.sign-in.get', {});
    if (read.ok) {
      const { clients } = read.data as { clients: { web: string | null; cli: string | null } };
      if (clients.web !== null && clients.cli !== null) return { web: clients.web, cli: clients.cli };
      last = JSON.stringify(clients);
    } else last = said(read);
    await h.clock.advance(0);
  }
  throw new Error(`${host} has no web or CLI client: ${last}`);
}

async function signedUp(): Promise<SignedUp> {
  const i = ++n;
  const email = `owner${i}.${Date.now().toString(36)}@handover-bakery.example`;
  const made = await signUpWithCard(h, neutral(`198.18.77.${i}`), { name: 'Sam', accountName: `Handover Bakery ${i} ${randomBytes(3).toString('hex')}`, email, kind: 'agency' });
  const next = new URL(made.next);
  const code = next.searchParams.get('handover');
  if (next.pathname !== '/sign-in' || code === null) throw new Error(`the sign-up's next has no handover code: ${made.next}`);
  const { rows } = await h.pools.migrator.query<{ id: string }>('SELECT id FROM users WHERE account_id = $1 AND lower(email) = $2', [made.id, email]);
  const userId = rows[0]?.id;
  if (userId === undefined) throw new Error(`the sign-up made no User for ${email}`);
  await clientsOf(next.host);
  return { email, accountId: made.id, userId, host: next.host, next: made.next, code };
}

interface Started {
  id: string;
  clientId: string;
  redirectUri: string;
  verifier: string;
}

async function authorize(host: string, clientId: string, redirectUri = `https://${host}/sign-in/callback`): Promise<Started> {
  const verifier = randomBytes(32).toString('base64url');
  const challenge = createHash('sha256').update(verifier).digest('base64url');
  const query = new URLSearchParams({ client_id: clientId, redirect_uri: redirectUri, response_type: 'code', code_challenge: challenge, code_challenge_method: 'S256', state: randomBytes(8).toString('hex'), scope: 'openid offline_access' });
  const response = await h.fetch(`https://${host}/oauth/v2/authorize?${query.toString()}`, { method: 'GET', headers: {} });
  const location = response.headers.get('location') ?? '';
  const id = new URL(location, `https://${host}`).searchParams.get('authRequest');
  if (response.status !== 302 || id === null) throw new Error(`authorize at ${host} for ${clientId}: ${response.status} ${location} ${await response.text()}`);
  return { id, clientId, redirectUri, verifier };
}

const webRequest = async (host: string) => authorize(host, (await clientsOf(host)).web);

const handOver = (host: string, started: Started, code: string): Promise<Outcome> => signIn(h).page(host).call('auth.sessions.create', { authRequest: started.id, handover: code });

const callbackOf = (outcome: Outcome) => (outcome.ok ? ((outcome.data as { callbackUrl?: string }).callbackUrl ?? null) : null);

const waiting = async (host: string, started: Started) => (await signIn(h).authRequest(host, started.id)) !== null;

async function signedInAt(userId: string): Promise<string | null> {
  const { rows } = await h.pools.migrator.query<{ at: Date | null }>('SELECT signed_in_at AS at FROM users WHERE id = $1', [userId]);
  return rows[0]?.at?.toISOString() ?? null;
}

async function refusal(outcome: Outcome, host: string, started: Started, userId: string, before: string | null) {
  return {
    ok: outcome.ok,
    code: outcome.ok ? null : outcome.error.code,
    callbackUrl: callbackOf(outcome),
    stillWaiting: await waiting(host, started),
    signedInAtMoved: (await signedInAt(userId)) !== before,
  };
}
const refused = { ok: false, code: 'unauthenticated', callbackUrl: null, stillWaiting: true, signedInAtMoved: false };

async function exchangeAndCall(host: string, started: Started, callbackUrl: string): Promise<{ status: number; userId: string | null }> {
  const code = new URL(callbackUrl).searchParams.get('code') ?? '';
  const body = new URLSearchParams({ grant_type: 'authorization_code', code, redirect_uri: started.redirectUri, client_id: started.clientId, code_verifier: started.verifier }).toString();
  const response = await h.fetch(`https://${host}/oauth/v2/token`, { method: 'POST', headers: { 'content-type': 'application/x-www-form-urlencoded' }, body });
  const answer = (await response.json()) as Record<string, unknown>;
  const token = typeof answer['access_token'] === 'string' ? answer['access_token'] : '';
  const read = await restDriver({ registry: h.registry, client: h.client, fetch: h.fetch, host, subAccountId: null, token: () => Promise.resolve(token) }).call('session.get', {});
  const userId = read.ok ? ((read.data as { user?: { id?: string }; userId?: string }).user?.id ?? (read.data as { userId?: string }).userId ?? null) : null;
  return { status: response.status, userId };
}

describe("a sign-up's handover code", () => {
  it('signs the new Owner in once on their Brand host: a callbackUrl whose code gives a token for them', async () => {
    const s = await signedUp();
    const before = await signedInAt(s.userId);
    const started = await webRequest(s.host);
    const first = await handOver(s.host, started, s.code);
    const callbackUrl = callbackOf(first);
    const used = callbackUrl === null ? null : await exchangeAndCall(s.host, started, callbackUrl);
    expect({
      outcome: said(first),
      callback: callbackUrl === null ? null : `${new URL(callbackUrl).origin}${new URL(callbackUrl).pathname}`,
      userId: first.ok ? (first.data as { userId: string }).userId : null,
      token: used,
      signedInAtMoved: (await signedInAt(s.userId)) !== before,
    }).toEqual({ outcome: 'ok', callback: `https://${s.host}/sign-in/callback`, userId: s.userId, token: { status: 200, userId: s.userId }, signedInAtMoved: true });
  });

  it('is refused the second time, with a new auth request, and signs no one in', async () => {
    const s = await signedUp();
    const first = await handOver(s.host, await webRequest(s.host), s.code);
    expect(said(first), 'the first use').toBe('ok');
    const before = await signedInAt(s.userId);
    const second = await webRequest(s.host);
    const again = await handOver(s.host, second, s.code);
    expect({ ...(await refusal(again, s.host, second, s.userId, before)), saysGone: !again.ok && again.error.message.includes(GONE) }).toEqual({ ...refused, saysGone: true });
  });

  it('is refused ten minutes after the sign-up, and signs no one in', async () => {
    const s = await signedUp();
    await h.clock.advance(10 * 60_000);
    const moved = await h.pools.migrator.query(
      "UPDATE identity.handover_tickets SET created_at = created_at - interval '10 minutes', expires_at = expires_at - interval '10 minutes' WHERE account_id = $1 AND ticket_sha256 = $2",
      [s.accountId, sha256(s.code)],
    );
    expect(moved.rowCount, "the ticket is kept by its code's SHA-256").toBe(1);
    const before = await signedInAt(s.userId);
    const started = await webRequest(s.host);
    const late = await handOver(s.host, started, s.code);
    expect({ ...(await refusal(late, s.host, started, s.userId, before)), saysGone: !late.ok && late.error.message.includes(GONE) }).toEqual({ ...refused, saysGone: true });
  });

  it("is refused on any other host (the Account's own second Brand, another Account's Brand, our neutral host), signs no one in, and still works on its own host after", async () => {
    const s = await signedUp();
    const session = await h.signedIn(s.email);
    const owner = restDriver({ registry: h.registry, client: h.client, fetch: h.fetch, host: session.host, subAccountId: null, token: () => session.token('rest') });
    ok(await owner.call('billing.subscription.start', { planId: 'agency', paymentMethodToken: 'fake_pm_visa_4242' }), 'starting the trial that includes a second Brand');
    const second = ok<{ appHost: string }>(await owner.call('brands.create', { name: 'Second Bakery' }), 'a second Brand of the new Account').appHost;
    const juniper = h.world.brand('Juniper').host;
    const before = await signedInAt(s.userId);
    const tries: Record<string, unknown> = {};
    for (const [name, host] of [['own second Brand', second], ["another Account's Brand", juniper], ['neutral host', NEUTRAL_HOST]] as const) {
      const started = await webRequest(host);
      tries[name] = await refusal(await handOver(host, started, s.code), host, started, s.userId, before);
    }
    const home = await handOver(s.host, await webRequest(s.host), s.code);
    expect({ tries, home: said(home), callback: callbackOf(home) !== null }).toEqual({
      tries: { 'own second Brand': refused, "another Account's Brand": refused, 'neutral host': refused },
      home: 'ok',
      callback: true,
    });
  });

  it('is refused once the Owner is removed (users.remove), and signs no one in', async () => {
    const s = await signedUp();
    const session = await h.signedIn(s.email);
    const owner = restDriver({ registry: h.registry, client: h.client, fetch: h.fetch, host: session.host, subAccountId: null, token: () => session.token('rest') });
    const other = `second.${s.email}`;
    const mark = h.fakes.email.sent.length;
    ok(await owner.call('users.invite', { email: other, role: { builtIn: 'owner' }, reach: { all: true } }), 'inviting a second Owner');
    const link = linkIn(await mailTo(other, mark));
    const accepted = await signIn(h).acceptInvitation(link ?? '', newPassword());
    expect(accepted.status, accepted.text.slice(0, 200)).toBeLessThan(400);
    const secondSession = await h.signedIn(other);
    const secondOwner = restDriver({ registry: h.registry, client: h.client, fetch: h.fetch, host: secondSession.host, subAccountId: null, token: () => secondSession.token('rest') });
    ok(await secondOwner.call('users.remove', { userId: s.userId }), 'the second Owner removing the first');
    const before = await signedInAt(s.userId);
    const started = await webRequest(s.host);
    const after = await handOver(s.host, started, s.code);
    expect({ ...(await refusal(after, s.host, started, s.userId, before)), saysGone: !after.ok && after.error.message.includes(GONE) }).toEqual({ ...refused, saysGone: true });
  });

  it("for an MCP client's auth request, asks for consent with a connect ticket and finishes no sign-in, once", async () => {
    const s = await signedUp();
    const redirect = 'https://assistant.example/oauth/callback';
    const { clientId } = await signIn(h).registerClient(s.host, [redirect]);
    const asked = await handOver(s.host, await authorize(s.host, clientId, redirect), s.code);
    const data = asked.ok ? (asked.data as { needs?: string; connectTicket?: string; callbackUrl?: string }) : null;
    const again = await handOver(s.host, await authorize(s.host, clientId, redirect), s.code);
    expect({ asked: said(asked), needs: data?.needs, ticket: typeof data?.connectTicket, callbackUrl: data?.callbackUrl ?? null, again: said(again) }).toEqual({ asked: 'ok', needs: 'consent', ticket: 'string', callbackUrl: null, again: `unauthenticated: ${GONE} Sign in with your password.` });
  });
});

describe("an unused handover code after the Owner's sign-in changed", () => {
  it('regression: is refused after the Owner resets their password, and signs no one in', async () => {
    const s = await signedUp();
    await confirmEmail(s.email, s.host);
    const mark = h.fakes.email.sent.length;
    ok(await signIn(h).page(s.host).call('auth.password-reset.request', { email: s.email }), 'asking for a reset');
    const link = linkIn(await mailTo(s.email, mark, '/auth/password-reset/open'));
    const token = link === null ? '' : (new URL(link).searchParams.get('token') ?? '');
    ok(await signIn(h).page(s.host).call('auth.password-reset.complete', { token, password: newPassword() }), 'completing the reset');
    await settle(20);
    const before = await signedInAt(s.userId);
    const started = await webRequest(s.host);
    const after = await handOver(s.host, started, s.code);
    expect(await refusal(after, s.host, started, s.userId, before)).toEqual(refused);
  });

  it('regression: is refused after the Owner enrols a second factor, and signs no one in', async () => {
    const s = await signedUp();
    const session = await h.signedIn(s.email);
    const owner = restDriver({ registry: h.registry, client: h.client, fetch: h.fetch, host: session.host, subAccountId: null, token: () => session.token('rest') });
    ok(await owner.call('auth.mfa.enrol', { method: 'authenticator' }), 'enrolling an authenticator app');
    const before = await signedInAt(s.userId);
    const started = await webRequest(s.host);
    const after = await handOver(s.host, started, s.code);
    expect(await refusal(after, s.host, started, s.userId, before)).toEqual(refused);
  });
});

describe('the web app following the sign-up', () => {
  it("lands the tab on the new Account's host signed in as the Owner, without asking for the password", async () => {
    const s = await signedUp();
    const browser = await h.browser({ source: true });
    const page = await browser.page({ host: s.host });
    await page.goto(s.next);
    const landed = (url: URL) => url.host === s.host && !url.pathname.startsWith('/sign-in') && !url.pathname.startsWith('/oauth/');
    const first = await Promise.race([
      page.waitForURL(landed, { timeout: 60_000 }).then(
        () => 'landed',
        () => 'timed out',
      ),
      page
        .locator('input[type="password"]')
        .waitFor({ state: 'visible', timeout: 60_000 })
        .then(
          () => 'asked for the password',
          () => 'timed out',
        ),
    ]);
    interface Saved {
      via?: string;
      host?: string;
      userId?: string;
      token?: string;
      refresh?: unknown;
    }
    let saved = null as Saved | null;
    for (const end = Date.now() + 15_000; first === 'landed' && saved?.token === undefined && Date.now() < end; await settle(250)) {
      saved = await page.evaluate<Saved | null>(`import('/src/api/session.ts').then((s) => s.readSession())`);
    }
    const token = saved?.token ?? '';
    const read = await restDriver({ registry: h.registry, client: h.client, fetch: h.fetch, host: s.host, subAccountId: null, token: () => Promise.resolve(token) }).call('session.get', {});
    const url = new URL(page.url());
    expect({
      first,
      host: url.host,
      onSignInPage: url.pathname.startsWith('/sign-in'),
      session: saved === null ? null : { via: saved.via, host: saved.host, userId: saved.userId, renewable: saved.refresh !== undefined },
      tokenWorks: said(read),
    }).toEqual({
      first: 'landed',
      host: s.host,
      onSignInPage: false,
      session: { via: 'oidc', host: s.host, userId: s.userId, renewable: true },
      tokenWorks: 'ok',
    });
  });
});
