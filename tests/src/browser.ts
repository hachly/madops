// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { Server } from 'node:http';
import type { APIResponse, Browser, BrowserContext, Page, Route } from '@playwright/test';

export type BrowserPage = Page;
import type { Harness } from './boot.ts';
import { WEB_BUILD_ENV, WEB_ROOT } from './web-build.ts';
import { fakesHandler } from './cli/fakes-handler.ts';
import { serve } from './cli/serve.ts';
import { serveLiveSocket } from './fakes-live.ts';
import { NEUTRAL_DOMAIN } from './modules/brands.ts';
import { SCRIPTS_DOMAIN } from './modules/platform.ts';

export interface BrowserPageOptions {
  as?: string;
  member?: { contactId: string; portal: string; subject?: string; name?: string };
  subAccount?: string | null;
  host?: string;
  locale?: string;
  timezoneId?: string;
  phone?: { width: number; height: number };
}

export interface HarnessBrowserOptions {
  source?: boolean;
}

export interface HarnessBrowser {
  readonly origin: string;
  page(options?: BrowserPageOptions): Promise<Page>;
  path(subAccount: string, rest?: string): string;
  close(): Promise<void>;
}

const IMAGE_HOST = `images.${NEUTRAL_DOMAIN}`;

export async function serveHost(context: BrowserContext, host: string, web: string, api?: string): Promise<void> {
  await context.route(`https://${host}/**`, (route) => whileOpen(async () => {
    const request = route.request();
    const url = new URL(request.url());
    const response = await fetchOrAbort(route, { url: `${web}${url.pathname}${url.search}`, headers: { ...request.headers(), 'x-forwarded-host': host }, maxRedirects: 0 });
    if (response === undefined) return;
    const location = response.status() >= 300 && response.status() < 400 ? response.headers()['location'] : undefined;
    if (location !== undefined && request.isNavigationRequest()) {
      await route.fulfill({ status: 200, contentType: 'text/html', body: `<script>location.replace(${JSON.stringify(new URL(location, url).href)})</script>` });
    } else {
      await route.fulfill({ response });
    }
  }));
  if (api === undefined) return;
  await context.route(`https://${IMAGE_HOST}/**`, (route) => whileOpen(async () => {
    const url = new URL(route.request().url());
    const response = await fetchOrAbort(route, { url: `${api}${url.pathname}${url.search}`, headers: { 'x-forwarded-host': IMAGE_HOST } });
    if (response !== undefined) await route.fulfill({ response });
  }));
}

const TRANSIENT = /ECONNRESET|ECONNREFUSED|EPIPE|socket hang up/i;

function frameGone(route: Route): boolean {
  try {
    const frame = route.request().frame();
    return frame.isDetached() || frame.page().isClosed();
  } catch {
    return false;
  }
}

async function fetchOrAbort(route: Route, options: Parameters<Route['fetch']>[0]): Promise<APIResponse | undefined> {
  const method = route.request().method();
  const again = method === 'GET' || method === 'HEAD';
  const waits = [50, 200];
  for (let attempt = 0; ; attempt++) {
    try {
      return await route.fetch(options);
    } catch (error) {
      if (error instanceof Error && error.name === 'TimeoutError') {
        const gone = frameGone(route);
        if (again && gone) return undefined;
        const path = new URL(route.request().url()).pathname;
        const deadline = /Timeout (\d+)ms exceeded/i.exec(error.message)?.[1];
        const summary = deadline ? `Timeout ${deadline}ms exceeded` : 'Timeout exceeded';
        if (!gone) await whileOpen(() => route.abort('timedout'));
        const { errors } = await import('@playwright/test');
        throw new errors.TimeoutError(`${method} ${path}: route.fetch: ${summary}.`);
      }
      const first = String(error).split('\n')[0] ?? '';
      const code = typeof error === 'object' && error !== null && 'code' in error ? String(error.code) : '';
      if (!TRANSIENT.test(first) && !TRANSIENT.test(code)) throw error;
      const wait = waits[attempt];
      if (wait === undefined || (!again && !/ECONNREFUSED/i.test(`${first} ${code}`))) {
        process.stderr.write(`harness browser: ${method} ${new URL(route.request().url()).pathname} aborted after ${attempt + 1} tries: ${first}\n`);
        await route.abort('connectionreset');
        return undefined;
      }
      await new Promise((resolve) => setTimeout(resolve, wait));
    }
  }
}

async function whileOpen(work: () => Promise<void>): Promise<void> {
  try {
    await work();
  } catch (error) {
    if (/Request context disposed|has been closed|Target closed|Fetch response has been disposed|Route is already handled/i.test(String(error))) return;
    throw error;
  }
}

const port = (server: Server): number => {
  const address = server.address();
  if (address === null || typeof address === 'string') throw new Error('the server has no port');
  return address.port;
};

function apiFront(h: Harness, web: () => string | null) {
  return (request: Request): Promise<Response> | Response => {
    const url = new URL(request.url);
    const host = request.headers.get('x-forwarded-host') ?? url.host;
    const headers = new Headers(request.headers);
    headers.delete('x-forwarded-host');
    headers.set('host', host);
    if (headers.get('origin') !== null && headers.get('origin') === web()) headers.set('origin', `https://${host}`);
    return h.api.fetch(new Request(`https://${host}${url.pathname}${url.search}`, { method: request.method, headers, body: request.body, duplex: 'half' }));
  };
}

