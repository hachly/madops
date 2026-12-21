// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { readFileSync } from 'node:fs';
import type { Harness } from '../../tests/src/boot.ts';
import type { BrowserPage } from '../../tests/src/browser.ts';
import type { Driver, Outcome } from '../../tests/src/drivers.ts';
import type { BindingFile, Bindings, Expect } from '../../tests/src/acceptance/types.ts';
import { aiUsage, charged, newSince } from '../_support/ai-gateway.ts';
import {
  ADMIN, KIM, S, USER, VIEW_ONLY, acmeHome, assistant, c, call, files, firstPage, form, heading, offAppHost, pageFile, publishForm, rest, savePage, section, text, userId, web, withRole, type Project,
} from './helpers.ts';
import { HERO_WORDS, STUDIO_SETUP, WHY_INTRO, home, modelAnswers, modelMark, pairs, says } from './studio-support.ts';

const EDITOR_SETUP = ['sites.projects.create', 'sites.projects.get', 'sites.previews.create'];

export const uses: BindingFile['uses'] = {
  'sites.editor.browser.ac1': EDITOR_SETUP,
  'sites.editor.browser.ac2': EDITOR_SETUP,
  'sites.editor.browser.ac3': EDITOR_SETUP,
  'sites.editor.browser.ac4': [...EDITOR_SETUP, ...STUDIO_SETUP],
  'sites.editor.browser.ac5': [...EDITOR_SETUP, ...STUDIO_SETUP],
  'sites.editor.browser.ac6': [...EDITOR_SETUP, 'sites.forms.create', 'sites.forms.update', 'sites.projects.list'],
  'sites.editor.browser.ac7': [...EDITOR_SETUP, 'sites.pages.update'],
  'sites.editor.browser.ac8': EDITOR_SETUP,
  'sites.editor.browser.ac9': [...EDITOR_SETUP, 'sites.editor.open', 'sites.editor.close', 'grants.create', 'sites.files.read', 'sites.files.write'],
  'sites.editor.browser.ac10': [...EDITOR_SETUP, 'sites.editor.open', 'sites.editor.close', 'grants.create', 'sites.files.read', 'sites.files.write'],
  'sites.editor.browser.ac11': [...EDITOR_SETUP, 'sites.editor.open', 'sites.editor.close', 'sites.pages.update'],
};

const HEADLINE = 'Plumbing you can trust';
const LINE = 'Leaks, boilers and bathrooms across town, fixed by our own plumbers.';
const CHANGED = 'Plumbing you can trust, day and night';
const UNREAD = /could not be read|no file/i;
const UNBUILT = /did not build/i;
const NEW_HERO = 'Same-day plumbing in Denver';
const SUNDAYS = 'Plumbing you can trust, open on Sundays';
const ELSEWHERE = 'https://www.example.com/';
const STOPPED_HERO = 'Plumbers on call in Denver';

const INDEX = JSON.parse(readFileSync(new URL('../contracts/index.json', import.meta.url), 'utf8')) as { tools: Record<string, { access?: string }> };

type Frame = ReturnType<BrowserPage['frameLocator']>;
interface ToolCall {
  tool: string;
  method: string;
  status: number;
  at: number;
  editor: boolean;
}
type Shown = { locator(selector: string): { innerText(options?: { timeout?: number }): Promise<string> } };

async function words(where: Shown, max = 400): Promise<string> {
  const said = await where.locator('body').innerText({ timeout: 3_000 }).catch(() => '');
  return said.replace(/\s+/g, ' ').trim().slice(0, max);
}

const shows = (locator: { waitFor(options: { state: 'visible' | 'attached'; timeout: number }): Promise<void> }, ms: number, state: 'visible' | 'attached' = 'visible') =>
  locator.waitFor({ state, timeout: ms }).then(
    () => true,
    () => false,
  );

async function acmeHomeWithHeading(h: Harness, expect: Expect): Promise<{ site: Project; pageId: string; version: number }> {
  const site = await acmeHome(h, expect, { who: ADMIN });
  const pageId = firstPage(site).id;
  const saved = await savePage(h, expect, site, pageId, { document: web([section(heading(HEADLINE), text(LINE))]) }, ADMIN);
  return { site, pageId, version: saved.project.version };
}

async function saved(h: Harness, site: Project, who = ADMIN): Promise<{ version: number; page: string }> {
  const read = await call(rest(h, who), S.ProjectGet, { id: site.id });
  if (!read.ok) throw new Error(`reading '${site.name}' failed: ${JSON.stringify(read).slice(0, 300)}`);
  const project = read.data as Project;
  return { version: project.version, page: JSON.stringify(project.pages.find((p) => p.id === firstPage(site).id)?.document ?? null) };
}

const CLOSES_KEY = 'editor-browser.closes';

interface RecordedClose {
  url: string;
  method: string;
  headers: Record<string, string>;
  keepalive: boolean;
  leaving: boolean;
}

