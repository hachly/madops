// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { mkdirSync, readdirSync, statSync } from 'node:fs';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import type { AttackChecks } from '../../tests/src/acceptance/attacks.ts';
import type { Expect } from '../../tests/src/acceptance/types.ts';
import type { BrowserPage } from '../../tests/src/browser.ts';
import type { Harness } from '../../tests/src/boot.ts';
import type { ModelAnswer } from '../../tests/src/fakes-ai.ts';
import { mark, script, sent } from '../_support/ai-gateway.ts';
import { funded } from '../_support/email.ts';
import { ADMIN, BIRCH_ADMIN, S, call, getProject, poll, rest } from '../sites/helpers.ts';
import { appPage, askAi, askEnded, askFor, panelText, shows, statusOf, until, words } from '../sites/editor-browser.spec.ts';
import { HERO_WORDS, home, modelAnswers, modelMark, pairs, says } from '../sites/studio-support.ts';
import { microphone } from './dictation.ts';
import { png } from './editor-part3.ts';

type Locator = ReturnType<BrowserPage['getByTestId']>;
type Frame = ReturnType<BrowserPage['frameLocator']>;

const WAIT = 30_000;
const WHO = ADMIN;
const PAST_BACKOFF_MS = 16_000;

type Kind = 'home' | 'services' | 'landing' | 'contact' | 'about';
type Planned = { path: string; title: string; kind: Kind };
const json = (value: unknown) => ({ text: JSON.stringify(value) });
const outlineOf = (business: string, pages: readonly Planned[]) => json({ business, pages });
const sectionsOf = (headline: string) => [
  { block: 'hero', headline, subheadline: 'Leaks, boilers and bathrooms across Leeds, fixed by our own plumbers.', buttonText: 'Ask for a quote', layout: 'centered' },
  { block: 'features', title: 'What we fix', items: [{ title: 'Leaks', text: 'Found and fixed the same day.' }, { title: 'Boilers', text: 'Serviced and repaired.' }, { title: 'Drains', text: 'Cleared without mess.' }] },
  { block: 'cta', title: 'Need a plumber today?', buttonText: 'Ask for a quote' },
];
const pageAnswer = (title: string, headline: string) => json({ title, description: `${title}, in a sentence for search engines.`, sections: sectionsOf(headline) });
const PAGES: readonly Planned[] = [
  { path: '/', title: 'Home', kind: 'home' },
  { path: '/services', title: 'Services', kind: 'services' },
  { path: '/emergencies', title: 'Emergency call-outs', kind: 'landing' },
  { path: '/contact', title: 'Contact', kind: 'contact' },
];
const drafted = (p: Planned) => `${p.title}: first draft`;
const reviewed = (p: Planned) => `${p.title}: plumbing you can count on`;
const pagesFrom = (from: number): ModelAnswer[] => PAGES.slice(from).flatMap((p) => [pageAnswer(p.title, drafted(p)), pageAnswer(p.title, reviewed(p))]);
const describe = (business: string) => `${business}, a family plumber in Leeds: emergency call-outs, boiler servicing and a quote form. Friendly, plain words.`;

function gate(): { wait: Promise<void>; open: () => void } {
  let open = () => {};
  const wait = new Promise<void>((resolve) => {
    open = resolve;
  });
  return { wait, open };
}

const textCalls = (h: Harness, since: number) => sent(h, since).filter((c) => c.kind === 'text');

interface Draft {
  id: string;
  status: string;
  projectId: string | null;
  error: string | null;
  done: number;
  total: number;
}

async function draftOf(h: Harness, expect: Expect, id: string, who = WHO): Promise<Draft> {
  return expect.done<Draft>(await call(rest(h, who), S.GenerationGet, { id }), 'reading the draft');
}

async function draftsListed(h: Harness, expect: Expect, who = WHO, subAccount = 'Acme'): Promise<Draft[]> {
  return expect.done<{ generations: Draft[] }>(await call(rest(h, who, subAccount), S.GenerationList, {}), 'listing the drafts').generations;
}

async function stoppedDraft(h: Harness, expect: Expect, business: string): Promise<{ id: string; projectId: string }> {
  await funded(h, expect);
  script(h, [{ fail: true }, outlineOf(business, PAGES), pageAnswer('Home', drafted(PAGES[0] ?? { path: '/', title: 'Home', kind: 'home' })), pageAnswer('Home', reviewed(PAGES[0] ?? { path: '/', title: 'Home', kind: 'home' })), { tooLong: true }]);
  const asked = expect.done<{ project: unknown; generation: Draft | null }>(await call(rest(h, WHO), S.ProjectGenerate, { type: 'website', prompt: describe(business), confirm: true }), `starting the draft of ${business}`);
  const g = asked.generation;
  if (!g || g.status !== 'running') throw new Error(`the draft of ${business} did not go on in the background: ${JSON.stringify(asked).slice(0, 400)}`);
  await h.clock.advance(PAST_BACKOFF_MS);
  const stopped = await poll(async () => {
    const now = await draftOf(h, expect, g.id);
    return now.status === 'running' ? null : now;
  }, `the draft of ${business} stopping`, 90_000);
  expect.equal(stopped.status, 'failed', `the draft of ${business} stops (${stopped.error ?? ''})`);
  if (stopped.projectId === null) throw new Error(`the stopped draft of ${business} has no project: ${JSON.stringify(stopped)}`);
  return { id: g.id, projectId: stopped.projectId };
}

async function studioPage(h: Harness, expect: Expect, type: string | null, who = WHO) {
  const app = await appPage(h, who);
  await app.page.goto(app.at(type ? `sites/studio?type=${type}` : 'sites/studio'));
  const studio = app.page.getByTestId('ai-studio');
  expect.ok(await shows(studio, WAIT), `the AI Studio opens (the page shows: ${await words(app.page)})`);
  return { ...app, studio };
}

async function editorOn(expect: Expect, page: BrowserPage) {
  expect.ok(await shows(page.getByTestId('site-canvas'), 60_000), `the page editor opens (${await words(page)})`);
  expect.ok(await shows(page.getByTestId('site-page'), WAIT), 'the selected page is visible');
  return page;
}

async function legacyEditorOn(expect: Expect, page: BrowserPage): Promise<Frame> {
  expect.ok(await shows(page.locator('[data-testid="editor-frame"]'), 60_000, 'attached'), `the editor opens (the page shows: ${await words(page)})`);
  const status = statusOf(page).filter({ hasText: /\S/ }).filter({ hasNotText: /^Loading/ });
  expect.ok(await shows(status, 120_000), `the editor reads its page (it shows: ${await words(page.frameLocator('[data-testid="editor-frame"]'))})`);
  const editor = page.frameLocator('[data-testid="editor-frame"]');
  expect.ok(await shows(askAi(editor), 30_000), `the 'Ask AI' panel shows (the editor shows: ${await words(editor)})`);
  return editor;
}

const draftCard = (editor: BrowserPage) => editor.getByTestId('draft-progress');
const cardStatus = async (editor: BrowserPage) => (await draftCard(editor).first().getAttribute('data-status', { timeout: 2_000 }).catch(() => null)) ?? '';

