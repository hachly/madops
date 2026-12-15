// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { randomUUID } from 'node:crypto';
import dns from 'node:dns';
import { mkdirSync, readdirSync, statSync } from 'node:fs';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import type { AttackChecks } from '../../tests/src/acceptance/attacks.ts';
import type { Harness } from '../../tests/src/boot.ts';
import type { BrowserPage } from '../../tests/src/browser.ts';
import type { Driver, Outcome } from '../../tests/src/drivers.ts';
import { script } from '../_support/ai-gateway.ts';
import { funded } from '../_support/email.ts';
import { MINUTE, fifteenMinutes, pass } from '../_support/marketing.ts';
import { ADMIN, rest } from '../_support/steps.ts';
import { aiPlain, aiSettings, reviewIn, reviewNow } from '../reputation/support-a.ts';

const SITE = 'google-business';
const WAIT = 20_000;
const GOOGLE_HOST = /(^|\.)(google|googleapis|gstatic|googleusercontent)\.com$/i;
const SIZES = { desktop: { width: 1440, height: 900 }, phone: { width: 390, height: 844 } } as const;
type Theme = 'light' | 'dark';
type Size = keyof typeof SIZES;

interface Connected {
  source: { id: string; name?: string; status: string } | null;
  sources: { id: string; name?: string; status: string }[];
  signInUrl: string | null;
  imported: number;
  choices: { ref: string; name: string }[];
  leftOut: { name: string; why: string }[];
  notConnected: string[];
  pending: string | null;
}

const ok = <T>(outcome: Outcome, what: string): T => {
  if (!outcome.ok) throw new Error(`${what}: ${outcome.error.code} ${outcome.error.message} ${JSON.stringify(outcome.error.fields ?? [])}`);
  return outcome.data as T;
};
const said = (outcome: Outcome): string => (outcome.ok ? 'ok' : `${outcome.error.code}: ${outcome.error.message} ${(outcome.error.fields ?? []).map((f) => `${f.path}: ${f.message}`).join(' ')}`);
const admin = (h: Harness): Driver => rest(h, ADMIN, 'Acme');
const google = (h: Harness) => h.fakes.socialApis.googleBusiness;

function watchRealGoogle(): { seen: string[]; stop: () => void } {
  const seen: string[] = [];
  const real = { fetch: globalThis.fetch, lookup: dns.lookup, promised: dns.promises.lookup };
  globalThis.fetch = ((input: Parameters<typeof fetch>[0], init?: Parameters<typeof fetch>[1]) => {
    const url = typeof input === 'string' ? input : input instanceof URL ? input.href : input.url;
    try {
      if (GOOGLE_HOST.test(new URL(url).hostname)) seen.push(`fetch ${url}`);
    } catch {
    }
    return real.fetch(input, init);
  }) as typeof fetch;
  const looked = (host: unknown) => {
    if (typeof host === 'string' && GOOGLE_HOST.test(host)) seen.push(`lookup ${host}`);
  };
  const lookups = dns as unknown as { lookup: typeof dns.lookup };
  const promised = dns.promises as unknown as { lookup: typeof dns.promises.lookup };
  lookups.lookup = function (this: unknown, host: string, ...rest: unknown[]) {
    looked(host);
    return (real.lookup as (...a: unknown[]) => unknown).call(this, host, ...rest);
  } as typeof dns.lookup;
  promised.lookup = function (this: unknown, host: string, ...rest: unknown[]) {
    looked(host);
    return (real.promised as (...a: unknown[]) => unknown).call(this, host, ...rest);
  } as typeof dns.promises.lookup;
  return {
    seen,
    stop: () => {
      globalThis.fetch = real.fetch;
      lookups.lookup = real.lookup;
      promised.lookup = real.promised;
    },
  };
}