const RECORD_CLOSES = `(() => {
  const key = ${JSON.stringify('editor-browser.closes')};
  let leaving = false;
  window.addEventListener('pagehide', () => { leaving = true; }, { capture: true });
  const original = window.fetch;
  window.fetch = function (input, init) {
    try {
      const url = typeof input === 'string' ? input : input instanceof URL ? input.href : input.url;
      if (new URL(url, location.href).pathname.endsWith('/api/sites/editor/close')) {
        const headers = {};
        new Headers(init && init.headers ? init.headers : {}).forEach((value, name) => { headers[name] = value; });
        const list = JSON.parse(localStorage.getItem(key) || '[]');
        list.push({ url: new URL(url, location.href).href, method: (init && init.method) || 'GET', headers, keepalive: Boolean(init && init.keepalive), leaving });
        localStorage.setItem(key, JSON.stringify(list));
      }
    } catch (error) {
    }
    return original.apply(this, arguments);
  };
})();`;

async function appPage(h: Harness, who: string): Promise<{ page: BrowserPage; at: (rest: string) => string; calls: ToolCall[] }> {
  const browser = await h.browser();
  const host = h.as(who, { subAccount: 'Acme' }).host;
  const page = await browser.page({ as: who, subAccount: 'Acme', host });
  await page.setViewportSize({ width: 1600, height: 1000 });
  const calls: ToolCall[] = [];
  page.on('response', (response) => {
    const request = response.request();
    const url = new URL(request.url());
    if (url.host !== host || !url.pathname.startsWith('/api/sites/') || request.method() === 'OPTIONS') return;
    let from = '';
    try {
      from = new URL(request.frame().url()).host;
    } catch {
      from = '';
    }
    calls.push({ tool: url.pathname.slice('/api/'.length).split('/').join('.'), method: request.method(), status: response.status(), editor: from !== '' && from !== host, at: Date.now() });
  });
  await page.context().route(
    (url) => url.protocol === 'https:' && (url.host !== host || url.pathname.startsWith('/api/')),
    async (route) => {
      const request = route.request();
      const url = new URL(request.url());
      const path = url.host === host ? url.pathname.slice('/api'.length) : url.pathname;
      const headers = new Headers(await request.allHeaders());
      headers.delete('x-forwarded-host');
      headers.set('host', url.host);
      const body = request.postDataBuffer();
      try {
        const answer = await h.api.fetch(new Request(`https://${url.host}${path}${url.search}`, { method: request.method(), headers, ...(body === null ? {} : { body }) }));
        const kept: Record<string, string> = {};
        answer.headers.forEach((value, key) => {
          if (!['content-encoding', 'content-length', 'transfer-encoding'].includes(key)) kept[key] = value;
        });
        await route.fulfill({ status: answer.status, headers: kept, body: Buffer.from(await answer.arrayBuffer()) });
      } catch (error) {
        if (!/disposed|has been closed|Target closed/i.test(String(error))) throw error;
      }
    },
  );
  await page.route(`${ELSEWHERE}**`, (route) => route.fulfill({ status: 200, contentType: 'text/html', body: '<!doctype html><title>Plumbing supplies</title><p>Plumbing supplies</p>' }));
  return { page, at: (rest) => `https://${host}${browser.path('Acme', rest)}`, calls };
}

const listed = (calls: readonly ToolCall[]) => calls.map((c) => `${c.method} ${c.tool} ${c.status}`).join(', ');

function editorCallsRight(expect: Expect, calls: readonly ToolCall[], needed: readonly string[]): void {
  const own = calls.filter((c) => c.editor);
  const wrong = own.filter((c) => (INDEX.tools[c.tool]?.access === 'read') !== (c.method === 'GET'));
  expect.equal(wrong.map((c) => `${c.method} ${c.tool} ${c.status}`), [], `each of the editor's calls goes as its tool's method, GET for a read (its calls: ${listed(own)})`);
  for (const tool of needed) {
    const made = own.filter((c) => c.tool === tool);
    expect.ok(made.length > 0 && made.every((c) => c.status < 400), `the editor calls ${tool} and it answers (its calls: ${listed(own)})`);
  }
}

async function panelText(editor: Frame): Promise<string> {
  const said = await editor.getByRole('complementary').filter({ hasText: 'Ask AI' }).innerText({ timeout: 3_000 }).catch(() => '');
  return said.replace(/\s+/g, ' ').trim();
}

async function openCanvas(expect: Expect, page: BrowserPage, at: (rest: string) => string, site: Project) {
  await page.goto(at('sites'));
  const name = page.locator(`[data-testid="project-row"][data-project-id="${site.id}"] [data-testid="project-name"]`);
  expect.ok(await shows(name, 30_000), `the Sites list shows '${site.name}' (the page shows: ${await words(page)})`);
  await name.click();
  const canvas = page.getByTestId('site-canvas');
  expect.ok(await shows(canvas, 30_000), `the Sites list opens the page editor (${await words(page)})`);
  expect.equal(new URL(page.url()).pathname, new URL(at(`sites/${site.id}/editor`)).pathname, 'the selected Site opens directly');
  const preview = canvas.getByTestId('site-page');
  expect.ok(await shows(preview, 30_000), 'the page is the editing surface');
  expect.equal(await preview.getAttribute('sandbox'), 'allow-same-origin', 'preview scripts cannot run inside the app');
  expect.equal(await page.getByTestId('editor-frame').count(), 0, 'the separate editor only opens on the rollback route');

  return canvas;
}