export async function startBrowser(h: Harness, options: HarnessBrowserOptions = {}): Promise<HarnessBrowser> {
  let webOrigin: string | null = null;
  const api = await serve(0, apiFront(h, () => webOrigin));
  const fakes = await serve(0, fakesHandler(h));
  const stopLive = serveLiveSocket(api, h.fakes.live);
  const closers: (() => Promise<void> | void)[] = [() => void api.close(), () => void fakes.close(), stopLive];
  try {
    const saved = { api: process.env['PORT_API'], fakes: process.env['PORT_FAKES'] };
    process.env['PORT_API'] = String(port(api));
    process.env['PORT_FAKES'] = String(port(fakes));
    const built = options.source === true ? undefined : process.env[WEB_BUILD_ENV];
    const { createServer, preview } = await import('vite');
    const configFile = `${WEB_ROOT}vite.config.ts`;
    const start = () =>
      built !== undefined
        ? preview({ root: WEB_ROOT, configFile, mode: 'development', logLevel: 'error', build: { outDir: built }, preview: { host: '127.0.0.1', port: 0, strictPort: false } })
        : createServer({ root: WEB_ROOT, configFile, logLevel: 'error', server: { host: '127.0.0.1', port: 0, strictPort: false, hmr: false } }).then(async (server) => {
            await server.listen().catch(async (error: unknown) => {
              await server.close();
              throw error;
            });
            return server;
          });
    const web = await (async () => {
      for (let attempt = 1; ; attempt++) {
        try {
          return await start();
        } catch (error) {
          if (attempt >= 3 || !/is already in use/.test(String(error))) throw error;
        }
      }
    })().finally(() => {
      for (const [key, value] of [['PORT_API', saved.api], ['PORT_FAKES', saved.fakes]] as const) {
        if (value === undefined) delete process.env[key];
        else process.env[key] = value;
      }
    });
    closers.push(() => web.close());
    const origin = web.resolvedUrls?.local[0]?.replace(/\/$/, '');
    if (!origin) throw new Error('the web app did not start');
    webOrigin = origin;

    const { chromium } = await import('@playwright/test');
    const channel = process.env['PLAYWRIGHT_CHANNEL'] ?? (process.platform === 'darwin' ? 'chrome' : undefined);
    const resolve = `MAP *.${SCRIPTS_DOMAIN} 127.0.0.1:${port(api)}`;
    const browser: Browser = await chromium.launch({ headless: true, args: [`--host-resolver-rules=${resolve}`, '--site-per-process'], ...(channel ? { channel } : {}) });
    closers.push(() => browser.close());
    const contexts: BrowserContext[] = [];

    return {
      origin,
      path: (subAccount, rest = '') => `/s/${h.world.subAccount(subAccount).id}${rest.startsWith('/') || rest === '' ? rest : `/${rest}`}`,
      async page(options = {}) {
        const context = await browser.newContext({
          baseURL: origin,
          viewport: options.phone ?? { width: 1280, height: 800 },
          ...(options.phone ? { hasTouch: true, isMobile: true } : {}),
          locale: options.locale ?? 'en-GB',
          timezoneId: options.timezoneId ?? 'Europe/London',
          reducedMotion: 'reduce',
        });
        contexts.push(context);
        if (options.host !== undefined) await serveHost(context, options.host, origin, `http://127.0.0.1:${port(api)}`);
        if (options.member !== undefined) {
          const { contactId, portal, subject, name } = options.member;
          const subName = options.subAccount;
          if (subName === undefined || subName === null) throw new Error("page({ member }) needs the Member's subAccount");
          const sub = h.world.subAccount(subName);
          let token: string;
          let host: string;
          if (subject !== undefined) {
            const brand = h.world.brands.find((b) => b.id === sub.brandId);
            if (!brand) throw new Error(`no Brand for ${subName}`);
            const at = await h.portal(brand.name);
            token = (await h.provider.issue({ host: at.host, clientId: at.clientId, subject, audience: [at.clientId, at.audience] })).accessToken;
            host = at.host;
          } else {
            const session = h.member(subName, contactId, { signIn: true });
            const issued = await session.token('rest');
            if (issued === null) throw new Error(`no portal token for the Member ${contactId}`);
            token = issued;
            host = session.host;
          }
          const saved = { token, host, userId: contactId, userName: name ?? 'Member', subAccounts: [], via: 'dev' };
          await context.addInitScript({ content: `window.sessionStorage.setItem(${JSON.stringify(`madops.member.${portal}`)}, ${JSON.stringify(JSON.stringify(saved))});` });
        } else if (options.as !== undefined) {
          const user = h.world.user(options.as);
          const reached = h.world.subAccounts.filter((sub) => sub.accountId === user.accountId && user.reaches.includes(sub.name));
          const first = options.subAccount === undefined ? (reached[0]?.name ?? null) : options.subAccount;
          const session = h.as(options.as, { subAccount: first });
          const saved = {
            token: await session.token('rest'),
            host: session.host,
            userId: user.id,
            userName: user.name,
            subAccounts: reached.map(({ id, name }) => ({ id, name })),
            via: 'dev',
          };
          await context.addInitScript({ content: `window.sessionStorage.setItem('madops.session', ${JSON.stringify(JSON.stringify(saved))});` });
        }
        return context.newPage();
      },
      async close() {
        for (const context of contexts) {
          if (context.isClosed()) continue;
          await context.unrouteAll({ behavior: 'wait' });
          await context.close().catch(() => undefined);
        }
        for (const close of [...closers].reverse()) await close();
      },
    };
  } catch (error) {
    for (const close of [...closers].reverse()) await close();
    throw error;
  }
}