async function focusShows(page: BrowserPage): Promise<{ id: string; look: string; tag: string }> {
  return page.evaluate(() => {
    const doc = (globalThis as unknown as { document: { activeElement: unknown } }).document;
    type El = { tagName: string; getAttribute(n: string): string | null; parentElement: El | null };
    const view = globalThis as unknown as { getComputedStyle(el: El): { outlineStyle: string; outlineWidth: string; outlineColor: string; boxShadow: string; borderColor: string } };
    const el = doc.activeElement as El | null;
    if (!el) return { id: '', look: '', tag: '' };
    const at = el.tagName === 'TEXTAREA' && el.parentElement ? el.parentElement : el;
    const st = view.getComputedStyle(at);
    return { id: el.getAttribute('data-testid') ?? el.getAttribute('aria-label') ?? '', look: `${st.outlineStyle} ${st.outlineWidth} ${st.outlineColor} | ${st.boxShadow} | ${st.borderColor}`, tag: el.tagName };
  });
}

async function lookOf(page: BrowserPage, id: string): Promise<string> {
  return page.evaluate((testId) => {
    const doc = (globalThis as unknown as { document: { activeElement: { blur?: () => void } | null; querySelector(s: string): unknown } }).document;
    doc.activeElement?.blur?.();
    type El = { tagName: string; parentElement: El | null };
    const view = globalThis as unknown as { getComputedStyle(el: El): { outlineStyle: string; outlineWidth: string; outlineColor: string; boxShadow: string; borderColor: string } };
    const el = doc.querySelector(`[data-testid="${testId}"]`) as El | null;
    if (!el) return '';
    const at = el.tagName === 'TEXTAREA' && el.parentElement ? el.parentElement : el;
    const st = view.getComputedStyle(at);
    return `${st.outlineStyle} ${st.outlineWidth} ${st.outlineColor} | ${st.boxShadow} | ${st.borderColor}`;
  }, id);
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
  const dir = join(logs, newest, 'ai-studio');
  mkdirSync(dir, { recursive: true });
  return dir;
}

async function shoot(page: BrowserPage, name: string, ready: () => Promise<unknown>): Promise<void> {
  const theme = (value: 'light' | 'dark') =>
    page.evaluate((v) => {
      const store = (globalThis as unknown as { localStorage: { getItem(k: string): string | null; setItem(k: string, x: string): void } }).localStorage;
      const was = JSON.parse(store.getItem('madops.preferences') ?? '{}') as Record<string, unknown>;
      store.setItem('madops.preferences', JSON.stringify({ ...was, theme: v }));
    }, value);
  await page.waitForTimeout(800);
  await page.screenshot({ path: join(shotDir(), `ai-studio-${name}-light.png`) }).catch(() => undefined);
  await theme('dark');
  await page.reload();
  await ready();
  await page.waitForTimeout(1_500);
  await page.screenshot({ path: join(shotDir(), `ai-studio-${name}-dark.png`) }).catch(() => undefined);
  await theme('light');
  await page.reload();
  await ready();
}

const typeOf = async (studio: Locator) => (await studio.getAttribute('data-type')) ?? '';

const FORM_ASKS = [
  { type: 'form', description: 'A contact form for Bayside Dental: name, phone, email and the reason for the visit.', name: 'A contact form for Bayside Dental' },
  { type: 'survey', description: 'A short survey for Maple Street Barbers: how the haircut went and what to do better.', name: 'A short survey for Maple Street Barbers' },
  { type: 'quiz', description: 'A skincare quiz for Willow Skin Clinic: five questions about skin type.', name: 'A skincare quiz for Willow Skin Clinic' },
] as const;

async function formFromStudio(h: Harness, expect: Expect, type: 'form' | 'survey' | 'quiz', description: string, name: string) {
  const app = await appPage(h, WHO);
  const { page, at } = app;
  await page.goto(at(`sites/studio?type=${type}`));
  expect.ok(await shows(page.getByTestId('ai-studio'), WAIT), `the Studio opens on ${type}s (the page shows: ${await words(page)})`);
  await page.getByTestId('studio-prompt').fill(description);
  expect.equal(await page.getByTestId('studio-cost').count(), 0, `the ${type} shows no cost`);
  const m = mark(h);
  const start = page.getByTestId('studio-start');
  expect.ok(await until(async () => start.isEnabled(), 5_000), `Start can be pressed for a ${type}`);
  await start.click();
  expect.ok(await until(async () => /\/sites\/[0-9a-f-]+$/.test(new URL(page.url()).pathname), WAIT), `the ${type} opens on its own page (at ${page.url()})`);
  const projectId = new URL(page.url()).pathname.split('/').at(-1) ?? '';
  const made = await getProject(h, expect, projectId, WHO);
  expect.equal([made.type, made.name], [type, name], `a blank ${type} named from the description is made`);
  const panel = page.getByTestId('assistant-panel');
  expect.ok(await shows(panel, WAIT), `the assistant opens beside the ${type}'s builder (the page shows: ${await words(page)})`);
  const input = page.getByTestId('assistant-input');
  expect.ok(await until(async () => (await input.inputValue()) === `Build this ${type}: ${description}`, 10_000), `its box holds the ask to build it from the description ('${await input.inputValue()}')`);
  expect.ok(await shows(panel.getByTestId('assistant-chip').filter({ hasText: name }), 10_000), `about the ${type}, as a chip (the panel shows: ${await words(panel)})`);
  await page.waitForTimeout(1_500);
  expect.equal(textCalls(h, m).length, 0, `nothing is sent to the model until the person sends (${type})`);
  return app;
}

async function checkPrivateEditor(h: Harness, expect: Expect) {
  const made = await home(h, expect, WHO);
  const { page, at } = await appPage(h, WHO);
  const scope = { projectId: made.site.id, pageId: made.pageId };
  const source = expect.done<{ elements: { field: string; id: string }[] }>(await rest(h, WHO).call('sites.canvas.read', scope), 'read the headline');
  const target = source.elements.find(e => e.field === 'headline')?.id;
  expect.ok(!!target, 'the headline is editable');
  const edit = (value: string) => ({ tool: 'sites.work.edit', input: { operations: [{ op: 'set', target, value }] } });
  const pause = gate();
  try {
    await page.goto(at(`sites/${made.site.id}/editor`));
    await editorOn(expect, page);
    const canvas = page.frameLocator('[data-testid="site-page"]');
    const work = page.getByTestId('site-work');
    const ask = async (prompt: string) => {
      await canvas.getByText(HERO_WORDS, { exact: true }).first().click({ timeout: WAIT });
      await page.getByRole('button', { name: 'Ask', exact: true }).click({ timeout: WAIT });
      await page.locator('.site-pop textarea').fill(prompt);
      await page.locator('.site-pop').getByRole('button', { name: 'Send' }).click();
    };
    const before = mark(h);
    script(h, [{ ...edit('Late answer'), wait: pause.wait },
      { tool: 'sites.work.ask', input: { question: 'When are you open?', options: ['Open on Sundays', 'Weekdays only'] } },
      edit('Open on Sundays'), { text: 'I updated the headline.' }]);
    await ask('Change the heading');
    const stop = work.getByRole('button', { name: 'Stop', exact: true });
    expect.ok(await shows(stop, WAIT), 'Stop shows while the edit runs');
    expect.ok(await until(async () => mark(h) > before, WAIT), 'the model is working');
    await stop.click();
    expect.ok(await until(async () => await work.getAttribute('data-status') === 'stopped', WAIT), 'Stop halts this edit');
    pause.open();
    await work.getByRole('button', { name: 'Discard' }).click();
    await work.waitFor({ state: 'hidden', timeout: WAIT });
    expect.equal((await getProject(h, expect, made.site.id, WHO)).version, made.version, 'Stop kept the original');
    await ask('Mention opening hours');
    const option = work.getByRole('button', { name: 'Open on Sundays' });
    expect.ok(await shows(option, WAIT), 'the agent asks a question about the change');
    await option.click();
    const accept = work.getByRole('button', { name: 'Accept', exact: true });
    expect.ok(await shows(accept, 60_000), `the change passes its checks (${await words(page)})`);
    expect.ok(await shows(canvas.getByText('Open on Sundays'), WAIT), 'the private change is visible');
    expect.equal((await getProject(h, expect, made.site.id, WHO)).version, made.version, 'the change is still private');
    await accept.click();
    await work.waitFor({ state: 'hidden', timeout: WAIT });
    expect.equal((await getProject(h, expect, made.site.id, WHO)).version, made.version + 1, 'accept saves one version');
  } finally {
    pause.open();
    h.fakes.ai.reset();
    await page.context().close();
  }
}