async function openInEditor(expect: Expect, page: BrowserPage, at: (rest: string) => string, site: Project, h: Harness): Promise<{ editor: Frame; status: string }> {
  const canvas = await openCanvas(expect, page, at, site);
  await canvas.getByRole('link', { name: 'Sites', exact: true }).click();
  await page.getByTestId('project-row').first().waitFor({ state: 'visible', timeout: 30_000 });
  await page.goto(at(`sites/${site.id}/editor?legacy=1`));
  const frame = page.locator('[data-testid="editor-frame"]');
  expect.ok(await shows(frame, 30_000, 'attached'), `the app opens the editor's frame (the page shows: ${await words(page)})`);
  const address = (await frame.getAttribute('src')) ?? '';
  offAppHost(h, expect, address, 'the editor');
  expect.ok(!/token|pss_/i.test(address), `the editor's address carries no token, which the app hands it by message (${address})`);
  const editor = page.frameLocator('[data-testid="editor-frame"]');
  const status = statusOf(page).filter({ hasText: /\S/ }).filter({ hasNotText: /^Loading/ });
  const settled = await shows(status, 120_000);
  const said = settled ? (await status.innerText()).trim() : '';
  const inEditor = await words(editor);
  const inApp = await words(page);
  expect.ok(!UNREAD.test(inEditor) && !UNREAD.test(inApp), `no error says the page could not be read (the editor shows: ${inEditor}; the app shows: ${inApp.slice(0, 200)})`);
  expect.ok(settled, `the editor finishes loading its page (it shows: ${inEditor})`);
  return { editor, status: said };
}

const statusOf = (page: BrowserPage) => page.locator('[data-testid="editor-status"]');

async function layers(expect: Expect, editor: Frame): Promise<Frame> {
  await editor.getByRole('button', { name: 'Layers', exact: true }).click();
  expect.ok(await shows(editor.getByRole('complementary').filter({ hasText: 'Layers' }), 15_000), `the 'Layers' panel shows (the editor shows: ${await words(editor)})`);
  return editor.frameLocator('#preview-frame');
}

async function changeHeading(expect: Expect, editor: Frame, canvas: Frame, value: string): Promise<void> {
  const shown = canvas.getByRole('heading', { name: HEADLINE });
  expect.ok(await shows(shown, 30_000), `the canvas shows the heading '${HEADLINE}' (the canvas shows: ${await words(canvas)})`);
  await shown.click();
  const field = editor.locator('input[name="text"]');
  expect.ok(await shows(field, 15_000), `selecting the heading shows its Text field (the editor shows: ${await words(editor)})`);
  await field.fill(value);
}

const askAi = (editor: Frame) => editor.getByRole('complementary').filter({ hasText: 'Ask AI' });
const livePreview = (editor: Frame) => editor.frameLocator('iframe[title="Live preview"]');

async function showLivePage(expect: Expect, editor: Frame): Promise<void> {
  const button = editor.getByRole('button', { name: 'Live page', exact: true });
  expect.ok(await shows(button, 15_000), `with Ask AI open, the tool row offers Live page (the editor shows: ${await words(editor)})`);
  if ((await button.getAttribute('aria-pressed')) !== 'true') await button.click();
  expect.ok(await until(async () => (await button.getAttribute('aria-pressed')) === 'true', 5_000), 'Live page is pressed');
}

async function askFor(expect: Expect, editor: Frame, request: string): Promise<void> {
  const box = askAi(editor).locator('textarea');
  expect.ok(await shows(box, 15_000), `the 'Ask AI' panel offers a box to ask in (the editor shows: ${await words(editor)})`);
  await box.fill(request);
  await askAi(editor).getByRole('button', { name: 'Send', exact: true }).click();
}

const askEnded = async (editor: Frame, ms: number): Promise<boolean> => {
  const end = Date.now() + ms;
  if (!(await shows(askAi(editor).getByRole('button', { name: 'Send', exact: true }), ms))) return false;
  return until(async () => (await askAi(editor).locator('.ed-working').count()) === 0, Math.max(1_000, end - Date.now()));
};

async function homeInEditor(h: Harness, expect: Expect) {
  const made = await home(h, expect, ADMIN);
  const { page, at, calls } = await appPage(h, ADMIN);
  const { editor, status } = await openInEditor(expect, page, at, made.site, h);
  expect.equal(status, 'Saved', `the editor has read the page and is ready to edit (it shows: ${await words(editor)})`);
  expect.ok(await shows(askAi(editor), 15_000), `the 'Ask AI' panel shows (the editor shows: ${await words(editor)})`);
  return { ...made, page, editor, calls };
}

const heroSays = (headline: string, wait?: Promise<unknown>) => says({ reply: `The hero now says "${headline}".`, updates: [{ target: 'n0', props: pairs({ headline }) }] }, wait);

async function until(check: () => Promise<boolean>, ms: number): Promise<boolean> {
  const end = Date.now() + ms;
  for (;;) {
    if (await check()) return true;
    if (Date.now() > end) return false;
    await new Promise((resolve) => setTimeout(resolve, 250));
  }
}

export { appPage, askAi, askEnded, askFor, layers, openInEditor, panelText, shows, statusOf, until, words };

async function openAskAi(expect: Expect, editor: Frame): Promise<void> {
  await editor.getByRole('button', { name: 'Ask AI', exact: true }).click();
  expect.ok(await shows(askAi(editor), 15_000), `the 'Ask AI' panel shows again (the editor shows: ${await words(editor)})`);
}

