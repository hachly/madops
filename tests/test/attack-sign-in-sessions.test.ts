// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { createHash } from 'node:crypto';
import { request as httpRequest, type Server } from 'node:http';
import type { AddressInfo } from 'node:net';
import { mkdirSync, mkdtempSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import type { Browser, BrowserContext, Page, Request as PwRequest } from '@playwright/test';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import { boot, type Harness, type Outcome } from '../src/index.ts';
import { serveHost, type HarnessBrowser } from '../src/browser.ts';
import { restDriver } from '../src/drivers.ts';
import { signIn } from '../src/sign-in.ts';

const OWNER = 'Owner of Harbor';
const EXPIRE_MS = 400_000;

let h: Harness;
let hb: HarnessBrowser;
let chrome: Browser;
let harbor: string;
let password: string;

beforeAll(async () => {
  h = await boot();
  hb = await h.browser({ source: true });
  const first = await hb.page();
  const browser = first.context().browser();
  if (browser === null) throw new Error('the harness page has no browser');
  chrome = browser;
  harbor = h.world.brand('Harbor Digital').host;
  password = signIn(h).setPassword(OWNER);
}, 10 * 60_000);

afterAll(async () => {
  await hb?.close();
  await h?.close();
});

type StorageState = Awaited<ReturnType<BrowserContext['storageState']>>;

async function profile(hosts: readonly string[], state?: StorageState): Promise<BrowserContext> {
  const context = await chrome.newContext({ viewport: { width: 1280, height: 800 }, locale: 'en-GB', timezoneId: 'Europe/London', reducedMotion: 'reduce', ...(state === undefined ? {} : { storageState: state }) });
  for (const host of hosts) await serveHost(context, host, hb.origin);
  return context;
}

interface Seen {
  request: PwRequest;
  at: number;
  path: string;
  bearer: string | null;
}

function recorder(context: BrowserContext): Seen[] {
  const seen: Seen[] = [];
  context.on('request', (request) => {
    const auth = request.headers()['authorization'];
    seen.push({ request, at: Date.now(), path: new URL(request.url()).pathname, bearer: auth?.startsWith('Bearer ') ? auth.slice(7) : null });
  });
  return seen;
}

const tokenPosts = (seen: readonly Seen[], from = 0) => seen.filter((s) => s.at >= from && s.request.method() === 'POST' && s.path === '/oauth/v2/token');
const statusOf = async (s: Seen) => (await s.request.response())?.status() ?? 0;

interface SavedSession {
  token: string;
  host: string;
  userId: string;
  via: string;
  subAccounts: { id: string; name: string }[];
  refresh?: { token: string; endpoint: string; clientId: string };
}

function saved(page: Page): Promise<SavedSession | null> {
  return page.evaluate<SavedSession | null>(`import('/src/api/session.ts').then((s) => s.readSession())`);
}

const signedIn = async (page: Page): Promise<void> => {
  try {
    await page.getByTestId('account-menu').waitFor({ state: 'visible', timeout: 60_000 });
  } catch (error) {
    const dir = resolve(import.meta.dirname, '../.check/sign-in-sessions');
    mkdirSync(dir, { recursive: true });
    const shot = join(dir, `missed-${Date.now()}.png`);
    const taken = await page.screenshot({ path: shot, fullPage: true }).then(
      () => shot,
      () => 'none taken',
    );
    throw new Error(`the account menu did not show within 60 s at ${page.url()} (screenshot: ${taken}): ${error instanceof Error ? error.message : String(error)}`, { cause: error });
  }
};
const signedOut = (page: Page, timeout = 10_000) => page.getByTestId('account-menu').waitFor({ state: 'detached', timeout });

async function signInOn(page: Page, host: string, who: { name: string; password: string } = { name: OWNER, password }): Promise<SavedSession> {
  await page.goto(`https://${host}/sign-in?next=${encodeURIComponent('/agency')}`);
  await page.locator('input[type="password"]').waitFor({ timeout: 60_000 });
  await page.locator('input[type="email"]').fill(h.world.user(who.name).email);
  await page.locator('input[type="password"]').fill(who.password);
  await page.getByTestId('sign-in-submit').click();
  await signedIn(page);
  const session = await saved(page);
  if (session?.via !== 'oidc' || session.refresh === undefined) throw new Error(`the sign-in saved no renewable session: ${JSON.stringify(session)}`);
  return session;
}

async function goTo(page: Page, id: 'dashboard' | 'clients' | 'plans' | 'wallet' | 'snapshots' | 'settings'): Promise<void> {
  await page.locator(`[data-agency-page="${id}"]`).first().click();
}

const settle = (ms: number) => new Promise((done) => setTimeout(done, ms));

async function apiCalls(seen: readonly Seen[], from: number): Promise<{ path: string; bearer: string | null; status: number }[]> {
  const calls = seen.filter((s) => s.at >= from && s.path.startsWith('/api/'));
  return Promise.all(calls.map(async (s) => ({ path: s.path, bearer: s.bearer, status: await statusOf(s) })));
}

function withToken(host: string, token: string, tool: string, input: unknown): Promise<Outcome> {
  return restDriver({ registry: h.registry, client: h.client, fetch: h.fetch, host, subAccountId: null, token: () => Promise.resolve(token) }).call(tool, input);
}

describe('a session is kept for the browser', () => {
  it('a second tab and the browser opened again are signed in; signing out in one tab signs the other out at once, with no more calls on its token', async () => {
    const context = await profile([harbor]);
    const seen = recorder(context);
    const tab1 = await context.newPage();
    const session = await signInOn(tab1, harbor);

    const tab2 = await context.newPage();
    await tab2.goto(`https://${harbor}/agency`);
    await signedIn(tab2);
    expect(new URL(tab2.url()).pathname, 'a second tab opens the agency view, not the sign-in page').toBe('/agency');

    const reopened = await profile([harbor], await context.storageState());
    const again = await reopened.newPage();
    await again.goto(`https://${harbor}/agency`);
    await signedIn(again);
    expect(new URL(again.url()).pathname, 'the browser opened again is still signed in').toBe('/agency');
    await reopened.close();

    await tab1.getByTestId('account-menu').click();
    await tab1.getByRole('menuitem', { name: 'Sign out' }).click();
    const out = Date.now();
    await signedOut(tab1);
    await signedOut(tab2, 5_000);
    await settle(3_000);
    const late = seen.filter((s) => s.at > out + 500 && s.bearer === session.token).map((s) => `${s.request.frame().page() === tab2 ? 'tab2' : 'tab1'} ${s.path}`);
    expect({ tab1: await saved(tab1), tab2: await saved(tab2), late }, 'both tabs forget the session and call nothing on its token').toEqual({ tab1: null, tab2: null, late: [] });
    await context.close();
  }, 240_000);
});

describe('the refresh token the browser keeps', () => {
  it("is a handle of the token handler (mrt_), never the sign-in service's own, at sign-in and after a renewal, naming the one live chain of this host", async () => {
    const context = await profile([harbor]);
    const tab = await context.newPage();
    const session = await signInOn(tab, harbor);
    await h.clock.advance(EXPIRE_MS);
    await goTo(tab, 'clients');
    for (const end = Date.now() + 30_000; Date.now() < end && (await saved(tab))?.token === session.token; ) await settle(250);
    const after = await saved(tab);
    const chains = async (handle: string | undefined) =>
      (await h.pools.migrator.query('SELECT 1 FROM identity.refresh_chains WHERE host = $1 AND handle_sha256 = $2 AND ended_at IS NULL', [harbor, createHash('sha256').update(handle ?? '').digest('hex')])).rowCount;
    expect({
      atSignIn: session.refresh?.token.startsWith('mrt_') ?? 'none',
      renewed: after !== null && after.token !== session.token,
      afterRenewal: after?.refresh?.token.startsWith('mrt_') ?? 'none',
      rotated: after?.refresh?.token !== session.refresh?.token,
      chainsOfTheSignInsHandle: await chains(session.refresh?.token),
      chainsOfTheRenewedHandle: await chains(after?.refresh?.token),
    }).toEqual({ atSignIn: true, renewed: true, afterRenewal: true, rotated: true, chainsOfTheSignInsHandle: 0, chainsOfTheRenewedHandle: 1 });
    await context.close();
  }, 240_000);
});

describe('renewing an expired token', () => {
  it('many calls at once in two tabs on an expired token spend no refresh token twice, and every call succeeds', async () => {
    const context = await profile([harbor]);
    const seen = recorder(context);
    const tab1 = await context.newPage();
    const before = await signInOn(tab1, harbor);
    const tab2 = await context.newPage();
    await tab2.goto(`https://${harbor}/agency/clients`);
    await signedIn(tab2);
    await settle(1_000);

    const from = Date.now();
    await h.clock.advance(EXPIRE_MS);
    await Promise.all([tab1.reload(), tab2.reload()]);
    await Promise.all([signedIn(tab1), signedIn(tab2)]);
    await Promise.all([tab1.waitForLoadState('networkidle'), tab2.waitForLoadState('networkidle')]);
    await settle(2_000);

    const posts = tokenPosts(seen, from);
    const statuses = await Promise.all(posts.map(statusOf));
    const after = await saved(tab1);
    const calls = await apiCalls(seen, from);
    const refused = calls.filter((c) => c.status === 401);
    const unanswered = [...new Set(refused.filter((c) => c.bearer === before.token).map((c) => c.path))].filter(
      (path) => !calls.some((c) => c.path === path && c.bearer !== null && c.bearer !== before.token && c.status < 400),
    );
    expect(
      {
        tokenRequests: statuses,
        refusedOnOldToken: refused.length > 0,
        refusedOnNewToken: refused.filter((c) => c.bearer !== before.token).map((c) => c.path),
        unanswered,
        renewed: after !== null && after.token !== before.token && after.refresh?.token !== before.refresh?.token,
        sameInBothTabs: JSON.stringify(await saved(tab2)) === JSON.stringify(after),
      },
      JSON.stringify(calls),
    ).toEqual({ tokenRequests: statuses.map(() => 200), refusedOnOldToken: true, refusedOnNewToken: [], unanswered: [], renewed: true, sameInBothTabs: true });
    expect(statuses.length, 'at least one renewal').toBeGreaterThan(0);
    await context.close();
  }, 240_000);

  it('a token endpoint that answers 503 or nothing keeps the session, and the next call once it answers renews it', async () => {
    const context = await profile([harbor]);
    const seen = recorder(context);
    const tab = await context.newPage();
    const before = await signInOn(tab, harbor);
    await settle(1_000);

    let asked = 0;
    const down = `https://${harbor}/oauth/v2/token`;
    await context.route(down, async (route) => {
      asked += 1;
      if (asked <= 2) await route.fulfill({ status: 503, contentType: 'text/plain', body: 'Service Unavailable' });
      else await route.abort('connectionrefused');
    });
    await h.clock.advance(EXPIRE_MS);
    await goTo(tab, 'clients');
    await settle(20_000);
    const during = { askedBoth: asked > 2, session: (await saved(tab))?.refresh?.token === before.refresh?.token, onSignIn: new URL(tab.url()).pathname.startsWith('/sign-in') };

    await context.unroute(down);
    const from = Date.now();
    await goTo(tab, 'plans');
    for (const end = Date.now() + 60_000; Date.now() < end && (await saved(tab))?.token === before.token; ) await settle(500);
    await tab.waitForLoadState('networkidle');
    await settle(2_000);
    const statuses = await Promise.all(tokenPosts(seen, from).map(statusOf));
    const after = await saved(tab);
    const failedAfter = (await apiCalls(seen, from)).filter((c) => c.bearer === after?.token && c.status >= 400).map((c) => `${c.path} ${c.status}`);
    expect(
      { ...during, tokenRequests: statuses, renewed: after !== null && after.token !== before.token, failedAfter, stillSignedIn: await tab.getByTestId('account-menu').isVisible() },
    ).toEqual({ askedBoth: true, session: true, onSignIn: false, tokenRequests: [200], renewed: true, failedAfter: [], stillSignedIn: true });
    await context.close();
  }, 240_000);

  it('regression: with the token endpoint not answering, the calls a page makes at once all fail after about 15 seconds, together, not one after another', async () => {
    const context = await profile([harbor]);
    const tab = await context.newPage();
    await signInOn(tab, harbor);
    await settle(1_000);
    const asked: number[] = [];
    await context.route(`https://${harbor}/oauth/v2/token`, async (route) => {
      asked.push(Date.now());
      await route.abort('connectionrefused');
    });
    const from = Date.now();
    await h.clock.advance(EXPIRE_MS);
    await goTo(tab, 'clients');
    await settle(40_000);
    const seconds = asked.map((at) => Math.round((at - from) / 1000));
    expect({ tries: asked.length <= 5, lastTryWithin20s: seconds.every((s) => s <= 20) }, `tries at ${JSON.stringify(seconds)} s`).toEqual({ tries: true, lastTryWithin20s: true });
    await context.close();
  }, 240_000);

  it.each([
    ['400, the refresh token revoked at the sign-in service', 400],
    ['401, the client refused', 401],
  ] as const)('a token endpoint refusing the refresh token (%s) ends the session in every tab', async (_name, status) => {
    const context = await profile([harbor]);
    const seen = recorder(context);
    const tab1 = await context.newPage();
    const session = await signInOn(tab1, harbor);
    const tab2 = await context.newPage();
    await tab2.goto(`https://${harbor}/agency/clients`);
    await signedIn(tab2);
    if (status === 400) {
      h.provider.revokeSubject({ subject: h.world.user(OWNER).subject });
    } else {
      await context.route(`https://${harbor}/oauth/v2/token`, (route) => route.fulfill({ status: 401, contentType: 'application/json', body: JSON.stringify({ error: 'invalid_client' }) }));
    }
    const from = Date.now();
    await h.clock.advance(EXPIRE_MS);
    if (await tab1.locator('[data-agency-page="plans"]').first().isVisible().catch(() => false)) await goTo(tab1, 'plans').catch(() => undefined);
    await signedOut(tab1, 20_000);
    await signedOut(tab2, 5_000);
    const followed = Date.now();
    await settle(3_000);
    const posts = tokenPosts(seen, from);
    const statuses = await Promise.all(posts.map(statusOf));
    const late = seen.filter((s) => s.at > followed + 500 && s.bearer === session.token && s.request.frame().page() === tab2).map((s) => s.path);
    const perTab = [tab1, tab2].map((tab) => posts.filter((s) => s.request.frame().page() === tab).length);
    expect(
      { asked: statuses.length > 0, everyAnswer: [...new Set(statuses)], mostFromOneTab: Math.max(...perTab), fromElsewhere: posts.length - perTab.reduce((a, b) => a + b, 0), tab1: await saved(tab1), tab2: await saved(tab2), tab2CallsOnOldToken: late },
      `token requests ${JSON.stringify(statuses)}, per tab ${JSON.stringify(perTab)}`,
    ).toEqual({ asked: true, everyAnswer: [status], mostFromOneTab: 1, fromElsewhere: 0, tab1: null, tab2: null, tab2CallsOnOldToken: [] });
    await context.close();
  }, 240_000);

  it('a screen saving its older copy of the session after a renewal keeps the renewed tokens, and the next renewal works', async () => {
    const context = await profile([harbor]);
    const seen = recorder(context);
    const tab = await context.newPage();
    const before = await signInOn(tab, harbor);
    await goTo(tab, 'clients');
    await tab.getByTestId('agency-clients').getByRole('link', { name: 'Acme', exact: true }).waitFor();

    const from = Date.now();
    await h.clock.advance(EXPIRE_MS);
    const name = `Renewal ${Date.now()}`;
    await tab.goto(`https://${harbor}/agency/clients?create=1`);
    await signedIn(tab);
    await tab.getByTestId('start-none').click();
    await tab.locator('#client-name').fill(name);
    await tab.getByTestId('create-client').getByRole('button', { name: 'Create', exact: true }).click();
    const madeBy = Date.now() + 30_000;
    while (Date.now() < madeBy && !(await saved(tab))?.subAccounts.some((s) => s.name === name)) await settle(250);
    const first = await saved(tab);

    const second = Date.now();
    await h.clock.advance(EXPIRE_MS);
    await tab.reload();
    await signedIn(tab);
    await tab.getByTestId('agency-clients').getByRole('link', { name, exact: true }).waitFor();
    await expect.poll(async () => {
      const refreshed = await saved(tab);
      return Boolean(refreshed && first && refreshed.token !== first.token);
    }).toBe(true);
    const statuses = await Promise.all(tokenPosts(seen, from).map(statusOf));
    const after = await saved(tab);
    expect({
      listed: first?.subAccounts.some((s) => s.name === name) ?? false,
      firstRenewalKept: first !== null && first.token !== before.token,
      tokenRequests: statuses,
      secondRenewed: after !== null && first !== null && after.token !== first.token,
      stillSignedIn: await tab.getByTestId('account-menu').isVisible(),
      secondTokenRequestAfterSecondExpiry: tokenPosts(seen, second).length,
    }).toEqual({ listed: true, firstRenewalKept: true, tokenRequests: [200, 200], secondRenewed: true, stillSignedIn: true, secondTokenRequestAfterSecondExpiry: 1 });
    await context.close();
  }, 240_000);
});

const HOUR = 60 * 60_000;
const sha256hex = (text: string) => createHash('sha256').update(text).digest('hex');

const STALE_UNTIL_OWN_RENEWAL = `(() => {
  const stale = { session: window.localStorage.getItem('madops.session') };
  const getItem = Storage.prototype.getItem;
  Storage.prototype.getItem = function (key) {
    return this === window.localStorage && key === 'madops.session' && stale.session !== null ? stale.session : getItem.call(this, key);
  };
  const send = window.fetch.bind(window);
  window.fetch = async (input, init) => {
    const answer = await send(input, init);
    const url = new URL(input instanceof Request ? input.url : String(input), window.location.href);
    if (url.pathname === '/oauth/v2/token') stale.session = null;
    return answer;
  };
})()`;

function renewIn(page: Page): Promise<SavedSession | null> {
  return page.evaluate<SavedSession | null>(`Promise.all([import('/src/api/oidc.ts'), import('/src/api/session.ts')]).then(([o, s]) => o.renewSession(s.readSession()))`);
}

function handleIn(session: SavedSession | null): string {
  const handle = session?.refresh?.token;
  if (handle === undefined) throw new Error(`no refresh handle saved: ${JSON.stringify(session)}`);
  return handle;
}

const OF_CHAIN = 'handle_sha256 = $1 OR previous_handle_sha256 = $1 OR spent_handles @> ARRAY[$1]';
async function chainOf(handle: string): Promise<{ current: boolean; ended: boolean }> {
  const { rows } = await h.pools.migrator.query<{ current: boolean; ended: boolean }>(`SELECT handle_sha256 = $1 AS current, ended_at IS NOT NULL AS ended FROM identity.refresh_chains WHERE ${OF_CHAIN}`, [sha256hex(handle)]);
  const row = rows[0];
  if (rows.length !== 1 || !row) throw new Error(`${rows.length} chains hold ${handle.slice(0, 8)}…`);
  return row;
}

async function renewedAnHourAgo(handle: string): Promise<void> {
  const { rowCount } = await h.pools.migrator.query(`UPDATE identity.refresh_chains SET renewed_at = renewed_at - interval '1 hour' WHERE ${OF_CHAIN}`, [sha256hex(handle)]);
  if (rowCount !== 1) throw new Error(`${rowCount ?? 0} chains hold ${handle.slice(0, 8)}…`);
}

const staysSignedIn = (page: Page) => signedIn(page).then(() => true, () => false);

describe('two renewals of one session a moment apart', () => {
  it.each([
    ['the token handler gives it the first renewal\'s own answer', false],
    ['the token handler gives it a new handle, spending the first\'s (a chain last renewed before answers were kept, identity 0017)', true],
  ] as const)('regression: a tab renewing just after another, shown the session from before it, keeps a live handle (%s): an hour later the session renews and both tabs stay signed in', async (_name, noAnswerKept) => {
    const context = await profile([harbor]);
    const seen = recorder(context);
    const tab1 = await context.newPage();
    const before = await signInOn(tab1, harbor);
    const tab2 = await context.newPage();
    await tab2.goto(`https://${harbor}/agency/clients`);
    await signedIn(tab2);
    await settle(1_000);

    const from = Date.now();
    await tab2.evaluate(STALE_UNTIL_OWN_RENEWAL);
    const first = await renewIn(tab1);
    if (noAnswerKept) await h.pools.migrator.query('UPDATE identity.refresh_chains SET answer_sealed = NULL WHERE handle_sha256 = $1', [sha256hex(handleIn(first))]);
    const second = await renewIn(tab2);
    const both = await Promise.all(tokenPosts(seen, from).map(statusOf));
    const kept = await saved(tab2);
    const savedIsTheChains = (await chainOf(handleIn(kept))).current;

    await renewedAnHourAgo(handleIn(kept));
    const hour = Date.now();
    await h.clock.advance(HOUR);
    await Promise.all([tab1.reload(), tab2.reload()]);
    const up = await Promise.all([staysSignedIn(tab1), staysSignedIn(tab2)]);
    await Promise.all([tab1.waitForLoadState('networkidle'), tab2.waitForLoadState('networkidle')]);
    await settle(2_000);
    const later = await Promise.all(tokenPosts(seen, hour).map(statusOf));
    const after = await saved(tab1);
    expect(
      {
        bothRenewed: both,
        secondGot: first === null || second === null ? 'nothing' : handleIn(second) === handleIn(first) ? 'the first\'s handle' : 'a new handle',
        savedIsTheLast: kept !== null && second !== null && handleIn(kept) === handleIn(second),
        savedIsTheChains,
        renewedFromBefore: kept !== null && kept.token !== before.token,
        laterAsked: later.length > 0,
        laterAnswers: [...new Set(later)],
        renewedAgain: after !== null && kept !== null && after.token !== kept.token,
        up,
        sameInBothTabs: JSON.stringify(await saved(tab2)) === JSON.stringify(after),
        ended: (await chainOf(handleIn(kept))).ended,
      },
      `token requests ${JSON.stringify(both)} then ${JSON.stringify(later)}`,
    ).toEqual({
      bothRenewed: [200, 200],
      secondGot: noAnswerKept ? 'a new handle' : 'the first\'s handle',
      savedIsTheLast: true,
      savedIsTheChains: true,
      renewedFromBefore: true,
      laterAsked: true,
      laterAnswers: [200],
      renewedAgain: true,
      up: [true, true],
      sameInBothTabs: true,
      ended: false,
    });
    await context.close();
  }, 300_000);

  it('regression: two callers in one page renewing one session at once share one renewal, a caller holding the copy from before takes it without asking, and an hour later the session renews and the page stays signed in', async () => {
    const context = await profile([harbor]);
    const seen = recorder(context);
    const tab = await context.newPage();
    const before = await signInOn(tab, harbor);
    await settle(1_000);

    const from = Date.now();
    const callers = await tab.evaluate<{ tokens: (string | null)[]; handles: (string | null)[] }>(`Promise.all([import('/src/api/oidc.ts'), import('/src/api/session.ts')]).then(async ([o, s]) => {
      const held = s.readSession();
      const atOnce = await Promise.all([o.renewSession(held), o.renewSession({ ...held })]);
      const late = await o.renewSession({ ...held });
      const all = [...atOnce, late];
      return { tokens: all.map((x) => (x ? x.token : null)), handles: all.map((x) => (x && x.refresh ? x.refresh.token : null)) };
    })`);
    const renewals = await Promise.all(tokenPosts(seen, from).map(statusOf));
    const kept = await saved(tab);
    const savedIsTheChains = (await chainOf(handleIn(kept))).current;

    await renewedAnHourAgo(handleIn(kept));
    const hour = Date.now();
    await h.clock.advance(HOUR);
    await tab.reload();
    const up = await staysSignedIn(tab);
    await tab.waitForLoadState('networkidle');
    await settle(2_000);
    const later = await Promise.all(tokenPosts(seen, hour).map(statusOf));
    const after = await saved(tab);
    expect({
      renewals,
      everyCallerGotTheSaved: callers.tokens.every((t) => t === kept?.token) && callers.handles.every((r) => r === kept?.refresh?.token),
      savedIsTheChains,
      renewedFromBefore: kept !== null && kept.token !== before.token,
      laterAsked: later.length > 0,
      laterAnswers: [...new Set(later)],
      renewedAgain: after !== null && kept !== null && after.token !== kept.token,
      up,
      ended: (await chainOf(handleIn(kept))).ended,
    }).toEqual({ renewals: [200], everyCallerGotTheSaved: true, savedIsTheChains: true, renewedFromBefore: true, laterAsked: true, laterAnswers: [200], renewedAgain: true, up: true, ended: false });
    await context.close();
  }, 300_000);
});

describe('a screen saving an older copy of the session', () => {
  const inPage = <T>(page: Page, body: string): Promise<T> =>
    page.evaluate<T>(`(async () => {
      const s = await import('/src/api/session.ts');
      const o = await import('/src/api/oidc.ts');
      const iat = (t) => JSON.parse(atob(t.split('.')[1].replaceAll('-', '+').replaceAll('_', '/'))).iat;
      ${body}
    })()`);

  it('a renewal in the same second as the token before it, then a copy from before it, keeps the renewed tokens and the copy\'s Sub-accounts, and the next renewal is not refused', async () => {
    const context = await profile([harbor]);
    const seen = recorder(context);
    const tab = await context.newPage();
    await signInOn(tab, harbor);
    const from = Date.now();
    const out = await inPage<Record<string, unknown>>(
      tab,
      `
      let before = s.readSession();
      let renewed = await o.renewSession(before);
      for (let i = 0; i < 10 && renewed && iat(renewed.token) !== iat(before.token); i++) {
        before = renewed;
        renewed = await o.renewSession(before);
      }
      const extra = { id: '00000000-0000-4000-8000-0000000000aa', name: 'Listed since' };
      s.writeSession({ ...before, subAccounts: [...before.subAccounts, extra] });
      const kept = s.readSession();
      const next = await o.renewSession(kept);
      return {
        sameSecond: renewed !== null && iat(renewed.token) === iat(before.token),
        keptToken: kept?.token === renewed?.token,
        keptRefresh: kept?.refresh?.token === renewed?.refresh?.token,
        tookSubAccounts: kept?.subAccounts.some((a) => a.id === extra.id) ?? false,
        nextRenewed: next !== null && next.token !== renewed?.token,
        stillSaved: s.readSession()?.token === next?.token,
      };`,
    );
    const statuses = await Promise.all(tokenPosts(seen, from).map(statusOf));
    expect({ ...out, refused: statuses.filter((status) => status !== 200) }).toEqual({
      sameSecond: true,
      keptToken: true,
      keptRefresh: true,
      tookSubAccounts: true,
      nextRenewed: true,
      stillSaved: true,
      refused: [],
    });
    await context.close();
  }, 240_000);

  it("another User's session replaces the saved one whole, even one carrying a token this browser replaced", async () => {
    const context = await profile([harbor]);
    const tab = await context.newPage();
    await signInOn(tab, harbor);
    const out = await inPage<{ wrote: unknown; saved: unknown }>(
      tab,
      `
      const before = s.readSession();
      await o.renewSession(before);
      const other = { ...before, userId: '00000000-0000-4000-8000-0000000000bb', userName: 'Another person', subAccounts: [], refresh: { ...before.refresh, token: 'another-refresh-token' } };
      s.writeSession(other);
      return { wrote: other, saved: s.readSession() };`,
    );
    expect(out.saved).toEqual(out.wrote);
    await context.close();
  }, 240_000);
});

describe('signing out', () => {
  it("revokes the session's live refresh token at the sign-in service, as the web app's client", async () => {
    const context = await profile([harbor]);
    const tab = await context.newPage();
    await signInOn(tab, harbor);
    await h.clock.advance(EXPIRE_MS);
    await goTo(tab, 'clients');
    await tab.waitForLoadState('networkidle');
    const live = await saved(tab);
    const revoked: { url: string; form: Record<string, string> }[] = [];
    await context.route(`https://${harbor}/oauth/v2/revoke`, async (route) => {
      revoked.push({ url: route.request().url(), form: Object.fromEntries(new URLSearchParams(route.request().postData() ?? '')) });
      await route.fulfill({ status: 200, body: '' });
    });
    await tab.getByTestId('account-menu').click();
    await tab.getByRole('menuitem', { name: 'Sign out' }).click();
    await signedOut(tab);
    await settle(2_000);
    expect({ revoked, saved: await saved(tab) }).toEqual({
      revoked: [{ url: `https://${harbor}/oauth/v2/revoke`, form: { token: live?.refresh?.token ?? 'none', token_type_hint: 'refresh_token', client_id: live?.refresh?.clientId ?? 'none' } }],
      saved: null,
    });
  }, 240_000);
});

describe("a User's sessions ended by a password reset", () => {
  async function resetToken(host: string, email: string): Promise<string> {
    const mark = h.fakes.email.sent.length;
    const asked = await signIn(h).page(host).call('auth.password-reset.request', { email });
    if (!asked.ok) throw new Error(`asking for a reset: ${JSON.stringify(asked.error)}`);
    for (const end = Date.now() + 15_000; Date.now() < end; await settle(100)) {
      const mail = h.fakes.email.sent.slice(mark).find((m) => m.to.includes(email));
      const url = /https?:\/\/[^\s"'<>]+/.exec(`${mail?.text ?? ''} ${mail?.html ?? ''}`)?.[0];
      const token = url ? new URL(url.replace(/&amp;/g, '&')).searchParams.get('token') : null;
      if (token) return token;
    }
    throw new Error('no reset link came');
  }

  it("refuses an open tab's next call at once, and its renewal signs the tab out instead of getting a new token", async () => {
    const context = await profile([harbor]);
    const seen = recorder(context);
    const tab = await context.newPage();
    const session = await signInOn(tab, harbor);
    await h.clock.advance(5_000);
    const email = h.world.user(OWNER).email;
    const resetFrom = Date.now();
    const token = await resetToken(harbor, email);
    const reset = await signIn(h).page(harbor).call('auth.password-reset.complete', { token, password: `${password}-reset` });
    expect(reset.ok, JSON.stringify(reset)).toBe(true);
    password = `${password}-reset`;
    const from = Date.now();

    await goTo(tab, 'plans').catch(() => undefined);
    await signedOut(tab, 20_000);
    await settle(2_000);
    const calls = await apiCalls(seen, from);
    const statuses = await Promise.all(tokenPosts(seen, resetFrom).map(statusOf));
    const refused = (await apiCalls(seen, resetFrom)).some((c) => c.bearer === session.token && c.status === 401);
    const rest = await withToken(harbor, session.token, 'session.get', {});
    expect({
      answeredOnAnyToken: calls.filter((c) => c.bearer !== null && c.status < 400).map((c) => c.path),
      refusedOnOldToken: refused,
      renewalsTried: statuses.length <= 1 ? 'at most one' : statuses,
      saved: await saved(tab),
      restOnOldToken: rest.ok ? 'ok' : rest.error.code,
    }).toEqual({ answeredOnAnyToken: [], refusedOnOldToken: true, renewalsTried: 'at most one', saved: null, restOnOldToken: 'unauthenticated' });
    await context.close();
  }, 240_000);

  it("regression: an open tab from before a reset stays refused and signs out, even after the User signs in fresh in another browser, which works", async () => {
    const before = await profile([harbor]);
    const fresh = await profile([harbor]);
    try {
      const seenA = recorder(before);
      const tabA = await before.newPage();
      const sessionA = await signInOn(tabA, harbor);

      await h.clock.advance(5_000);
      const email = h.world.user(OWNER).email;
      const resetFrom = Date.now();
      const token = await resetToken(harbor, email);
      const reset = await signIn(h).page(harbor).call('auth.password-reset.complete', { token, password: `${password}-revive` });
      expect(reset.ok, JSON.stringify(reset)).toBe(true);
      password = `${password}-revive`;
      const from = Date.now();

      await h.clock.advance(5_000);
      const seenB = recorder(fresh);
      const fromB = Date.now();
      const tabB = await fresh.newPage();
      const sessionB = await signInOn(tabB, harbor);
      await tabB.waitForLoadState('networkidle');
      const answeredB = (await apiCalls(seenB, fromB)).filter((c) => c.bearer === sessionB.token && c.status < 400).map((c) => c.path);
      const restB = await withToken(harbor, sessionB.token, 'session.get', {});

      await h.clock.advance(5_000);
      await goTo(tabA, 'plans').catch(() => undefined);
      const out = await signedOut(tabA, 30_000).then(
        () => 'signed out',
        () => 'still signed in',
      );
      await settle(3_000);
      const calls = await apiCalls(seenA, from);
      const renewedA = [...new Set(seenA.filter((s) => s.at >= from && s.bearer !== null && s.bearer !== sessionA.token).map((s) => s.bearer as string))];
      const restOnRenewed = await Promise.all(
        renewedA.map(async (t) => {
          const res = await withToken(harbor, t, 'session.get', {});
          return res.ok ? 'ok' : res.error.code;
        }),
      );
      const restOld = await withToken(harbor, sessionA.token, 'session.get', {});
      expect({
        tabA: out,
        answeredOnAnyTokenOfA: calls.filter((c) => c.bearer !== null && c.status < 400).map((c) => c.path),
        refusedOnOldToken: (await apiCalls(seenA, resetFrom)).some((c) => c.bearer === sessionA.token && c.status === 401),
        renewalsTried: tokenPosts(seenA, resetFrom).length <= 1 ? 'at most one' : tokenPosts(seenA, resetFrom).length,
        savedA: await saved(tabA),
        restOnOldToken: restOld.ok ? 'ok' : restOld.error.code,
        restOnRenewedTokens: restOnRenewed.filter((r) => r === 'ok'),
        tabBAnswered: answeredB.length > 0 && restB.ok,
      }).toEqual({
        tabA: 'signed out',
        answeredOnAnyTokenOfA: [],
        refusedOnOldToken: true,
        renewalsTried: 'at most one',
        savedA: null,
        restOnOldToken: 'unauthenticated',
        restOnRenewedTokens: [],
        tabBAnswered: true,
      });
    } finally {
      await before.close();
      await fresh.close();
    }
  }, 240_000);
});

describe('a staff User removed by the Owner', () => {
  const ADMIN = 'Admin of Harbor';
  it("regression: a removed User's open tab is signed out at its next call, with no call answered and at most one renewal", async () => {
    const admin = { name: ADMIN, password: signIn(h).setPassword(ADMIN) };
    const context = await profile([harbor]);
    const seen = recorder(context);
    const tab = await context.newPage();
    await signInOn(tab, harbor, admin);
    const owner = h.as(OWNER, { subAccount: null }).driver('rest');
    const userId = h.world.user(ADMIN).id;
    const removed = await owner.call('users.remove', { userId });
    expect(removed.ok, JSON.stringify(removed)).toBe(true);
    try {
      const from = Date.now();
      if (await tab.locator('[data-agency-page="clients"]').first().isVisible().catch(() => false)) await goTo(tab, 'clients').catch(() => undefined);
      const out = await signedOut(tab, 30_000).then(
        () => 'signed out',
        () => 'still signed in',
      );
      await settle(3_000);
      const calls = await apiCalls(seen, from);
      expect({
        tab: out,
        answered: calls.filter((c) => c.bearer !== null && c.status < 400).map((c) => c.path),
        renewals: tokenPosts(seen, from).length <= 1 ? 'at most one' : tokenPosts(seen, from).length,
        saved: await saved(tab),
      }).toEqual({ tab: 'signed out', answered: [], renewals: 'at most one', saved: null });
    } finally {
      await context.close();
      await owner.call('users.restore', { userId });
    }
  }, 240_000);
});

describe('a framed page', () => {
  const framer = () => `https://www.${harbor.split('.').slice(1).join('.')}`;

  async function framing(context: BrowserContext, src: string): Promise<Page> {
    await context.route(`${framer()}/**`, (route) =>
      route.fulfill({ status: 200, contentType: 'text/html', body: `<!doctype html><title>A site</title><iframe id="widget" src="${src}" style="width:900px;height:700px"></iframe>` }),
    );
    const page = await context.newPage();
    await page.goto(`${framer()}/`);
    return page;
  }

  it("/book framed by a page of the same site, while the Brand host is signed in, runs signed out: no bearer token, and the frame's own script reads no session", async () => {
    const context = await profile([harbor]);
    const seen = recorder(context);
    const tab = await context.newPage();
    const session = await signInOn(tab, harbor);
    const from = Date.now();
    const site = await framing(context, `https://${harbor}/book/new-patient-exam`);
    const frame = site.frames().find((f) => f.url().startsWith(`https://${harbor}/`)) ?? null;
    if (frame === null) throw new Error('the booking page was not framed');
    await frame.waitForLoadState('networkidle');
    await settle(2_000);
    const fromFrame = seen.filter((s) => s.at >= from && s.request.frame() !== s.request.frame().page().mainFrame());
    const read = await frame.evaluate(`(async () => {
      const s = await import('/src/api/session.ts');
      return { storage: window.localStorage.getItem('madops.session') !== null, session: s.readSession() };
    })()`);
    expect({
      calledTheApi: fromFrame.some((s) => s.path.startsWith('/api/')),
      bearer: fromFrame.filter((s) => s.bearer !== null).map((s) => s.path),
      read,
      topStillSignedIn: (await saved(tab))?.token === session.token,
    }).toEqual({ calledTheApi: true, bearer: [], read: { storage: true, session: null }, topStillSignedIn: true });
    await context.close();
  }, 240_000);

  it("an app page set straight as a frame's src shows no signed-in page and reads no data", async () => {
    const context = await profile([harbor]);
    const seen = recorder(context);
    const tab = await context.newPage();
    await signInOn(tab, harbor);
    const from = Date.now();
    const site = await framing(context, `https://${harbor}/agency/clients`);
    await settle(1_000);
    const frame = site.frames().find((f) => f.url().startsWith(`https://${harbor}/`)) ?? null;
    if (frame === null) throw new Error('the app page was not framed');
    await frame.waitForLoadState('networkidle');
    await settle(3_000);
    const fromFrame = seen.filter((s) => s.at >= from && s.request.frame() !== s.request.frame().page().mainFrame());
    const tools = fromFrame.filter((s) => s.path.startsWith('/api/')).map((s) => s.path.replace(/^\/api\/(tools\/)?/, ''));
    expect({
      at: new URL(frame.url()).pathname,
      signedInChrome: await frame.locator('[data-testid="account-menu"]').count(),
      bearer: fromFrame.filter((s) => s.bearer !== null).map((s) => s.path),
      readClients: tools.some((t) => t.includes('clients.list')),
    }).toEqual({ at: '/sign-in', signedInChrome: 0, bearer: [], readClients: false });
    await context.close();
  }, 240_000);
});

describe('the session is per Brand host', () => {
  it("signing in on one Brand's host gives nothing on another Brand's host, of the same site or not", async () => {
    const owner = h.as(OWNER, { subAccount: null }).driver('rest');
    const made = async (name: string) => {
      const out = await owner.call('brands.create', { name });
      if (!out.ok) throw new Error(`making ${name}: ${JSON.stringify(out.error)}`);
      return (out.data as { appHost: string }).appHost;
    };
    const bay = await made(`Bay ${Date.now()}`);
    const cove = await made(`Cove ${Date.now()}`);
    const juniper = h.world.brand('Juniper').host;
    const context = await profile([bay, cove, juniper]);
    const seen = recorder(context);
    const tab = await context.newPage();
    const session = await signInOn(tab, bay);
    const from = Date.now();
    const elsewhere: Record<string, unknown> = {};
    for (const host of [cove, juniper]) {
      const page = await context.newPage();
      await page.goto(`https://${host}/agency`);
      await page.waitForLoadState('networkidle');
      await page.waitForURL((u) => u.pathname === '/sign-in', { timeout: 30_000 }).catch(() => undefined);
      await settle(2_000);
      elsewhere[host === cove ? 'cove' : 'juniper'] = {
        at: new URL(page.url()).pathname,
        session: await page.evaluate(`import('/src/api/session.ts').then((s) => s.readSession())`),
        bearer: seen.filter((s) => s.at >= from && s.request.frame().page() === page && s.bearer !== null).map((s) => s.path),
      };
    }
    expect({ bay: (await saved(tab))?.token === session.token, ...elsewhere }).toEqual({
      bay: true,
      cove: { at: '/sign-in', session: null, bearer: [] },
      juniper: { at: '/sign-in', session: null, bearer: [] },
    });
    await context.close();
  }, 240_000);
});

describe("the server's frame rules", () => {
  let server: Server | null = null;
  let port = 0;

  async function start(): Promise<void> {
    if (server !== null) return;
    const web = mkdtempSync(join(tmpdir(), 'mados-web-'));
    writeFileSync(join(web, 'index.html'), '<!doctype html><title>app</title>');
    const root = resolve(import.meta.dirname, '../..');
    const { startHttp } = (await import(join(root, 'apps/api/src/http.ts'))) as { startHttp: (options: Record<string, unknown>) => Promise<Server> };
    server = await startHttp({
      port: 0,
      role: 'api',
      version: 'test',
      fetch: () => Promise.resolve(new Response('not found', { status: 404 })),
      webRoot: web,
      database: { query: () => Promise.resolve({ rows: [] }) },
    });
    port = (server.address() as AddressInfo).port;
  }

  afterAll(async () => {
    await new Promise<void>((done) => (server === null ? done() : server.close(() => done())));
  });

  function headersOf(path: string): Promise<{ ancestors: string; xfo: string }> {
    return new Promise((done, fail) => {
      const asked = httpRequest({ host: '127.0.0.1', port, path, method: 'GET', headers: { host: 'app.harbor.example', accept: 'text/html' } }, (response) => {
        response.resume();
        const csp = String(response.headers['content-security-policy'] ?? '');
        done({ ancestors: /frame-ancestors ([^;]*)/.exec(csp)?.[1]?.trim() ?? '(none)', xfo: String(response.headers['x-frame-options'] ?? '(none)') });
      });
      asked.on('error', fail);
      asked.end();
    });
  }

  it('frames the sign-in pages and the signed-in app on their own host only, and a booking page on any https site', async () => {
    await start();
    const own = ['/', '/sign-in', '/sign-in/callback', '/agency', '/agency/clients', '/s/00000000-0000-0000-0000-000000000000/contacts', '/operator', '/portal/acme'];
    const book = ['/book/new-patient-exam'];
    const seen: Record<string, unknown> = {};
    for (const path of [...own, ...book]) seen[path] = await headersOf(path);
    expect(seen).toEqual({
      ...Object.fromEntries(own.map((path) => [path, { ancestors: "'self'", xfo: 'SAMEORIGIN' }])),
      ...Object.fromEntries(book.map((path) => [path, { ancestors: 'https: http://localhost:* http://*.localhost:*', xfo: '(none)' }])),
    });
  });
});