const fakeGoogleHosts = (h: Harness, mark: number): string[] => [...new Set(h.fakes.http.requests.slice(mark).map((r) => new URL(r.url).host).filter((host) => GOOGLE_HOST.test(host)))].sort();

function stateOrigin(state: string): string | null {
  const dot = state.lastIndexOf('.');
  if (dot <= 0) return null;
  try {
    const body = JSON.parse(Buffer.from(state.slice(0, dot), 'base64url').toString('utf8')) as { o?: unknown };
    return typeof body.o === 'string' ? body.o : null;
  } catch {
    return null;
  }
}

async function signedIn(h: Harness): Promise<{ link: URL; state: string; returnTo: string }> {
  const asked = ok<Connected>(await admin(h).call('review-sources.connect', { site: SITE }), 'asking for the Google sign-in link');
  if (!asked.signInUrl) throw new Error(`no sign-in link: ${JSON.stringify(asked)}`);
  const link = new URL(asked.signInUrl);
  const state = link.searchParams.get('state') ?? '';
  const returnTo = link.searchParams.get('redirect_uri') ?? '';
  return { link, state, returnTo };
}

function account(h: Harness, places: readonly { title: string; town: string; verified?: boolean; placeId?: string | null }[]) {
  const tag = randomUUID().slice(0, 6);
  const made = google(h).account({ name: `Harbour Lane ${tag}` });
  const locations = google(h).places(made.ref, places.map((p) => ({ ...p, title: `${p.title} ${tag}` })));
  return { ...made, locations, tag };
}

function shotDir(): string {
  const logs = fileURLToPath(new URL('../../.check/logs/', import.meta.url));
  let newest = '';
  let at = 0;
  try {
    for (const name of readdirSync(logs)) {
      const s = statSync(join(logs, name));
      if (s.isDirectory() && s.mtimeMs > at) {
        at = s.mtimeMs;
        newest = name;
      }
    }
  } catch {
  }
  const dir = join(logs, newest, 'google-reviews');
  mkdirSync(dir, { recursive: true });
  return dir;
}

async function shoot(page: BrowserPage, name: string): Promise<void> {
  await page.waitForTimeout(300);
  await page.screenshot({ path: join(shotDir(), `${name}.png`) }).catch(() => undefined);
}

function lookOf(given: Readonly<Record<string, string>> | undefined): { theme: Theme; size: Size } {
  return { theme: given?.['theme'] === 'dark' ? 'dark' : 'light', size: given?.['size'] === 'phone' ? 'phone' : 'desktop' };
}

async function appPage(h: Harness, look: { theme: Theme; size: Size }): Promise<{ page: BrowserPage; host: string; at: (rest: string) => string }> {
  const host = h.as(ADMIN, { subAccount: 'Acme' }).host;
  const browser = await h.browser();
  const page = await browser.page({ as: ADMIN, subAccount: 'Acme', host });
  await page.setViewportSize(SIZES[look.size]);
  await page.addInitScript({ content: `localStorage.setItem('madops.preferences', JSON.stringify({ theme: ${JSON.stringify(look.theme)} }))` });
  return { page, host, at: (rest) => `https://${host}${browser.path('Acme', rest)}` };
}

async function themed(page: BrowserPage, theme: Theme): Promise<void> {
  await page.waitForFunction((t) => (globalThis as unknown as { document: { documentElement: { classList: { contains(c: string): boolean } } } }).document.documentElement.classList.contains(t), theme, { timeout: 30_000 });
}

function browserGoogle(page: BrowserPage): string[] {
  const seen: string[] = [];
  page.context().on('request', (request) => {
    try {
      if (GOOGLE_HOST.test(new URL(request.url()).hostname)) seen.push(request.url().split('?')[0] ?? '');
    } catch {
    }
  });
  return seen;
}