function previewRequests(page: BrowserPage): { at: number }[] {
  const sent: { at: number }[] = [];
  page.on('request', (request) => {
    if (request.method() === 'OPTIONS') return;
    if (new URL(request.url()).pathname.endsWith('/api/sites/previews/create')) sent.push({ at: Date.now() });
  });
  return sent;
}

async function sessionsOf(h: Harness, site: Project, pageId: string, who: string): Promise<{ closed: string | null }[]> {
  const { rows } = await h.pools.migrator.query<{ closed: Date | null }>(
    `SELECT closed_at AS closed FROM sites_editor_sessions WHERE project_id = $1 AND page_id = $2 AND principal_kind = 'user' AND principal_id = $3 AND mode = 'edit' ORDER BY created_at`,
    [site.id, pageId, userId(h, who)],
  );
  return rows.map((r) => ({ closed: r.closed === null ? null : r.closed.toISOString() }));
}

const openSessions = async (h: Harness, site: Project, pageId: string, who: string): Promise<number> => (await sessionsOf(h, site, pageId, who)).filter((s) => s.closed === null).length;

async function assistantWrites(h: Harness, expect: Expect, driver: Driver, site: Project, pageId: string, words: string): Promise<Outcome> {
  const file = pageFile(await files(h, expect, site, driver), pageId);
  const version = (await saved(h, site)).version;
  return call(driver, S.FilesWrite, { projectId: site.id, files: [{ path: file.path, content: JSON.stringify({ ...file.json, body: [section(heading(words), text(LINE))] }) }], expectedVersion: version });
}

const refusalText = (outcome: Outcome): string => (outcome.ok ? '' : `${outcome.error.message} ${(outcome.error.fields ?? []).map((f) => f.message).join(' ')}`);

async function settles(count: () => number, quietMs: number, ms: number): Promise<boolean> {
  let seen = count();
  let since = Date.now();
  return until(async () => {
    const now = count();
    if (now !== seen) {
      seen = now;
      since = Date.now();
    }
    return Date.now() - since >= quietMs;
  }, ms);
}