const checks: AttackChecks = {
  async 'Sites opens the Build with AI dialog on the chosen type'({ h, expect }) {
    const { page, at } = await appPage(h, WHO);
    try {
      const dialog = page.getByRole('dialog', { name: 'Build with AI' });
      const studio = dialog.getByTestId('ai-studio');
      for (const type of [null, 'website', 'funnel', 'form', 'survey', 'quiz', 'store', 'blog'] as const) {
        await page.goto(at(type ? `sites?type=${type}` : 'sites'));
        const door = page.getByTestId('build-with-ai');
        expect.ok(await shows(door, WAIT), `the Sites list${type ? ` of ${type}s` : ''} offers Build with AI beside New (the page shows: ${await words(page)})`);
        await door.click();
        expect.ok(await shows(studio, WAIT), `Build with AI${type ? ` on ${type}s` : ''} opens the Build with AI dialog (the page shows: ${await words(page)})`);
        expect.equal(await typeOf(studio), type ?? 'website', `on the list's type (${type ?? 'all, which starts on a website'})`);
        expect.equal(await page.getByTestId(`studio-type-${type ?? 'website'}`).getAttribute('aria-checked'), 'true', 'its chip chosen');
        expect.ok(new URL(page.url()).pathname.endsWith('/sites'), `staying on the Sites list (${page.url()})`);
      }
      for (const route of ['sites?type=chat-widget', 'sites/chat-widgets']) {
        await page.goto(at(route));
        const create = page.getByTestId('chat-new');
        expect.ok(await shows(create, WAIT), `the Chat widgets library opens from ${route} (the page shows: ${await words(page)})`);
        expect.ok(new URL(page.url()).pathname.endsWith('/sites/chat-widgets'), 'the dedicated Chat widgets address');
        expect.equal(await page.getByTestId('build-with-ai').count(), 0, 'the widget library offers no Build with AI');
        await create.click();
        expect.ok(await shows(page.getByTestId('chat-type-chooser'), WAIT), 'New opens the widget type chooser');
      }
      await page.goto(at('sites?type=qr-code'));
      const newQr = page.getByTestId('create-project');
      expect.ok(await shows(newQr, WAIT), `the QR code list opens (the page shows: ${await words(page)})`);
      expect.equal(await page.getByTestId('build-with-ai').count(), 0, 'the QR code list offers no Build with AI');
      await newQr.click();
      expect.ok(await shows(page.getByTestId('qr-create-dialog'), WAIT), 'New opens the QR code dialog');
      await page.goto(at('sites?type=blog'));
      const empty = page.getByTestId('empty-build-with-ai');
      if (await shows(empty, 10_000)) {
        await empty.click();
        expect.ok(await shows(studio, WAIT), 'the empty list of blogs opens the Build with AI dialog');
        expect.equal(await typeOf(studio), 'blog', 'on blogs');
      } else {
        expect.ok((await page.locator('[data-testid="project-row"]').count()) > 0, `with no blog the list offers Build with AI in its empty state (the page shows: ${await words(page)})`);
      }

      for (const [list, type] of [['sites?type=funnel', 'funnel'], ['sites', 'website']] as const) {
        await page.goto(at(list));
        await page.getByTestId('create-project').click({ timeout: WAIT });
        await page.getByTestId('create-project-dialog').waitFor({ state: 'visible', timeout: WAIT });
        await page.getByTestId('choice-ai').click({ timeout: WAIT });
        await page.getByTestId('create-project-next').click({ timeout: WAIT });
        expect.ok(await shows(studio, WAIT), `New, Create with AI on ${list} opens the Build with AI dialog (the page shows: ${await words(page)})`);
        expect.equal(await typeOf(studio), type, `on ${type === 'funnel' ? "the list's type" : 'a website, from the whole list'}`);
        expect.equal(await page.getByTestId('studio-prompt').inputValue(), '', 'with the box empty');
      }
      await page.goto(at('sites'));
      await page.getByTestId('build-with-ai').click({ timeout: WAIT });
      expect.ok(await shows(studio, WAIT), 'the dialog opens again');
      expect.equal(await page.getByTestId('studio-prompt').inputValue(), '', 'a later opening starts with an empty box');
      await page.keyboard.press('Escape');
      await dialog.waitFor({ state: 'hidden' });
      expect.ok(await shows(page.getByTestId('module-tab-sites'), WAIT), 'the Sites tab stays available');
      expect.equal(await page.getByTestId('module-tab-sites-studio').count(), 0, 'there is no separate Studio tab');
      await page.keyboard.press('ControlOrMeta+k');
      const palette = page.getByRole('dialog').first();
      expect.ok(await shows(palette, 10_000), '⌘K opens the search');
      await page.keyboard.type('Websites');
      const found = palette.getByRole('option', { name: /Websites/ }).first();
      expect.ok(await shows(found, 10_000), `⌘K finds Websites (it shows: ${await words(page)})`);
      await found.click();
      await page.getByTestId('build-with-ai').click({ timeout: WAIT });
      expect.ok(await shows(studio, WAIT), 'Build with AI opens the dialog after keyboard navigation');
      expect.equal(await typeOf(studio), 'website', 'the Website chip is chosen');
    } finally {
      await page.context().close();
    }
  },

  async 'the page editor tracks each page as the website is drafted'({ h, expect }) {
    await funded(h, expect);
    const business = 'Kirkgate Plumbing';
    const writing = gate();
    const { page, studio } = await studioPage(h, expect, 'website');
    let turn: Promise<void> | undefined;
    const generationReads: number[] = [];
    page.on('request', (request) => {
      if (new URL(request.url()).pathname.endsWith('/api/sites/generations/get')) generationReads.push(Date.now());
    });
    const answered = page.waitForResponse((r) => new URL(r.url()).pathname.endsWith('/api/sites/projects/generate') && /"confirm"\s*:\s*true/.test(r.request().postData() ?? ''), { timeout: 120_000 });
    try {
      const home0 = PAGES[0] ?? { path: '/', title: 'Home', kind: 'home' as const };
      script(h, [{ fail: true }, outlineOf(business, PAGES), { ...pageAnswer('Home', drafted(home0)), wait: writing.wait }, pageAnswer('Home', reviewed(home0)), ...pagesFrom(1)]);
      const since = mark(h);
      const box = page.getByTestId('studio-prompt');
      await box.fill(describe(business));
      const cost = page.getByTestId('studio-cost');
      expect.ok(await until(async () => /Up to/.test(await cost.innerText()), 20_000), `the cost shows before Start (${await cost.innerText()})`);
      expect.equal(textCalls(h, since).length, 0, 'the cost asks the model nothing');
      const start = page.getByTestId('studio-start');
      expect.ok(await start.isEnabled(), 'Start can be pressed');
      await start.click();
      const reply = await answered;
      const body = (await reply.json().catch(() => null)) as { data?: { generation?: { projectId?: string | null; status?: string } | null; project?: unknown } } | null;
      const out = body?.data ?? null;
      expect.equal([out?.generation?.status, out?.generation?.projectId ?? null], ['running', null], `the draft goes on in the background with no project yet (${JSON.stringify(out).slice(0, 300)})`);
      const planning = page.getByTestId('studio-planning');
      expect.ok(await shows(planning, WAIT), `the Studio shows the draft being planned (the page shows: ${await words(page)})`);
      const readsFrom = generationReads.length;
      await page.waitForTimeout(5_000);
      expect.ok(generationReads.length - readsFrom >= 2, `it reads the draft every 2 s meanwhile (${generationReads.length - readsFrom} reads in 5 s)`);
      expect.ok(await studio.isVisible(), 'and stays in the Studio');
      turn = h.clock.advance(PAST_BACKOFF_MS);
      expect.ok(await until(async () => /\/sites\/[0-9a-f-]+\/editor/.test(new URL(page.url()).pathname), 60_000), `once the draft has a project the editor opens (at ${page.url()}; the page shows: ${await words(page)})`);
      const editor = await editorOn(expect, page);
      const card = draftCard(editor);
      expect.ok(await until(async () => (await cardStatus(editor)) === 'running', 30_000), `The editor shows the draft being written (the panel shows: ${await words(editor)})`);
      const plan = card.locator('.site-steps [data-state]');
      expect.ok(await until(async () => (await plan.count()) === PAGES.length, 15_000), `its plan lists every page (${await card.innerText().catch(() => '')})`);
      const titles = (await plan.allInnerTexts()).map((t) => t.trim());
      expect.equal(titles, PAGES.map((p) => p.title), 'by name, in order');
      expect.ok(await until(async () => (await plan.first().getAttribute('data-state')) === 'writing', 15_000), `Home is being written (${await plan.first().getAttribute('data-state')})`);
      expect.equal(await plan.first().getAttribute('aria-current'), 'page', 'and is the page open here');
      const canvas0 = editor.frameLocator('[data-testid="site-page"]');
      expect.ok(await until(async () => /being written with AI/i.test(await words(canvas0, 4_000)), 20_000), `the page in view holds its placeholder until it is written (the canvas shows: ${await words(canvas0)})`);
      expect.ok(await textCalls(h, since).length >= 2, 'the model was asked for the outline again and then for Home');
      const ask = editor.getByRole('button', { name: 'Ask for a change…' });
      expect.equal(await ask.count(), 0, 'there is no way to start an edit while the first draft is being written');
      const asksSent: string[] = [];
      page.on('request', (request) => {
        if (new URL(request.url()).pathname.endsWith('/api/sites/work/open')) asksSent.push(request.url());
      });
      await page.keyboard.press('ControlOrMeta+k');
      const commands = page.locator('.site-pop');
      expect.ok(await shows(commands, WAIT), 'the command menu opens');
      expect.equal(await commands.getByRole('button', { name: 'Ask', exact: true }).count(), 0, 'the keyboard cannot start a competing edit');
      await page.keyboard.press('Escape');
      expect.equal(asksSent, [], 'no edit started');
      await shoot(page, 'editor-running', async () => until(async () => (await cardStatus(editor)) === 'running', 60_000));

      writing.open();
      await turn;
      expect.ok(await until(async () => (await cardStatus(editor)) === 'done', 120_000), `the draft ends done (the panel shows: ${await words(editor)})`);
      const canvas = editor.frameLocator('[data-testid="site-page"]');
      expect.ok(
        await until(async () => {
          const shown = await words(canvas, 4_000);
          return !/being written with AI/i.test(shown) && /: (first draft|plumbing you can count on)/.test(shown);
        }, 30_000),
        `the page in view fills in with what was written (the canvas shows: ${await words(canvas)})`,
      );
      expect.ok(/Ready/i.test(await card.innerText()), `the editor says the site is ready (${await card.innerText()})`);
      await shoot(page, 'editor-done', async () => shows(page.getByTestId('site-page'), WAIT));
      if (await card.isVisible()) await card.getByRole('button', { name: 'Close' }).click();
      await ask.click({ timeout: WAIT });
      await editor.locator('.site-pop textarea').fill('Make the hero say open on Sundays');
      expect.ok(await editor.locator('.site-pop').getByRole('button', { name: 'Send', exact: true }).isEnabled(), 'the editor takes asks again');
      const asked = textCalls(h, since).map((c) => {
        const page = /Write the [a-z-]+ page "([^"]+)"/.exec(c.prompt)?.[1];
        return [c.result, page ?? (c.prompt.includes('Here is a drafted ') ? 'review' : c.prompt.slice(0, 30))];
      });
      console.log(`NOTE the website draft's text calls: ${JSON.stringify(asked)}`);
      const projectId = /\/sites\/([0-9a-f-]+)\/editor/.exec(new URL(page.url()).pathname)?.[1] ?? '';
      const site = await getProject(h, expect, projectId, WHO);
      expect.equal(site.pages.map((p) => p.path), PAGES.map((p) => p.path), 'the website has the pages planned');
      expect.equal(site.type, 'website', 'as a website');
    } finally {
      writing.open();
      await turn;
      h.fakes.ai.reset();
      await page.context().close();
    }
  },

  async 'a draft being planned opens in the editor even when another type is chosen meanwhile'({ h, expect }) {
    await funded(h, expect);
    const business = 'Headingley Heating';
    const { page, studio } = await studioPage(h, expect, 'website');
    try {
      script(h, [{ fail: true }, outlineOf(business, PAGES), ...pagesFrom(0)]);
      await page.getByTestId('studio-prompt').fill(describe(business));
      const cost = page.getByTestId('studio-cost');
      expect.ok(await until(async () => /Up to/.test(await cost.innerText()), 20_000), `the cost shows (${await cost.innerText()})`);
      await page.getByTestId('studio-start').click();
      const planning = page.getByTestId('studio-planning');
      expect.ok(await shows(planning, 60_000), `the Studio shows the website being planned (the page shows: ${await words(page)})`);
      await page.getByTestId('studio-type-form').click();
      expect.equal(await typeOf(studio), 'form', 'the Form chip is chosen');
      await h.clock.advance(PAST_BACKOFF_MS);
      expect.ok(await until(async () => /\/sites\/[0-9a-f-]+(\/editor)?$/.test(new URL(page.url()).pathname), 60_000), `the drafted website opens (at ${page.url()})`);
      expect.ok(new URL(page.url()).pathname.endsWith('/editor'), `a website opens in the editor, whatever chip is chosen now (at ${page.url()})`);
      const projectId = new URL(page.url()).pathname.split('/').at(-2);
      const draft = (await draftsListed(h, expect)).find((item) => item.projectId === projectId);
      if (!draft) throw new Error('the editor should belong to the website draft');
      expect.ok(await until(async () => (await draftOf(h, expect, draft.id)).status === 'done', 120_000), 'the website draft finishes using its own scripted answers');
    } finally {
      h.fakes.ai.reset();
      await page.context().close();
    }
  },

  async 'a form, a survey and a quiz each open in their builder with the assistant asked to build it'({ h, expect }) {
    await funded(h, expect);
    for (const { type, description, name } of FORM_ASKS) {
      const { page } = await formFromStudio(h, expect, type, description, name);
      await page.context().close();
    }
  },

  async 'a builder opened from the Studio stays responsive and can be left'({ h, expect }) {
    await funded(h, expect);
    const ask = FORM_ASKS[0];
    const { page, at } = await formFromStudio(h, expect, ask.type, ask.description, ask.name);
    try {
      const answers = async (ms: number) => Promise.race([page.evaluate(() => true).catch(() => false), new Promise<boolean>((resolve) => setTimeout(() => resolve(false), ms))]);
      expect.ok(await answers(10_000), 'the builder with the assistant open still answers within 10 s');
      await page.getByTestId('assistant-close').click({ timeout: 10_000 }).catch(() => undefined);
      expect.ok(await answers(10_000), 'and after the assistant is closed');
      const errors: string[] = [];
      page.on('console', (m) => {
        if (m.type() === 'error') errors.push(m.text().slice(0, 200));
      });
      page.on('pageerror', (e) => errors.push(e.message.slice(0, 200)));
      const started = Date.now();
      const left = await page.goto(at('sites'), { waitUntil: 'domcontentloaded', timeout: 30_000 }).then(
        () => true,
        () => false,
      );
      const later = left || (await shows(page.getByTestId('sites-list'), 60_000));
      const shown = await words(page).catch(() => 'nothing readable');
      expect.ok(left, `the person can leave it for the Sites list within 30 s (at ${page.url()}; the list ${later ? `showed after ${Math.round((Date.now() - started) / 1000)} s` : 'never showed in 90 s'}; the page shows: ${shown}; errors: ${errors.join(' | ') || 'none'})`);
    } finally {
      await page.context().close();
    }
  },

  async 'a template starts the Site from it and opens it; a type with none says so'({ h, expect }) {
    const { page, at } = await appPage(h, WHO);
    try {
      for (const { type, template, paths } of [
        { type: 'website', template: 'Local service', paths: ['/', '/services', '/contact'] },
        { type: 'funnel', template: 'Lead magnet funnel', paths: ['/', '/thank-you'] },
      ] as const) {
        await page.goto(at(`sites/studio?type=${type}`));
        expect.ok(await shows(page.getByTestId('ai-studio'), WAIT), 'the Studio opens');
        await page.getByTestId('studio-template-tab').click();
        const card = page.getByTestId(`studio-template-use-${template}`);
        expect.ok(await shows(card, WAIT), `Start from a template lists '${template}' for a ${type} (the page shows: ${await words(page)})`);
        await card.click();
        expect.ok(await until(async () => /\/sites\/[0-9a-f-]+\/editor$/.test(new URL(page.url()).pathname), WAIT), `picking it opens the new ${type} in the editor (at ${page.url()})`);
        const projectId = /\/sites\/([0-9a-f-]+)\/editor/.exec(new URL(page.url()).pathname)?.[1] ?? '';
        const made = await getProject(h, expect, projectId, WHO);
        expect.equal([made.type, made.name, made.pages.map((p) => p.path)], [type, template, [...paths]], `the ${type} is made from the template`);
      }
      for (const type of ['form', 'survey', 'quiz'] as const) {
        await page.goto(at(`sites/studio?type=${type}`));
        expect.ok(await shows(page.getByTestId('ai-studio'), WAIT), 'the Studio opens');
        await page.getByTestId('studio-template-tab').click();
        const empty = page.getByTestId('studio-templates-empty');
        expect.ok(await shows(empty, WAIT), `a ${type} with no templates says so, as no error (the page shows: ${await words(page)})`);
        expect.equal(await page.getByText("The templates couldn't be read").count(), 0, `no error shows for ${type}s`);
        await page.getByTestId('studio-templates-describe').click();
        expect.ok(await shows(page.getByTestId('studio-prompt'), 10_000), 'its Describe it goes back to the box');
      }
    } finally {
      await page.context().close();
    }
  },

  async "a stopped draft's Retry and Discard work on the canvas"({ h, expect }) {
    const retried = await stoppedDraft(h, expect, 'Roundhay Roofing');
    const { page, at } = await appPage(h, WHO);
    try {
      await page.goto(at(`sites/${retried.projectId}/editor`));
      const editor = await editorOn(expect, page);
      const card = draftCard(editor);
      expect.ok(await until(async () => (await cardStatus(editor)) === 'failed', 30_000), `The editor says the draft stopped (the panel shows: ${await words(editor)})`);
      expect.ok(/too long|stopped|could not/i.test(await card.innerText()), `in plain words, saying why (${await card.innerText()})`);
      expect.ok(/Home/.test(await card.innerText()), 'and what was kept');
      const retry = card.getByRole('button', { name: 'Retry', exact: true });
      const discard = card.getByRole('button', { name: 'Discard', exact: true });
      expect.ok((await retry.isVisible()) && (await discard.isVisible()), 'with Retry and Discard');
      await shoot(page, 'editor-stopped', async () => until(async () => (await cardStatus(editor)) === 'failed', 60_000));
      script(h, pagesFrom(1));
      await retry.click();
      expect.ok(await until(async () => ['running', 'done'].includes(await cardStatus(editor)), 30_000), `Retry goes on with the draft (the panel shows: ${await words(editor)})`);
      expect.ok(await until(async () => (await cardStatus(editor)) === 'done', 120_000), `until it is done (the panel shows: ${await words(editor)})`);
      expect.equal((await draftOf(h, expect, retried.id)).status, 'done', 'the draft is done');
    } finally {
      h.fakes.ai.reset();
      await page.context().close();
    }

    const dropped = await stoppedDraft(h, expect, 'Chapel Allerton Carpentry');
    const second = await appPage(h, WHO);
    try {
      await second.page.goto(second.at(`sites/${dropped.projectId}/editor`));
      const editor = await editorOn(expect, second.page);
      expect.ok(await until(async () => (await cardStatus(editor)) === 'failed', 30_000), `The editor says the draft stopped (the panel shows: ${await words(editor)})`);
      await draftCard(editor).getByRole('button', { name: 'Discard', exact: true }).click();
      expect.ok(await until(async () => !(await draftCard(editor).isVisible()), 30_000), `Discard lets the draft go (the panel shows: ${await words(editor)})`);
      expect.equal((await draftOf(h, expect, dropped.id)).status, 'discarded', 'the draft is discarded');
      expect.ok(!(await draftsListed(h, expect)).some((g) => g.id === dropped.id), 'and off the recent drafts');
      const kept = await getProject(h, expect, dropped.projectId, WHO);
      expect.ok(kept.pages.length === PAGES.length, 'the website it made stays, with its pages');
      expect.ok(/\/editor$/.test(new URL(second.page.url()).pathname), `and the editor stays open on it (at ${second.page.url()})`);
    } finally {
      await second.page.context().close();
    }
  },

  async "a stopped draft's Retry and Discard work in the Studio's recent drafts"({ h, expect }) {
    const retried = await stoppedDraft(h, expect, 'Meanwood Glazing');
    const dropped = await stoppedDraft(h, expect, 'Horsforth Tiling');
    const { page } = await studioPage(h, expect, 'website');
    try {
      const recent = page.getByTestId('generations');
      expect.ok(await shows(recent, WAIT), `the Studio lists the recent AI drafts (the page shows: ${await words(page)})`);
      const row = (name: string) => recent.getByTestId('generation').filter({ hasText: name });
      for (const name of ['Meanwood Glazing', 'Horsforth Tiling']) {
        expect.ok(await shows(row(name), WAIT), `the stopped draft of ${name} is listed (it shows: ${await words(recent)})`);
        expect.equal(await row(name).getAttribute('data-status'), 'failed', 'as stopped');
        expect.ok((await row(name).getByTestId('generation-retry').isVisible()) && (await row(name).getByTestId('generation-discard').isVisible()), `with Retry and Discard (${name})`);
      }
      await shoot(page, 'studio-stopped', async () => shows(recent, WAIT));
      await row('Horsforth Tiling').getByTestId('generation-discard').click();
      expect.ok(await until(async () => (await row('Horsforth Tiling').count()) === 0, 15_000), 'Discard takes it off the list');
      expect.equal((await draftOf(h, expect, dropped.id)).status, 'discarded', 'the draft is discarded');
      script(h, pagesFrom(1));
      await row('Meanwood Glazing').getByTestId('generation-retry').click();
      expect.ok(await until(async () => (await draftOf(h, expect, retried.id)).status === 'done', 120_000), 'Retry goes on with the draft until it is done');
      expect.ok(await until(async () => (await row('Meanwood Glazing').getAttribute('data-status').catch(() => '')) === 'done', 20_000), `the list shows it ready (it shows: ${await words(recent)})`);
      expect.ok(await shows(row('Meanwood Glazing').getByTestId('generation-open'), 5_000), 'with Open');
      await row('Meanwood Glazing').getByTestId('generation-open').click();
      expect.ok(await until(async () => new URL(page.url()).pathname.endsWith(`/sites/${retried.projectId}/editor`), WAIT), `Open opens the website in the editor (at ${page.url()})`);
    } finally {
      h.fakes.ai.reset();
      await page.context().close();
    }
  },

  async "a stopped draft says why in whole sentences"({ h, expect }) {
    const stopped = await stoppedDraft(h, expect, 'Pudsey Plastering');
    h.fakes.ai.reset();
    const error = (await draftOf(h, expect, stopped.id)).error ?? '';
    expect.ok(!/\b(and|or|so|but)\.(\s|$)/.test(error), `why it stopped is a whole sentence, never cut after a joining word (${error})`);
  },

  async "a stopped draft's canvas card explains what was charged"({ h, expect }) {
    const stopped = await stoppedDraft(h, expect, 'Farsley Fencing');
    h.fakes.ai.reset();
    const error = (await draftOf(h, expect, stopped.id)).error ?? '';
    const { page, at } = await appPage(h, WHO);
    try {
      await page.goto(at(`sites/${stopped.projectId}/editor`));
      const editor = await editorOn(expect, page);
      expect.ok(await until(async () => (await cardStatus(editor)) === 'failed', 30_000), `The editor says the draft stopped (the panel shows: ${await words(editor)})`);
      const said = (await draftCard(editor).innerText()).replace(/\s+/g, ' ');
      const charged = /(saved and charged|is charged|kept and charged)/i.test(error);
      expect.ok(charged, `given a stop whose words say what it kept was charged (${error})`);
      expect.ok(/charged/i.test(said), `the card explains the charge (${said})`);
      expect.ok(!/Nothing is charged until the draft is delivered/i.test(said), `the card does not then say nothing is charged (${said})`);
    } finally {
      await page.context().close();
    }
  },

  async "a draft that stops before it has a project shows Retry and Discard in the Studio, and both work"({ h, expect }) {
    await funded(h, expect);
    const { page } = await studioPage(h, expect, 'website');
    try {
      const words_ = describe('Bramley Bathrooms');
      const box = page.getByTestId('studio-prompt');
      const startStopping = async (what: string) => {
        script(h, [{ fail: true }, { tooLong: true }]);
        await box.fill(words_);
        const cost = page.getByTestId('studio-cost');
        expect.ok(await until(async () => /Up to/.test(await cost.innerText()), 20_000), `${what}: the cost shows (${await cost.innerText()})`);
        await page.getByTestId('studio-start').click();
        const planning = page.getByTestId('studio-planning');
        expect.ok(await shows(planning, 60_000), `${what}: the Studio shows the draft being planned (the page shows: ${await words(page)})`);
        await h.clock.advance(PAST_BACKOFF_MS);
        expect.ok(await until(async () => (await planning.getAttribute('data-status')) === 'failed', 60_000), `${what}: the Studio says the draft stopped before it had a project (it shows: ${await words(planning)})`);
        expect.ok(/stopped/i.test(await planning.innerText()), `${what}: in words (${await planning.innerText()})`);
        return planning;
      };
      const first = await startStopping('Discard');
      await first.getByTestId('generation-discard').click();
      expect.ok(await shows(box, 15_000), `Discard gives the box back (the page shows: ${await words(page)})`);
      expect.equal(await box.inputValue(), words_, 'with the words still in it');
      expect.ok(new URL(page.url()).pathname.endsWith('/sites/studio'), 'in the Studio');
      const second = await startStopping('Retry');
      script(h, [outlineOf('Bramley Bathrooms', PAGES), ...pagesFrom(0)]);
      await second.getByTestId('generation-retry').click();
      expect.ok(await until(async () => /\/sites\/[0-9a-f-]+\/editor$/.test(new URL(page.url()).pathname), 90_000), `Retry goes on and opens the website in the editor (at ${page.url()}; the page shows: ${await words(page)})`);
    } finally {
      h.fakes.ai.reset();
      await page.context().close();
    }
  },

  async "the page editor frames its Ask box with rounded corners"({ h, expect }) {
    const made = await home(h, expect, WHO);
    const { page, at } = await appPage(h, WHO);
    try {
      await page.goto(at(`sites/${made.site.id}/editor`));
      const editor = await editorOn(expect, page);
      await editor.getByRole('button', { name: 'Ask for a change…' }).click({ timeout: WAIT });
      const box = editor.locator('.site-pop textarea');
      expect.ok(await shows(box, 15_000), 'the Ask AI box shows');
      const look = await box.evaluate((el) => {
        type El = { parentElement: El | null };
        const view = globalThis as unknown as { getComputedStyle(e: El): { borderTopWidth: string; borderTopStyle: string; borderTopLeftRadius: string; fontSize: string } };
        const frame = el as unknown as El;
        const outer = frame ? view.getComputedStyle(frame) : null;
        return { border: outer ? `${outer.borderTopWidth} ${outer.borderTopStyle}` : '', radius: outer?.borderTopLeftRadius ?? '', font: view.getComputedStyle(el as unknown as El).fontSize };
      });
      expect.ok(!/^0px|none$/.test(look.border) && look.border !== '', `the box has its frame, as the app's AI boxes do (${JSON.stringify(look)})`);
      expect.ok(look.radius !== '0px' && look.radius !== '', `with rounded corners (${JSON.stringify(look)})`);
    } finally {
      await page.context().close();
    }
  },

  async 'words typed outlast a change of type and of tab'({ h, expect }) {
    const { page, studio } = await studioPage(h, expect, 'website');
    try {
      const words_ = 'A bakery in Otley that takes cake orders for collection, with a quote form.';
      const box = page.getByTestId('studio-prompt');
      await box.fill(words_);
      for (const type of ['funnel', 'form', 'survey', 'quiz', 'website'] as const) {
        await page.getByTestId(`studio-type-${type}`).click();
        expect.ok(await until(async () => (await typeOf(studio)) === type, 5_000), `the ${type} chip is chosen`);
        expect.equal(await box.inputValue(), words_, `the words stay after choosing ${type}`);
      }
      await page.getByTestId('studio-type-more').click();
      await page.getByTestId('studio-type-store-more').click();
      expect.ok(await until(async () => (await typeOf(studio)) === 'store', 5_000), 'a store is chosen under More');
      expect.ok(await shows(page.getByTestId('studio-type-store'), 5_000), 'and shows as a chip');
      expect.equal(await box.inputValue(), words_, 'the words stay after choosing a store');
      await page.getByTestId('studio-template-tab').click();
      expect.ok(await shows(page.getByTestId('studio-templates-grid').or(page.getByTestId('studio-templates-empty')).first(), WAIT), 'the templates show');
      await page.getByTestId('studio-describe-tab').click();
      expect.ok(await shows(box, 5_000), 'Describe it shows the box again');
      expect.equal(await box.inputValue(), words_, 'with the words still in it');
    } finally {
      await page.context().close();
    }
  },

  async "another Sub-account's User never sees this one's drafts"({ h, expect }) {
    const acme = await stoppedDraft(h, expect, 'Armley Electrical');
    h.fakes.ai.reset();
    const { page } = await studioPage(h, expect, 'website', WHO);
    try {
      expect.ok(await shows(page.getByTestId('generation').filter({ hasText: 'Armley Electrical' }), WAIT), `Acme's Studio lists its draft (the page shows: ${await words(page)})`);
    } finally {
      await page.context().close();
    }
    const birch = await h.browser();
    const other = await birch.page({ as: BIRCH_ADMIN, subAccount: 'Birch' });
    try {
      await other.goto(birch.path('Birch', 'sites/studio'));
      expect.ok(await shows(other.getByTestId('ai-studio'), WAIT), `Birch's Studio opens (the page shows: ${await words(other)})`);
      await other.waitForTimeout(3_000);
      expect.ok(!(await words(other, 20_000)).includes('Armley Electrical'), `Birch's Studio shows nothing of Acme's draft (it shows: ${await words(other)})`);
      await other.goto(birch.path('Birch', 'sites'));
      expect.ok(await shows(other.getByTestId('sites-list'), WAIT), "Birch's Sites list opens");
      await other.waitForTimeout(3_000);
      expect.ok(!(await words(other, 20_000)).includes('Armley Electrical'), `nor does Birch's Sites list (it shows: ${await words(other)})`);
    } finally {
      await other.context().close();
    }
    expect.ok(!(await draftsListed(h, expect, BIRCH_ADMIN, 'Birch')).some((g) => g.id === acme.id), "Birch's drafts never list Acme's");
    const read = await call(rest(h, BIRCH_ADMIN, 'Birch'), S.GenerationGet, { id: acme.id });
    expect.ok(!read.ok && read.error.code === 'not_found', `reading Acme's draft from Birch is not found (${JSON.stringify(read).slice(0, 200)})`);
  },

  async "the page editor stops and reviews private changes and the legacy editor keeps picture and microphone controls"({ h, expect }) {
    await checkPrivateEditor(h, expect);
    const made = await home(h, expect, WHO);
    const { page, at } = await appPage(h, WHO);
    let release: () => void = () => undefined;
    try {
      await page.goto(at(`sites/${made.site.id}/editor?legacy=1`));
      const editor = await legacyEditorOn(expect, page);
      const panel = askAi(editor);
      const box = panel.locator('textarea');
      const chips = panel.getByTestId('ed-ask-chip');
      expect.equal(await chips.count(), 0, 'the box starts with no chip');

      const file = panel.locator('input[type="file"]');
      await file.setInputFiles({ name: 'storefront.png', mimeType: 'image/png', buffer: png(320, 200, [190, 60, 40]) });
      expect.ok(await until(async () => (await chips.count()) === 1, 10_000), `a picture is a chip in the box (the panel shows: ${await panelText(editor)})`);
      expect.ok(/Picture: storefront\.png/.test(await chips.first().innerText()), `named for the picture (${await chips.first().innerText()})`);
      expect.equal(await box.inputValue(), 'Build this page from the picture.', 'the box says what a picture alone asks');
      await file.setInputFiles({ name: 'menu-board.png', mimeType: 'image/png', buffer: png(320, 200, [30, 90, 160]) });
      await file.setInputFiles({ name: 'van-livery.png', mimeType: 'image/png', buffer: png(320, 200, [20, 140, 90]) });
      expect.ok(await until(async () => (await chips.count()) === 2, 10_000), `at most 2 pictures are kept (${(await chips.allInnerTexts()).join(' | ')})`);
      const named = (await chips.allInnerTexts()).join(' | ');
      expect.ok(/menu-board/.test(named) && /van-livery/.test(named) && !/storefront/.test(named), `the newest two (${named})`);
      await chips.filter({ hasText: 'menu-board' }).getByTestId('ed-ask-chip-remove').click();
      expect.ok(await until(async () => (await chips.count()) === 1, 5_000), 'a picture chip is removed by its ×');

      const held = gate();
      release = held.open;
      const m = modelMark(h);
      modelAnswers(h, says({ reply: 'I built the page from your picture.' }, held.wait));
      await box.fill('Make the first section look like this van');
      await panel.getByRole('button', { name: 'Send', exact: true }).click();
      expect.ok(await until(async () => (await panel.locator('.ed-working').count()) === 1, 15_000), `the ask works (the panel shows: ${await panelText(editor)})`);
      expect.equal(await panel.getByRole('button', { name: 'Stop', exact: true }).count(), 0, 'with no Stop for an ask with a picture');
      expect.ok(await panel.getByRole('button', { name: 'Send', exact: true }).isDisabled(), 'and Send off meanwhile');
      expect.ok(await until(async () => h.fakes.ai.calls.length > m, 30_000), 'the model is asked');
      expect.equal(h.fakes.ai.calls[m]?.files, 1, 'with the one picture');
      held.open();
      expect.ok(await askEnded(editor, 60_000), `the ask ends (the panel shows: ${await panelText(editor)})`);
      expect.ok(await shows(panel.getByText('I built the page from your picture.'), 10_000), 'with its answer');
      expect.equal(await chips.count(), 0, 'the picture leaves the box once sent');

      const canvas = editor.frameLocator('#preview-frame');
      const hero = canvas.getByText(HERO_WORDS).first();
      expect.ok(await shows(hero, 30_000), `the canvas shows the hero (the canvas shows: ${await words(canvas)})`);
      await hero.click();
      expect.ok(await until(async () => (await chips.count()) === 1, 10_000), `clicking the hero makes it a chip in the box (the panel shows: ${await panelText(editor)})`);
      await chips.first().getByTestId('ed-ask-chip-remove').click();
      expect.ok(await until(async () => (await chips.count()) === 0, 5_000), 'the part chip is removed by its ×');

      const stopHeld = gate();
      release = stopHeld.open;
      const before = (await getProject(h, expect, made.site.id, WHO)).version;
      modelAnswers(h, says({ reply: 'The hero now says "Open late on Fridays".', updates: [{ target: 'n0', props: pairs({ headline: 'Open late on Fridays' }) }] }, stopHeld.wait));
      const sm = modelMark(h);
      await askFor(expect, editor, 'Make the hero say Open late on Fridays');
      const stop = panel.getByRole('button', { name: 'Stop', exact: true });
      expect.ok(await shows(stop, 15_000), `Stop shows while a text ask works (the panel shows: ${await panelText(editor)})`);
      expect.ok(await until(async () => h.fakes.ai.calls.length > sm, 30_000), 'the model is asked');
      await stop.click();
      await page.waitForTimeout(2_000);
      stopHeld.open();
      expect.ok(await askEnded(editor, 60_000), `the ask ends after Stop (the panel shows: ${await panelText(editor)})`);
      expect.ok(/stopped/i.test(await panelText(editor)), `the panel says it stopped (${(await panelText(editor)).slice(0, 400)})`);
      await page.waitForTimeout(2_000);
      expect.equal((await getProject(h, expect, made.site.id, WHO)).version, before, 'nothing is saved');

      modelAnswers(
        h,
        says({ reply: 'Two looks fit your site.', question: { text: 'Which colours should the buttons use?', options: ['Navy and white', 'Forest green and cream'] } }),
        says({ reply: 'The buttons are navy now.', updates: [{ target: 'n0', props: pairs({ headline: 'Plumbing you can trust, in navy' }) }] }),
        says({ reply: 'The buttons are navy now.', updates: [{ target: 'n0', props: pairs({ headline: 'Plumbing you can trust, in navy' }) }] }),
      );
      await askFor(expect, editor, 'Change the button colour');
      const question = panel.locator('.ed-question');
      expect.ok(await shows(question, 60_000), `the AI asks back, with options (the panel shows: ${await panelText(editor)})`);
      await question.getByRole('button', { name: /Navy and white/ }).click();
      await question.getByRole('button', { name: 'Continue', exact: true }).click();
      expect.ok(await until(async () => /navy now/i.test(await panelText(editor)), 60_000), `answering it goes on with the change (the panel shows: ${await panelText(editor)})`);
      expect.ok(await askEnded(editor, 60_000), 'and the ask ends');
    } finally {
      release();
      h.fakes.ai.reset();
      await page.context().close();
    }

    const blocked = await appPage(h, WHO);
    await blocked.page.addInitScript({ content: microphone({ deny: 'NotAllowedError' }) });
    try {
      await blocked.page.goto(blocked.at(`sites/${made.site.id}/editor?legacy=1`));
      const editor = await legacyEditorOn(expect, blocked.page);
      const panel = askAi(editor);
      const box = panel.locator('textarea');
      await box.fill('Make the hero calmer');
      await panel.getByRole('button', { name: 'Speak', exact: true }).click();
      expect.ok(await shows(panel.getByText(/microphone is blocked/i), 10_000), `a blocked microphone says so (the panel shows: ${await panelText(editor)})`);
      expect.equal(await box.inputValue(), 'Make the hero calmer', 'and the box keeps its words');
    } finally {
      await blocked.page.context().close();
    }
  },

  async 'the Studio is reached by keyboard, each stop showing where focus is'({ h, expect }) {
    await funded(h, expect);
    const { page, studio } = await studioPage(h, expect, 'website');
    try {
      await page.getByTestId('studio-prompt').fill('A family plumber in Leeds with a quote form.');
      const cost = page.getByTestId('studio-cost');
      expect.ok(await until(async () => /Up to/.test(await cost.innerText()), 20_000), `the cost shows (${await cost.innerText()})`);
      await page.getByRole('heading', { name: 'AI Studio' }).first().click({ force: true }).catch(() => undefined);
      await page.locator('body').focus().catch(() => undefined);
      const stops: { id: string; look: string; tag: string }[] = [];
      for (let i = 0; i < 60; i++) {
        await page.keyboard.press('Tab');
        const now = await focusShows(page);
        stops.push(now);
        if (now.id === 'studio-start') break;
      }
      const ids = stops.map((s) => s.id);
      for (const want of ['studio-type-website', 'studio-type-funnel', 'studio-type-form', 'studio-type-survey', 'studio-type-quiz', 'studio-type-more', 'studio-describe-tab', 'studio-prompt', 'studio-voice', 'studio-start']) {
        expect.ok(ids.includes(want), `Tab reaches ${want} (stops: ${ids.join(', ')})`);
      }
      const noRing: string[] = [];
      for (const stop of stops.filter((x) => x.id.startsWith('studio-'))) {
        const plain = await lookOf(page, stop.id);
        if (plain === stop.look) noRing.push(`${stop.id} (${stop.look})`);
      }
      expect.equal(noRing, [], 'each stop in the Studio shows a focus ring');
      await page.getByTestId('studio-type-funnel').focus();
      await page.keyboard.press('Space');
      expect.ok(await until(async () => (await typeOf(studio)) === 'funnel', 5_000), 'Space on a chip chooses it');
      await page.getByTestId('studio-type-quiz').focus();
      await page.keyboard.press('Enter');
      expect.ok(await until(async () => (await typeOf(studio)) === 'quiz', 5_000), 'and Enter does');
      await page.getByTestId('studio-type-website').focus();
      await page.keyboard.press('Enter');
      expect.ok(await until(async () => (await typeOf(studio)) === 'website', 5_000), 'back to a website');
      await page.getByTestId('studio-template-tab').focus();
      await page.keyboard.press('Enter');
      const card = page.locator('[data-testid^="studio-template-use-"]').first();
      expect.ok(await shows(card, WAIT), `Enter on Start from a template shows the templates (the page shows: ${await words(page)})`);
      let reached = '';
      let focusedLook = '';
      const passed: string[] = [];
      for (let i = 0; i < 40 && !reached; i++) {
        await page.keyboard.press('Tab');
        const now = await focusShows(page);
        passed.push(now.id);
        if (now.id.startsWith('studio-template-use-')) reached = now.id;
        focusedLook = now.look;
      }
      expect.ok(reached !== '', `Tab reaches a template card (stops: ${passed.join(', ')})`);
      const plainCard = await lookOf(page, reached);
      expect.ok(focusedLook !== plainCard, `which shows a focus ring (focused: ${focusedLook}; unfocused: ${plainCard})`);
    } finally {
      await page.context().close();
    }
  },
};

export default checks;