async function layoutOf(page: BrowserPage, dialogId: string, inside: string): Promise<{ sideways: boolean; dialogFits: boolean | null; buttonOnScreen: boolean | null }> {
  const view = page.viewportSize();
  const sideways = await page.evaluate(() => {
    const w = globalThis as unknown as { document: { documentElement: { scrollWidth: number } }; innerWidth: number };
    return w.document.documentElement.scrollWidth > w.innerWidth + 1;
  });
  const box = await page.getByTestId(dialogId).boundingBox();
  const button = page.getByTestId(inside);
  await button.scrollIntoViewIfNeeded({ timeout: WAIT }).catch(() => undefined);
  const b = await button.boundingBox();
  return {
    sideways,
    dialogFits: box === null || view === null ? null : box.x >= -1 && box.x + box.width <= view.width + 1,
    buttonOnScreen: b === null || view === null ? null : b.x >= -1 && b.x + b.width <= view.width + 1 && b.y >= -1 && b.y + b.height <= view.height + 1,
  };
}

const checks: AttackChecks = {
  async 'a Google sign-in reaching one location'({ h, expect }) {
    const watch = watchRealGoogle();
    const mark = h.fakes.http.requests.length;
    try {
      const a = account(h, [{ title: 'Harbour Lane Dental', town: 'Leeds' }]);
      const [location] = a.locations;
      if (!location) throw new Error('no location made');
      const body = `Painless filling and a kind dentist ${randomUUID().slice(0, 6)}`;
      google(h).leave(location, { rating: 5, body, author: 'Priya Shah' });
      const { link, state, returnTo } = await signedIn(h);
      const done = ok<Connected>(await admin(h).call('review-sources.connect', { site: SITE, code: a.code, state }), 'connecting with the code and state Google handed back');
      const read = done.source ? await reviewIn(h, expect, done.source.id, body) : null;
      const again = said(await admin(h).call('review-sources.connect', { site: SITE, code: a.code, state }));
      return {
        link: { host: link.host, clientId: link.searchParams.get('client_id'), scope: link.searchParams.get('scope'), returnHost: returnTo === '' ? '' : new URL(returnTo).host, hasState: state !== '', challenge: link.searchParams.get('code_challenge') !== null },
        connected: { status: done.source?.status ?? null, sources: done.sources.length, imported: done.imported, choices: done.choices.length, pending: done.pending },
        read: read ? { rating: read.rating, body: read.body } : null,
        again,
        fakeHosts: fakeGoogleHosts(h, mark),
        realGoogle: watch.seen,
      };
    } finally {
      watch.stop();
    }
  },

  async 'a Google sign-in reaching several locations'({ h, expect }) {
    void expect;
    const watch = watchRealGoogle();
    try {
      const a = account(h, [
        { title: 'Harbour Lane Dental', town: 'Leeds' },
        { title: 'Harbour Lane Dental', town: 'York' },
        { title: 'Harbour Lane Dental', town: 'Hull', verified: false },
        { title: 'Harbour Lane Kids', town: 'Selby', placeId: null },
      ]);
      const before = ok<{ sources: { id: string; site: string }[] }>(await admin(h).call('review-sources.list', {}), 'listing the sources').sources.filter((s) => s.site === SITE).length;
      const { state } = await signedIn(h);
      const first = ok<Connected>(await admin(h).call('review-sources.connect', { site: SITE, code: a.code, state }), 'connecting with the code and state');
      const leeds = first.choices.find((c) => c.name.includes('Leeds'));
      const chosen = leeds ? ok<Connected>(await admin(h).call('review-sources.connect', { site: SITE, pending: first.pending, refs: [leeds.ref] }), 'choosing Leeds') : null;
      const after = ok<{ sources: { id: string; site: string; name?: string }[] }>(await admin(h).call('review-sources.list', {}), 'listing the sources again').sources.filter((s) => s.site === SITE);
      const untagged = (name: string) => name.replace(` ${a.tag}`, '');
      return {
        locations: a.locations,
        first: { source: first.source, sources: first.sources.length, choices: first.choices.map((c) => untagged(c.name)), leftOut: first.leftOut.map((l) => ({ name: untagged(l.name), why: l.why })), pending: first.pending !== null },
        chosen: chosen ? { sources: chosen.sources.map((s) => untagged(s.name ?? s.id)), notConnected: chosen.notConnected, pending: chosen.pending } : null,
        listed: after.length - before,
        realGoogle: watch.seen,
      };
    } finally {
      watch.stop();
    }
  },

  async 'Reviews AI in auto mode on Google'({ h, expect }) {
    const watch = watchRealGoogle();
    await funded(h, expect);
    await aiPlain(h, expect);
    try {
      await aiSettings(h, expect, { aiMode: 'auto', aiWait: { value: 1, unit: 'minutes' } });
      const a = account(h, [{ title: 'Harbour Lane Dental', town: 'Leeds' }]);
      const [location] = a.locations;
      if (!location) throw new Error('no location made');
      const { state } = await signedIn(h);
      const source = ok<Connected>(await admin(h).call('review-sources.connect', { site: SITE, code: a.code, state }), 'connecting Google').source;
      if (!source) throw new Error('no source connected');
      const words = 'Thank you so much, Priya. We are glad the filling went well.';
      const body = `Booked in the same week ${randomUUID().slice(0, 6)}`;
      script(h, [{ text: words, for: body }]);
      google(h).leave(location, { rating: 5, body, author: 'Priya Shah' });
      await fifteenMinutes(h);
      const review = await reviewIn(h, expect, source.id, body);
      await pass(h, 30 * MINUTE);
      const now = await reviewNow(h, expect, review.id);
      const atGoogle = google(h).reviewsAt(location).find((r) => r.body === body)?.reply ?? null;
      return { words, draft: now.replyDraft ?? null, reply: (now as { reply?: { body?: string } | null }).reply?.body ?? null, atGoogle, realGoogle: watch.seen };
    } finally {
      await aiPlain(h, expect);
      watch.stop();
    }
  },

  async 'the connect screen signs in to Google and picks a location'({ h, expect, given }) {
    void expect;
    const look = lookOf(given);
    const name = `${look.theme}-${look.size}`;
    const watch = watchRealGoogle();
    const mark = h.fakes.http.requests.length;
    const a = account(h, [
      { title: 'Harbour Lane Dental', town: 'Leeds' },
      { title: 'Harbour Lane Dental', town: 'York' },
      { title: 'Harbour Lane Dental', town: 'Hull', verified: false },
    ]);
    const { page, at } = await appPage(h, look);
    const asked: string[] = [];
    const trace: string[] = [];
    const inBrowser = browserGoogle(page);
    let origins = { state: null as string | null, page: '' };
    try {
      const context = page.context();
      await context.route('https://accounts.google.com/**', async (route) => {
        const url = new URL(route.request().url());
        asked.push(url.toString());
        origins = { ...origins, state: stateOrigin(url.searchParams.get('state') ?? '') };
        const back = new URL(url.searchParams.get('redirect_uri') ?? 'https://hooks.invalid/');
        back.searchParams.set('code', a.code);
        back.searchParams.set('state', url.searchParams.get('state') ?? '');
        await route.fulfill({ status: 200, headers: { 'content-type': 'text/html' }, body: `<!doctype html><title>Google</title><script>location.replace(${JSON.stringify(back.toString())})</script>` });
      });
      await context.route('https://hooks.mados.test/**', async (route) => {
        const answer = await h.api.fetch(new Request(route.request().url(), { method: route.request().method() }));
        const headers: Record<string, string> = {};
        answer.headers.forEach((value, key) => (headers[key] = value));
        const body = Buffer.from(await answer.arrayBuffer());
        const text = body.toString('utf8');
        const target = /postMessage\(.*?,("[^"]*")\)/.exec(text)?.[1] ?? 'none';
        trace.push(`our sign-in page answered ${answer.status} coop=${headers['cross-origin-opener-policy'] ?? '-'}, posting to ${target}: ${text.replace(/<script[\s\S]*<\/script>/, '').replace(/<[^>]+>/g, ' ').replace(/\s+/g, ' ').trim().slice(0, 120)}`);
        await route.fulfill({ status: answer.status, headers, body });
      });
      page.on('console', (m) => trace.push(`page console: ${m.text().slice(0, 200)}`));
      const held = ok<{ sources: { site: string; status: string }[] }>(await admin(h).call('review-sources.list', {}), 'listing the sources').sources.filter((s) => s.site === SITE && s.status !== 'disconnected').length;
      await page.goto(`${at('reputation/settings')}?section=integrations`);
      await themed(page, look.theme);
      origins = { ...origins, page: await page.evaluate(() => (globalThis as unknown as { location: { origin: string } }).location.origin) };
      await page.getByTestId(`integration-connect-${SITE}`).click({ timeout: WAIT });
      const dialog = page.getByTestId('connect-site-dialog');
      await dialog.waitFor({ state: 'visible', timeout: WAIT });
      await shoot(page, `1-dialog-${name}`);
      await dialog.getByTestId('connect-site-sign-in').click();
      const popup = page.waitForEvent('popup', { timeout: WAIT });
      await page.getByTestId('google-disclosure-continue').click({ timeout: WAIT });
      const opened = await popup;
      opened.on('console', (m) => trace.push(`popup console: ${m.text().slice(0, 200)}`));
      opened.on('framenavigated', (f) => {
        if (f === opened.mainFrame()) trace.push(`popup at ${f.url().split('?')[0] ?? ''}`);
      });
      const closedItself = await opened.waitForEvent('close', { timeout: WAIT }).then(() => true, () => false);
      trace.push(closedItself ? 'popup closed itself' : `popup still open at ${opened.url().split('?')[0] ?? ''}`);
      const pickers = dialog.getByTestId('connect-site-locations');
      const picking = await pickers.waitFor({ state: 'visible', timeout: WAIT }).then(() => true, () => false);
      const offered = picking ? (await dialog.getByTestId('connect-site-location').locator('xpath=..').allInnerTexts()).map((t) => t.replace(/\s+/g, ' ').replace(` ${a.tag}`, '').trim()) : [];
      const leftOut = picking ? ((await dialog.getByTestId('connect-site-left-out').innerText().catch(() => '')) ?? '').replace(/\s+/g, ' ').replace(` ${a.tag}`, '').trim() : '';
      let connected: string[] = [];
      let closed = false;
      let layout: Awaited<ReturnType<typeof layoutOf>> | null = null;
      let card = { held, shows: null as number | null, status: '' };
      if (picking) {
        layout = await layoutOf(page, 'connect-site-dialog', 'connect-site-locations-finish');
        await pickers.scrollIntoViewIfNeeded().catch(() => undefined);
        await shoot(page, `2-locations-${name}`);
        const boxes = dialog.getByTestId('connect-site-location');
        for (let i = 0; i < (await boxes.count()); i++) {
          const label = ((await boxes.nth(i).locator('xpath=..').innerText()) ?? '').trim();
          if (!label.includes('Leeds') && (await boxes.nth(i).getAttribute('data-state')) === 'checked') await boxes.nth(i).click();
        }
        await dialog.getByTestId('connect-site-locations-finish').click();
        closed = await dialog.waitFor({ state: 'hidden', timeout: WAIT }).then(() => true, () => false);
        const list = ok<{ sources: { site: string; name?: string; status: string }[] }>(await admin(h).call('review-sources.list', {}), 'listing the sources').sources;
        connected = list.filter((s) => s.site === SITE && s.status === 'connected' && (s.name ?? '').includes(a.tag)).map((s) => (s.name ?? '').replace(` ${a.tag}`, ''));
        const googleCard = page.getByTestId(`integration-${SITE}`);
        await googleCard.scrollIntoViewIfNeeded().catch(() => undefined);
        const cardNow = async () => {
          const text = ((await googleCard.innerText().catch(() => '')) ?? '').replace(/\s+/g, ' ');
          const count = /(\d+) accounts?\b/.exec(text)?.[1];
          return { held, shows: count === undefined ? null : Number(count), status: /\bNot connected\b/.test(text) ? 'not connected' : /\bNeeds/i.test(text) ? 'needs reconnect' : /\bConnected\b/.test(text) ? 'connected' : text.slice(0, 120) };
        };
        for (const until = Date.now() + WAIT; ; await page.waitForTimeout(250)) {
          card = await cardNow();
          if (card.shows === held + 1 || Date.now() > until) break;
        }
        await shoot(page, `3-connected-${name}`);
      }
      const saying = picking ? '' : ((await dialog.innerText().catch(() => '')) ?? '').replace(/\s+/g, ' ').slice(0, 600);
      return { asked: asked.map((u) => new URL(u).host), origins, picking, offered, leftOut, layout, connected, closed, card, said: saying, trace, fakeHosts: fakeGoogleHosts(h, mark), browserGoogle: [...new Set(inBrowser)], realGoogle: watch.seen };
    } finally {
      watch.stop();
      await page.context().close().catch(() => undefined);
    }
  },

  async 'an install with no Google app of its own'({ h, expect, given }) {
    void expect;
    const look = lookOf(given);
    const name = `${look.theme}-${look.size}`;
    const watch = watchRealGoogle();
    const { page, at } = await appPage(h, look);
    const inBrowser = browserGoogle(page);
    try {
      const sites = ok<{ sites: { name: string }[] }>(await admin(h).call('review-sources.sites', {}), 'listing the review sites').sites.map((s) => s.name);
      const connecting = await admin(h).call('review-sources.connect', { site: SITE });
      const refused = connecting.ok ? null : { code: connecting.error.code, fields: (connecting.error.fields ?? []).map((f) => f.path), message: connecting.error.message };
      await page.goto(at('reputation/google-profile'));
      await themed(page, look.theme);
      const connect = page.getByTestId('google-connect');
      await connect.click({ timeout: WAIT });
      const notice = page.getByTestId('google-unavailable');
      const unavailable = await notice.waitFor({ state: 'visible', timeout: WAIT }).then(() => true, () => false);
      const unavailableSays = unavailable ? ((await notice.innerText()) ?? '').replace(/\s+/g, ' ').trim() : ((await page.getByTestId('reputation-google-profile').innerText().catch(() => '')) ?? '').replace(/\s+/g, ' ').slice(0, 400);
      const profileDialog = (await page.getByTestId('connect-site-dialog').count()) > 0;
      await shoot(page, `4-no-google-app-profile-${name}`);
      await page.goto(`${at('reputation/settings')}?section=integrations`);
      const none = page.getByTestId('integrations-none-offered');
      const noneOffered = await none.waitFor({ state: 'visible', timeout: WAIT }).then(() => true, () => false);
      const noneSays = noneOffered ? ((await none.innerText()) ?? '').replace(/\s+/g, ' ').trim() : ((await page.getByTestId('reputation-integrations').innerText().catch(() => '')) ?? '').replace(/\s+/g, ' ').slice(0, 400);
      const googleCard = (await page.getByTestId(`integration-${SITE}`).count()) > 0;
      await shoot(page, `5-no-google-app-sites-${name}`);
      return { sites, refused, unavailable, unavailableSays, profileDialog, noneOffered, noneSays, googleCard, browserGoogle: [...new Set(inBrowser)], realGoogle: watch.seen };
    } finally {
      watch.stop();
      await page.context().close().catch(() => undefined);
    }
  },
};

export default checks;