export default {
  'sites.editor.browser.ac1': async ({ h, expect }) => {
    const { site, version } = await acmeHomeWithHeading(h, expect);
    const { page, at, calls } = await appPage(h, ADMIN);
    try {
      const { editor, status } = await openInEditor(expect, page, at, site, h);
      expect.equal(status, 'Saved', `the editor has read the page and is ready to edit (it shows: ${await words(editor)})`);
      expect.ok(await shows(askAi(editor), 15_000), `the 'Ask AI' panel shows (the editor shows: ${await words(editor)})`);
      const canvas = await layers(expect, editor);
      expect.ok(await shows(canvas.getByRole('heading', { name: HEADLINE }), 30_000), `the canvas shows the heading '${HEADLINE}' (the canvas shows: ${await words(canvas)})`);
      expect.ok(await shows(canvas.getByText(LINE), 10_000), `and the text (the canvas shows: ${await words(canvas)})`);
      await changeHeading(expect, editor, canvas, CHANGED);
      let now = await saved(h, site);
      const landed = await until(async () => {
        now = await saved(h, site);
        return now.version > version && now.page.includes(CHANGED);
      }, 30_000);
      expect.ok(landed, `the change saves itself (the website is at version ${now.version}, from ${version}; the editor shows: ${await words(editor)})`);
      expect.equal(now.version, version + 1, 'as the next version');
      expect.ok(!now.page.includes(`"${HEADLINE}"`), 'holding the new heading in place of the old');
      const settled = await until(async () => (await statusOf(page).innerText()).trim() === 'Saved', 10_000);
      expect.ok(settled, `the editor says the change is saved (it shows: ${await words(editor)})`);
      const inEditor = await words(editor, 4_000);
      expect.ok(!UNREAD.test(inEditor) && !UNREAD.test(await words(page, 4_000)), `no error says the page could not be read (the editor shows: ${inEditor.slice(0, 400)})`);
      editorCallsRight(expect, calls, ['sites.files.read', 'sites.pages.update']);

      await page.goto(at(`sites/${site.id}/editor`));
      const surface = page.frameLocator('[data-testid="site-page"]');
      const heading = surface.getByRole('heading', { name: CHANGED, exact: true });
      expect.ok(await shows(heading, 30_000), 'the page editor shows the same saved heading');
      expect.ok(await shows(surface.getByText(LINE), 10_000), 'the line of text is visible');
      const ask = page.getByRole('button', { name: 'Ask for a change…' });
      expect.ok(await until(async () => await ask.isEnabled(), 15_000), 'Ask is available on the page');
      await heading.dblclick();
      await page.keyboard.type(SUNDAYS);
      await page.keyboard.press('Enter');
      expect.ok(await shows(surface.getByRole('heading', { name: SUNDAYS, exact: true }), 30_000), 'the heading changes in place');
      expect.ok(await until(async () => {
        const edited = await saved(h, site);
        return edited.version === version + 2 && edited.page.includes(SUNDAYS) && !edited.page.includes(CHANGED);
      }, 30_000), 'inline editing saves exactly one more version');
    } finally {
      await page.context().close();
    }
  },
  'sites.editor.browser.ac2': async ({ h, expect }) => {
    const { site, version } = await acmeHomeWithHeading(h, expect);
    const before = await saved(h, site);
    await withRole(h, KIM, VIEW_ONLY, async () => {
      const { page, at } = await appPage(h, KIM);
      try {
        const { editor, status } = await openInEditor(expect, page, at, site, h);
        expect.ok(status.startsWith('Read only'), `the editor opens read-only (it says: ${status})`);
        expect.ok(await shows(page.locator('[data-testid="editor-view-only"]'), 5_000), 'and that Kim may only look at it');
        const canvas = await layers(expect, editor);
        expect.ok(await shows(canvas.getByText(LINE), 10_000), `the canvas still shows the page (it shows: ${await words(canvas)})`);
        await changeHeading(expect, editor, canvas, CHANGED);
        await new Promise((resolve) => setTimeout(resolve, 4_000));
        const now = await saved(h, site);
        expect.equal(now.version, version, 'nothing is saved: the website keeps its version');
        expect.equal(now.page, before.page, 'and its heading');
        expect.ok((await statusOf(page).innerText()).trim().startsWith('Read only'), `the editor still says it is read-only (it shows: ${await words(editor)})`);
        expect.ok(!UNREAD.test(await words(editor, 4_000)), 'no error says the page could not be read');
      } finally {
        await page.context().close();
      }
    });
  },
  'sites.editor.browser.ac3': async ({ h, expect }) => {
    const { site, version } = await acmeHomeWithHeading(h, expect);
    const before = await saved(h, site);
    const { page, at } = await appPage(h, ADMIN);
    try {
      const { editor, status } = await openInEditor(expect, page, at, site, h);
      expect.equal(status, 'Saved', `the editor has read the page and is ready to edit (it shows: ${await words(editor)})`);
      const canvas = await layers(expect, editor);
      await h.clock.advance((S.EDITOR_TOKEN_MAX_SECONDS + 60) * 1000);
      await changeHeading(expect, editor, canvas, CHANGED);
      const state = statusOf(page);
      const refused = await until(async () => (await state.innerText()).trim().startsWith('Not saved'), 30_000);
      const said = (await state.innerText()).trim();
      expect.ok(refused, `the editor says the change was not saved (it shows: ${await words(editor)})`);
      expect.ok(/session/i.test(said), `because the session ended (it says: ${said})`);
      expect.ok(!/failed to fetch|unexpected token|json|undefined|null|\[object|[{}<>]/i.test(said), `in plain words (it says: ${said})`);
      expect.ok(await shows(canvas.getByRole('heading'), 5_000), `the page stays on its canvas (the canvas shows: ${await words(canvas)})`);
      expect.ok(await shows(page.locator('[data-testid="editor-frame"]'), 5_000), 'inside the app, which keeps the editor open');
      const now = await saved(h, site);
      expect.equal(now.version, version, 'the website keeps its version');
      expect.equal(now.page, before.page, 'and its heading');
    } finally {
      await page.context().close();
    }
  },
  'sites.editor.browser.ac4': async ({ h, expect }) => {
    const { site, version, page, editor, calls } = await homeInEditor(h, expect);
    try {
      await showLivePage(expect, editor);
      const live = livePreview(editor);
      expect.ok(await shows(live.getByText(HERO_WORDS).first(), 90_000), `the live preview beside Ask AI loads and shows the hero's words (the editor shows: ${await words(editor)}; the preview shows: ${await words(live)})`);
      expect.ok(await shows(live.getByText(WHY_INTRO).first(), 10_000), `and the features section's words (the preview shows: ${await words(live)})`);
      const bar = editor.locator('.ed-address a');
      expect.ok(await shows(bar, 10_000), `the bar above the page shows the preview's address (the editor shows: ${await words(editor)})`);
      expect.ok(!(await editor.getByText('The preview address shows once the page is built').isVisible()), 'not that the address shows once the page is built');
      modelAnswers(h, heroSays(NEW_HERO));
      await askFor(expect, editor, `Make the hero say '${NEW_HERO}'`);
      expect.ok(await askEnded(editor, 60_000), `the ask ends (the editor shows: ${await words(editor)})`);
      expect.ok(await shows(askAi(editor).getByText(`The hero now says "${NEW_HERO}".`), 10_000), `the panel shows the answer (it shows: ${await words(editor)})`);
      let now = await saved(h, site);
      expect.ok(await until(async () => (now = await saved(h, site)).version === version + 1, 15_000), `the ask saves the next version (the website is at ${now.version}, from ${version})`);
      expect.ok(now.page.includes(NEW_HERO), 'holding the new words');
      const rebuilt = await shows(livePreview(editor).getByText(NEW_HERO).first(), 90_000);
      const inEditor = await words(editor, 4_000);
      expect.ok(!UNBUILT.test(inEditor), `nothing in the editor says the page did not build (it shows: ${inEditor.slice(0, 600)})`);
      expect.ok(rebuilt, `the live preview shows the new words (the preview shows: ${await words(livePreview(editor))})`);
      expect.ok(!UNREAD.test(inEditor), 'and nothing says the page could not be read');
      editorCallsRight(expect, calls, ['sites.files.read', 'sites.previews.create', 'sites.studio.ask']);
    } finally {
      if (h.fakes.ai.pending() > 0) h.fakes.ai.reset();
      await page.context().close();
    }
  },
  'sites.editor.browser.ac5': async ({ h, expect }) => {
    const { site, version, page, editor, calls } = await homeInEditor(h, expect);
    const usage = await aiUsage(h, expect);
    let release: () => void = () => undefined;
    const held = new Promise<void>((resolve) => (release = resolve));
    try {
      await showLivePage(expect, editor);
      const live = livePreview(editor);
      const hero = live.getByText(HERO_WORDS).first();
      expect.ok(await shows(hero, 90_000), `the live preview beside Ask AI shows the hero (the preview shows: ${await words(live)})`);
      await hero.click({ force: true });
      const chip = askAi(editor).getByRole('button', { name: /^Remove Hero/ });
      if (!(await shows(chip, 5_000))) await hero.dispatchEvent('click');
      expect.ok(await shows(chip, 10_000), `clicking the hero in the live preview picks it for the ask (the panel shows: ${await panelText(editor)})`);
      const mark = modelMark(h);
      modelAnswers(h, heroSays(STOPPED_HERO, held));
      await askFor(expect, editor, `Make this say '${STOPPED_HERO}'`);
      const stop = askAi(editor).getByRole('button', { name: 'Stop', exact: true });
      expect.ok(await shows(stop, 15_000), `the panel offers Stop while the ask is on its way (the panel shows: ${await panelText(editor)})`);
      expect.ok(await until(async () => h.fakes.ai.calls.length > mark, 30_000), `the model is asked (the panel shows: ${await panelText(editor)})`);
      await new Promise((resolve) => setTimeout(resolve, 3_000));
      const atPress = (await saved(h, site)).version;
      const pressed = Date.now();
      await stop.click();
      await until(async () => calls.some((x) => x.editor && x.at >= pressed && x.tool === 'sites.studio.runs.discard'), 5_000);
      release();
      expect.ok(await askEnded(editor, 60_000), `the ask ends after Stop (the panel shows: ${await panelText(editor)})`);
      await new Promise((resolve) => setTimeout(resolve, 3_000));
      const panel = await panelText(editor);
      const now = await saved(h, site);
      const spent = charged(newSince(await aiUsage(h, expect), usage));
      const after = calls.filter((x) => x.editor && x.at >= pressed - 6_000).map((x) => `${x.method} ${x.tool} ${x.status} at ${Math.round((x.at - pressed) / 100) / 10} s`).join(', ');
      expect.equal(now.version, version, `no new version is saved (version ${atPress} when Stop was pressed; the editor's calls around it: ${after}; the panel shows: ${panel.slice(0, 400)})`);
      expect.ok(now.page.includes(HERO_WORDS) && !now.page.includes(STOPPED_HERO), `the hero is unchanged (the home page holds: ${now.page.slice(0, 300)})`);
      if (atPress === version) expect.ok(!/too late|already saved/i.test(panel), `nothing was saved before Stop, so the panel never says it stopped too late (it shows: ${panel.slice(0, 400)})`);
      expect.equal(spent.map((u) => u.item), [], 'nothing is charged to the Wallet');
      expect.ok(/stopped/i.test(panel), `the editor says the ask stopped (the panel shows: ${panel.slice(0, 400)})`);
    } finally {
      release();
      if (h.fakes.ai.pending() > 0) h.fakes.ai.reset();
      await page.context().close();
    }
  },

  'sites.editor.browser.ac6': async ({ h, expect }) => {
    const quote = await publishForm(h, expect, await form(h, expect, 'Quote request', [{ key: 'email', label: 'Email', type: 'email', mapTo: 'contact.email' }], {}, ADMIN), ADMIN);
    const site = await acmeHome(h, expect, { who: ADMIN });
    await savePage(h, expect, site, firstPage(site).id, { document: web([section(heading(HEADLINE)), c('form', { formId: quote.id })]) }, ADMIN);
    const { page, at, calls } = await appPage(h, ADMIN);
    try {
      const { editor, status } = await openInEditor(expect, page, at, site, h);
      expect.equal(status, 'Saved', `the editor has read the page and is ready to edit (it shows: ${await words(editor)})`);
      await layers(expect, editor);
      const layer = editor.getByRole('complementary').filter({ hasText: 'Layers' }).getByText('Form', { exact: true }).first();
      expect.ok(await shows(layer, 15_000), `the 'Layers' panel lists the Form block (the editor shows: ${await words(editor)})`);
      await layer.click();
      const setting = editor.getByTitle('Form', { exact: true }).first();
      expect.ok(await shows(setting, 15_000), `selecting the Form block shows its Form setting (the editor shows: ${await words(editor)})`);
      const offered = await setting.evaluate((el) => Array.from((el as unknown as { options: ArrayLike<{ label: string }> }).options, (o) => o.label));
      expect.ok(offered.includes(quote.name), `the Form setting offers '${quote.name}' among Acme's forms (it offers: ${offered.join(', ')}; the editor's calls: ${listed(calls.filter((x) => x.editor))})`);
      const unanswered = calls.filter((x) => x.editor && x.status === 404);
      expect.equal(unanswered.map((x) => `${x.method} ${x.tool} ${x.status}`), [], "none of the editor's calls is answered not found");
    } finally {
      await page.context().close();
    }
  },

  'sites.editor.browser.ac7': async ({ h, expect }) => {
    const { site, version } = await acmeHomeWithHeading(h, expect);
    const { page, at, calls } = await appPage(h, ADMIN);
    const sent = previewRequests(page);
    try {
      const { editor, status } = await openInEditor(expect, page, at, site, h);
      expect.equal(status, 'Saved', `the editor has read the page and is ready to edit (it shows: ${await words(editor)})`);
      await showLivePage(expect, editor);
      expect.ok(await shows(livePreview(editor).getByRole('heading', { name: HEADLINE }), 90_000), `the live preview beside Ask AI shows the heading '${HEADLINE}' (the preview shows: ${await words(livePreview(editor))}; the editor shows: ${await words(editor)})`);
      const canvas = await layers(expect, editor);
      await changeHeading(expect, editor, canvas, CHANGED);
      let now = await saved(h, site);
      const landed = await until(async () => {
        now = await saved(h, site);
        return now.version === version + 1 && now.page.includes(CHANGED);
      }, 30_000);
      expect.ok(landed, `the change saves itself as the next version (the website is at version ${now.version}, from ${version}; the editor shows: ${await words(editor)})`);
      expect.ok(await until(async () => (await statusOf(page).innerText()).trim() === 'Saved', 10_000), `the editor says the change is saved (it shows: ${await words(editor)})`);
      const before = sent.length;
      const reopened = Date.now();
      await openAskAi(expect, editor);
      await showLivePage(expect, editor);
      const live = livePreview(editor);
      const rebuilt = await shows(live.getByRole('heading', { name: CHANGED, exact: true }), 90_000);
      const builds = calls.filter((x) => x.editor && x.tool === 'sites.previews.create' && x.at >= reopened).map((x) => `${x.method} ${x.status}`);
      const inEditor = await words(editor, 4_000);
      expect.ok(
        rebuilt,
        `the live preview beside Ask AI shows the new heading '${CHANGED}' (the preview shows: ${await words(live)}; previews asked for since Ask AI opened again: ${sent.length - before}, answered: ${builds.join(', ') || 'none'}; the website is at version ${(await saved(h, site)).version}; the editor shows: ${inEditor.slice(0, 300)})`,
      );
      expect.ok(!UNBUILT.test(inEditor), `nothing in the editor says the page did not build (it shows: ${inEditor.slice(0, 400)})`);
    } finally {
      await page.context().close();
    }
  },

  'sites.editor.browser.ac8': async ({ h, expect }) => {
    const { site, version } = await acmeHomeWithHeading(h, expect);
    const { page, at, calls } = await appPage(h, ADMIN);
    const sent = previewRequests(page);
    try {
      const { editor, status } = await openInEditor(expect, page, at, site, h);
      expect.equal(status, 'Saved', `the editor has read the page and is ready to edit (it shows: ${await words(editor)})`);
      await showLivePage(expect, editor);
      const live = livePreview(editor);
      expect.ok(await shows(live.getByRole('heading', { name: HEADLINE }), 90_000), `the live preview beside Ask AI shows the heading '${HEADLINE}' (the preview shows: ${await words(live)}; the editor shows: ${await words(editor)})`);
      expect.ok(await settles(() => sent.length, 3_000, 30_000), `the editor stops asking for previews once the page is built (it asked for ${sent.length})`);
      const before = sent.length;
      const canvas = await layers(expect, editor);
      expect.ok(await shows(canvas.getByRole('heading', { name: HEADLINE }), 30_000), `the canvas shows the heading '${HEADLINE}' (the canvas shows: ${await words(canvas)})`);
      await openAskAi(expect, editor);
      await showLivePage(expect, editor);
      expect.ok(await shows(livePreview(editor).getByRole('heading', { name: HEADLINE }), 30_000), `the live preview still shows the heading '${HEADLINE}' (the preview shows: ${await words(livePreview(editor))})`);
      await new Promise((resolve) => setTimeout(resolve, 5_000));
      const now = await saved(h, site);
      const own = calls.filter((x) => x.editor).map((x) => `${x.method} ${x.tool} ${x.status}`);
      expect.equal(now.version, version, `nothing is saved: the website keeps its version (the editor's calls: ${own.join(', ')})`);
      expect.equal(sent.length - before, 0, `reopening Ask AI on a page unchanged since it was built asks for no second preview (${before} asked for before Layers opened; the editor's calls: ${own.join(', ')})`);
    } finally {
      await page.context().close();
    }
  },

  'sites.editor.browser.ac10': async ({ h, expect }) => {
    const { site, pageId } = await acmeHomeWithHeading(h, expect);
    const { driver } = await assistant(h, expect);
    const { page, at } = await appPage(h, USER);
    try {
      const editor = await openCanvas(expect, page, at, site);
      const ready = editor.locator('.site-status');
      expect.ok(await until(async () => (await ready.innerText()).trim() === 'Saved', 15_000), 'Sam has the page open to edit');
      expect.ok(await until(async () => (await openSessions(h, site, pageId, USER)) === 1, 10_000), `Sam's editing session is open (Sam's sessions: ${JSON.stringify(await sessionsOf(h, site, pageId, USER))})`);
      await editor.getByRole('link', { name: 'Sites', exact: true }).click();
      expect.ok(await shows(page.locator(`[data-testid="project-row"][data-project-id="${site.id}"]`), 30_000), 'Back returns to the Sites list');
      expect.equal(await editor.count(), 0, 'with the editor gone');
      const closed = await until(async () => (await openSessions(h, site, pageId, USER)) === 0, 15_000);
      expect.ok(closed, `leaving the editor inside the app ends Sam's editing session (Sam's sessions: ${JSON.stringify(await sessionsOf(h, site, pageId, USER))})`);
      const out = await assistantWrites(h, expect, driver, site, pageId, SUNDAYS);
      expect.ok(out.ok, `the assistant's write of the page then saves (${JSON.stringify(out).slice(0, 300)})`);
    } finally {
      await page.context().close();
    }
  },

  'sites.editor.browser.ac11': async ({ h, expect }) => {
    const { site, version } = await acmeHomeWithHeading(h, expect);
    const { page, at } = await appPage(h, USER);
    try {
      const editor = await openCanvas(expect, page, at, site);
      const ready = editor.locator('.site-status');
      expect.ok(await until(async () => (await ready.innerText()).trim() === 'Saved', 15_000), 'Sam has the page open to edit');
      await page.goto(ELSEWHERE);
      await page.goBack();
      expect.ok(await shows(ready, 120_000), `going back shows the editor again (the page shows: ${await words(page)})`);
      expect.equal((await ready.innerText()).trim(), 'Saved', `ready to edit (the editor shows: ${await words(page)})`);
      const canvas = page.frameLocator('[data-testid="site-page"]');
      const ask = editor.getByRole('button', { name: 'Ask for a change…' });
      expect.ok(await until(async () => await ask.isEnabled(), 15_000), 'the editor reconnects on Back');
      await canvas.getByRole('heading', { name: HEADLINE }).dblclick();
      await page.keyboard.type(CHANGED);
      await page.keyboard.press('Enter');
      let now = await saved(h, site);
      const landed = await until(async () => {
        now = await saved(h, site);
        return now.version === version + 1 && now.page.includes(CHANGED);
      }, 30_000);
      const said = (await ready.innerText()).trim();
      expect.ok(landed, `the change saves itself as the next version (the website is at version ${now.version}, from ${version}; the editor says: ${said}; it shows: ${await words(page)})`);
      expect.ok(await until(async () => (await ready.innerText()).trim() === 'Saved', 10_000), `the editor says the change is saved (it says: ${(await ready.innerText()).trim()})`);
      expect.ok(!/session|lapsed|expired|not saved/i.test(await words(page, 4_000)), `nothing in the editor says the session ended (it shows: ${(await words(page, 4_000)).slice(0, 400)})`);
    } finally {
      await page.context().close();
    }
  },

  'sites.editor.browser.ac9': async ({ h, expect }) => {
    const { site, pageId } = await acmeHomeWithHeading(h, expect);
    const { driver } = await assistant(h, expect);
    const { page, at } = await appPage(h, USER);
    await page.addInitScript(RECORD_CLOSES);
    try {
      const editor = await openCanvas(expect, page, at, site);
      const ready = editor.locator('.site-status');
      expect.ok(await until(async () => (await ready.innerText()).trim() === 'Saved', 15_000), 'Sam has the page open to edit');
      expect.ok(await until(async () => (await openSessions(h, site, pageId, USER)) === 1, 10_000), `Sam's editing session is open (Sam's sessions: ${JSON.stringify(await sessionsOf(h, site, pageId, USER))})`);
      const held = await assistantWrites(h, expect, driver, site, pageId, SUNDAYS);
      expect.ok(!held.ok && refusalText(held).includes('Sam') && /editing/i.test(refusalText(held)), `while Sam has the page open, the assistant's write is refused naming Sam (${JSON.stringify(held).slice(0, 300)})`);
      await page.goto(ELSEWHERE);
      const record = await page.context().newPage();
      await record.goto(at(''));
      const closes = await record.evaluate((key) => JSON.parse(localStorage.getItem(key) ?? '[]') as RecordedClose[], CLOSES_KEY);
      await record.close();
      const asItWent = closes.filter((x) => x.leaving);
      expect.ok(asItWent.length > 0, `as the tab left, the page sent sites.editor.close (its closes: ${JSON.stringify(closes).slice(0, 600)})`);
      const sent = asItWent[asItWent.length - 1];
      expect.ok(sent?.keepalive === true, `with keepalive, so it outlives the page (${JSON.stringify(sent)})`);
      if (sent) {
        const url = new URL(sent.url);
        const headers = new Headers(sent.headers);
        headers.delete('x-forwarded-host');
        headers.set('host', url.host);
        const answer = await h.api.fetch(new Request(`https://${url.host}${url.pathname.slice('/api'.length)}${url.search}`, { method: sent.method, headers }));
        expect.ok(answer.status < 300, `the close it sent, delivered, is answered ${answer.status}`);
      }
      const closed = await until(async () => (await openSessions(h, site, pageId, USER)) === 0, 15_000);
      expect.ok(closed, `taking the tab to another website ends Sam's editing session (Sam's sessions: ${JSON.stringify(await sessionsOf(h, site, pageId, USER))})`);
      const out = await assistantWrites(h, expect, driver, site, pageId, SUNDAYS);
      expect.ok(out.ok, `the assistant's write of the page then saves (${JSON.stringify(out).slice(0, 300)})`);
      expect.ok((await saved(h, site)).page.includes(SUNDAYS), 'and the page holds its heading');
    } finally {
      await page.context().close();
    }
  },
} satisfies Bindings;
