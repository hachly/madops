// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { AttackChecks } from '../../tests/src/acceptance/attacks.ts';
import type { Expect } from '../../tests/src/acceptance/types.ts';
import type { BrowserPage } from '../../tests/src/browser.ts';
import type { Harness } from '../../tests/src/boot.ts';
import { features, mark, script, sent } from '../_support/ai-gateway.ts';
import { funded } from '../_support/email.ts';
import { OWNER, ada, getContact, rest } from '../_support/steps.ts';
import { project } from '../_support/sites.ts';
import { adAccount } from '../marketing/ads-support.ts';
import { appPage, openInEditor, shows, until, words } from '../sites/editor-browser.spec.ts';
import { acmeHome } from '../sites/helpers.ts';
import { microphone } from './dictation.ts';

const USER = 'Sam';
const WAIT = 30_000;

const MICROPHONE = microphone({ recognition: false });

function posted(page: BrowserPage): string[] {
  const tools: string[] = [];
  page.on('request', (request) => {
    if (request.method() !== 'POST') return;
    const path = new URL(request.url()).pathname;
    const at = path.indexOf('/api/');
    if (at >= 0) tools.push(path.slice(at + '/api/'.length).split('/').join('.'));
  });
  return tools;
}

async function micPage(h: Harness, who = USER, mic = MICROPHONE): Promise<{ page: BrowserPage; path: (rest: string) => string; tools: string[] }> {
  const browser = await h.browser();
  const page = await browser.page({ as: who, subAccount: 'Acme' });
  await page.setViewportSize({ width: 1440, height: 950 });
  await page.addInitScript({ content: mic });
  return { page, path: (rest) => browser.path('Acme', rest), tools: posted(page) };
}

const talk = (page: BrowserPage) => page.waitForTimeout(600);

type Box = { voice: ReturnType<BrowserPage['getByTestId']>; input: ReturnType<BrowserPage['getByTestId']>; recording: ReturnType<BrowserPage['getByTestId']> };

const records = async (box: Box): Promise<boolean> => (await shows(box.recording, 10_000)) && /^Done/.test((await box.voice.getAttribute('aria-label')) ?? '');

async function dictate(h: Harness, expect: Expect, page: BrowserPage, tools: string[], box: Box, typed: string, said: string, what: string): Promise<void> {
  expect.ok(await shows(box.input, WAIT), `${what}: the box shows (the page shows: ${await words(page)})`);
  expect.ok(await shows(box.voice, WAIT), `${what}: the box has a mic`);
  await box.input.fill(typed);
  script(h, [{ transcript: said, seconds: 3 }]);
  const m = mark(h);
  const from = tools.length;
  await box.voice.click({ timeout: WAIT });
  expect.ok(await records(box), `${what}: pressing the mic listens`);
  await talk(page);
  await box.voice.click({ timeout: WAIT });
  const want = `${typed} ${said}`;
  const written = await until(async () => (await box.input.inputValue()) === want, 20_000);
  expect.ok(written, `${what}: what was said is written after what was typed ('${await box.input.inputValue()}', expected '${want}')`);
  await page.waitForTimeout(1_500);
  expect.equal(sent(h, m).map((c) => c.kind), ['transcribe'], `${what}: the model is asked to transcribe, and nothing else`);
  expect.equal(tools.slice(from), ['ai.speech.transcribe'], `${what}: the only change sent is the transcription`);
  expect.equal(await box.input.inputValue(), want, `${what}: the words stay in the box for the person to send`);
}

const boxOf = (page: BrowserPage, voice: string, input: string): Box => ({ voice: page.getByTestId(voice), input: page.getByTestId(input), recording: page.getByTestId(voice.replace(/-voice$/, '-recording')) });

async function mediaAi(page: BrowserPage, path: (rest: string) => string): Promise<Box> {
  await page.goto(path('media'));
  await page.getByTestId('media-ai').click({ timeout: WAIT });
  await page.getByTestId('media-ai-dialog').waitFor({ state: 'visible', timeout: WAIT });
  return boxOf(page, 'media-ai-voice', 'media-ai-prompt');
}

const checks: AttackChecks = {
  async "the ad draft's offer box's mic writes what was said into it, and nothing is sent"({ h, expect }) {
    await funded(h, expect);
    const { account } = await adAccount(h, expect);
    const { page, path, tools } = await micPage(h);
    try {
      await page.goto(path('marketing/ads'));
      await page.getByTestId('ad-manager').waitFor({ state: 'visible', timeout: WAIT });
      await page.getByTestId('ads-create').click({ timeout: WAIT });
      await page.getByTestId(`ads-create-network-${account.network}`).getByTestId(`ads-create-account-${account.name}`).click({ timeout: WAIT });
      await page.getByTestId('ads-create-next').click({ timeout: WAIT });
      await page.getByTestId('ads-create-start-ai').click({ timeout: WAIT });
      await page.getByTestId('ads-create-go').click({ timeout: WAIT });
      await page.getByTestId('ads-draft-dialog').waitFor({ state: 'visible', timeout: WAIT });
      await dictate(h, expect, page, tools, boxOf(page, 'ads-draft-voice', 'ads-draft-offer'), 'Spring offer:', '20% off boiler servicing until the end of March', 'the ad draft offer box');
      expect.ok(await page.getByTestId('ads-draft-dialog').isVisible(), 'the dialog is still open, nothing drafted');
    } finally {
      await page.context().close();
    }
  },

  async "the blog posts' topic box's mic writes what was said into it, and nothing is sent"({ h, expect }) {
    await funded(h, expect);
    const blog = await project(h, expect, 'blog', 'Acme journal');
    const { page, path, tools } = await micPage(h);
    try {
      await page.goto(`${path(`sites/${blog.id}`)}?view=posts`);
      await page.getByTestId('posts-ai').click({ timeout: WAIT });
      await page.getByTestId('posts-ai-dialog').waitFor({ state: 'visible', timeout: WAIT });
      await dictate(h, expect, page, tools, boxOf(page, 'posts-ai-voice', 'posts-ai-topic'), 'Posts about', 'keeping pipes from freezing in winter', 'the blog posts topic box');
      expect.ok(await page.getByTestId('posts-ai-dialog').isVisible(), 'the dialog is still open, nothing drafted');
    } finally {
      await page.context().close();
    }
  },

  async "the course box's mic writes what was said into it, and nothing is sent"({ h, expect }) {
    await funded(h, expect);
    const { page, path, tools } = await micPage(h);
    try {
      await page.goto(path('memberships/courses'));
      await page.getByTestId('course-ai').click({ timeout: WAIT });
      await page.getByTestId('course-ai-dialog').waitFor({ state: 'visible', timeout: WAIT });
      await dictate(h, expect, page, tools, boxOf(page, 'course-ai-voice', 'course-ai-ask'), 'A course on', 'looking after a combi boiler at home', 'the course box');
      expect.ok(await page.getByTestId('course-ai-dialog').isVisible(), 'the dialog is still open, nothing drafted');
    } finally {
      await page.context().close();
    }
  },

  async "the new site's prompt box's mic writes what was said into it, and nothing is sent"({ h, expect }) {
    await funded(h, expect);
    const { page, path, tools } = await micPage(h);
    const confirmed: string[] = [];
    page.on('request', (request) => {
      if (request.method() === 'POST' && new URL(request.url()).pathname.endsWith('/api/sites/projects/generate') && /"confirm"\s*:\s*true/.test(request.postData() ?? '')) confirmed.push(request.postData() ?? '');
    });
    const drafts = async () => Number((await h.pools.migrator.query<{ n: number }>('SELECT count(*)::int AS n FROM sites_generations')).rows[0]?.n ?? -1);
    const projects = async () => Number((await h.pools.migrator.query<{ n: number }>('SELECT count(*)::int AS n FROM sites_projects')).rows[0]?.n ?? -1);
    const before = { drafts: await drafts(), projects: await projects() };
    try {
      await page.goto(path('sites'));
      await page.getByTestId('create-project').click({ timeout: WAIT });
      await page.getByTestId('create-project-dialog').waitFor({ state: 'visible', timeout: WAIT });
      await page.getByTestId('choice-ai').click({ timeout: WAIT });
      await page.getByTestId('create-project-next').click({ timeout: WAIT });
      const studio = page.getByTestId('ai-studio');
      expect.ok(await shows(studio, WAIT), `the AI Studio opens (the page shows: ${await words(page)})`);
      expect.equal(await studio.getAttribute('data-type'), 'website', 'on a website, from the whole Sites list');
      const box = boxOf(page, 'studio-voice', 'studio-prompt');
      expect.ok(await shows(box.input, WAIT), `the new site's prompt box shows (the page shows: ${await words(page)})`);
      expect.ok(await shows(box.voice, WAIT), 'the box has a mic');
      await box.input.fill('A website for');
      script(h, [{ transcript: 'a family plumber in Denver with same-day callouts', seconds: 3 }]);
      const m = mark(h);
      const from = tools.length;
      await box.voice.click({ timeout: WAIT });
      expect.ok(await records(box), 'pressing the mic listens');
      await talk(page);
      await box.voice.click({ timeout: WAIT });
      const want = 'A website for a family plumber in Denver with same-day callouts';
      expect.ok(await until(async () => (await box.input.inputValue()) === want, 20_000), `what was said is written after what was typed ('${await box.input.inputValue()}', expected '${want}')`);
      await page.waitForTimeout(2_000);
      expect.equal(sent(h, m).map((c) => c.kind), ['transcribe'], 'the model is asked to transcribe, and nothing else');
      const changes = tools.slice(from);
      expect.ok(changes.includes('ai.speech.transcribe'), `the transcription is sent (${changes.join(', ')})`);
      expect.equal(changes.filter((t) => t !== 'ai.speech.transcribe' && t !== 'sites.projects.generate'), [], 'every other change is the cost asked, which makes nothing');
      expect.equal(confirmed, [], 'no draft is confirmed');
      expect.equal(await box.input.inputValue(), want, 'the words stay in the box for the person to send');
      expect.ok(await studio.isVisible(), 'the Studio is still open');
      expect.equal({ drafts: await drafts(), projects: await projects() }, before, 'no draft and no project is made');
    } finally {
      await page.context().close();
    }
  },

  async "the site editor's Ask AI mic writes what was said into its box, and nothing is sent; the box grows to about ten lines"({ h, expect }) {
    await funded(h, expect);
    const site = await acmeHome(h, expect);
    const { page, at } = await appPage(h, USER);
    await page.addInitScript({ content: MICROPHONE });
    try {
      const { editor } = await openInEditor(expect, page, at, site, h);
      const panel = editor.getByRole('complementary').filter({ hasText: 'Ask AI' });
      expect.ok(await shows(panel, 15_000), `the 'Ask AI' panel shows (the editor shows: ${await words(editor)})`);
      const box = panel.locator('textarea');
      const mic = panel.getByRole('button', { name: 'Speak', exact: true });
      expect.ok(await shows(mic, 15_000), `the Ask AI box has a mic named Speak (the panel shows: ${await words(panel)})`);
      const tools: string[] = [];
      page.on('request', (request) => {
        const url = new URL(request.url());
        if (request.method() === 'POST' && url.pathname.includes('/api/')) tools.push(url.pathname.slice(url.pathname.indexOf('/api/') + 5).split('/').join('.'));
      });
      await box.fill('Make the hero');
      const said = 'say open on Sundays too';
      script(h, [{ transcript: said, seconds: 2 }]);
      const m = mark(h);
      await mic.click();
      const stop = panel.getByRole('button', { name: /^Done/ });
      expect.ok(await shows(stop, 10_000), 'pressing Speak listens (its button now says Done)');
      await talk(page);
      await stop.click();
      const want = `Make the hero ${said}`;
      expect.ok(await until(async () => (await box.inputValue()) === want, 20_000), `what was said is written after what was typed ('${await box.inputValue()}')`);
      await page.waitForTimeout(1_500);
      expect.equal(sent(h, m).map((c) => c.kind), ['transcribe'], 'the model is asked to transcribe, and nothing else');
      expect.equal(tools.filter((t) => t.startsWith('sites.studio') || t.startsWith('ai.')), [], 'no ask is sent');
      expect.ok(tools.includes('sites.editor.transcribe'), `the editor transcribes through its own tool (${tools.join(', ')})`);
      expect.equal(await box.inputValue(), want, 'the words stay in the box for the person to send');
      const height = async () => box.evaluate((el) => (el as unknown as { getBoundingClientRect(): { height: number } }).getBoundingClientRect().height);
      const short = await height();
      await box.fill(Array.from({ length: 30 }, (_, i) => `Line ${i + 1} of what to change`).join('\n'));
      expect.ok(await until(async () => (await height()) > short + 100, 5_000), `a long ask grows the box (from ${short}px to ${await height()}px)`);
      expect.ok((await height()) <= 250, `to about 240px, then it scrolls (${await height()}px)`);
      const scrolls = await box.evaluate((el) => {
        const t = el as unknown as { scrollHeight: number; clientHeight: number };
        return t.scrollHeight > t.clientHeight;
      });
      expect.ok(scrolls, 'the rest of a long ask scrolls inside the box');
    } finally {
      await page.context().close();
    }
  },

  async 'a refused dictation says why'({ h, expect }) {
    await funded(h, expect);
    await features(h, expect, { drafting: false });
    const { page, path } = await micPage(h);
    try {
      const box = await mediaAi(page, path);
      expect.ok(await shows(box.voice, WAIT), `the box has a mic (the page shows: ${await words(page)})`);
      await box.voice.click({ timeout: WAIT });
      expect.ok(await records(box), 'pressing the mic listens');
      await talk(page);
      await box.voice.click({ timeout: WAIT });
      const dialog = page.getByTestId('media-ai-dialog');
      const told = await until(async () => /switched off/i.test(await dialog.innerText().catch(() => '')), 10_000);
      expect.ok(told, `the dialog says drafting is switched off (it shows: ${(await dialog.innerText().catch(() => '')).replace(/\s+/g, ' ').slice(0, 400)})`);
      const alert = page.getByTestId('media-ai-voice-refused');
      expect.ok(await shows(alert, 5_000), 'the refusal shows under the box');
      expect.equal(await alert.getAttribute('role'), 'alert', 'as an alert');
      expect.ok(/switched off/i.test(await alert.innerText()), `in the refusal's own words (${await alert.innerText()})`);
      expect.equal(await box.input.inputValue(), '', 'and nothing is written into the box');
    } finally {
      await page.context().close();
      await features(h, expect, { drafting: true });
    }
  },

  async "the assistant lists each change with its own Undo, folds the reads, and Undo reverts the Record"({ h, expect }) {
    await funded(h, expect);
    const a = await ada(h, expect, { city: 'Lyon' });
    const tag = `spring-${Date.now().toString(36)}`;
    const browser = await h.browser();
    const page = await browser.page({ as: USER, subAccount: 'Acme' });
    try {
      await page.goto(browser.path('Acme', 'contacts'));
      await page.getByTestId('assistant-toggle').click({ timeout: 20_000 });
      const mode = page.getByTestId('assistant-mode');
      await mode.waitFor({ state: 'visible', timeout: WAIT });
      if ((await mode.getAttribute('aria-pressed')) !== 'true' && (await mode.isEnabled())) await mode.click();
      script(h, [
        { tool: 'contacts.update', input: { id: a.id, city: 'Paris' } },
        { tool: 'records.tags.add', input: { recordId: a.id, tags: [tag] } },
        { tool: 'contacts.get', input: { id: a.id } },
        { text: `Ada now lives in Paris and has the tag '${tag}'.` },
      ]);
      await page.getByTestId('assistant-input').fill(`Move Ada to Paris and tag her ${tag}`, { timeout: WAIT });
      await page.getByTestId('assistant-send').click();
      const answer = page.getByTestId('assistant-turn-assistant').last();
      const changes = answer.getByTestId('assistant-change');
      expect.ok(await until(async () => (await changes.count()) === 2, 30_000), `the answer lists its two changes (it shows: ${(await answer.innerText().catch(() => '')).replace(/\s+/g, ' ')})`);
      expect.equal(await answer.getByTestId('assistant-change-undo').count(), 2, 'each with its own Undo');
      const read = await getContact(expect, rest(h, OWNER), a.id);
      expect.equal([read.city, read.tags.some((t) => t.name === tag)], ['Paris', true], 'both changes were made');
      const toggle = answer.getByTestId('assistant-steps-toggle');
      expect.ok(await shows(toggle, 5_000), 'the read is folded under one line');
      expect.ok(/Other steps \(1\)/.test(await toggle.innerText()), `that counts one other step (${await toggle.innerText()})`);
      const folded = answer.locator('details li');
      expect.equal(await folded.count(), 1, 'one read is under it');
      expect.ok(!(await folded.first().isVisible()), 'hidden until the line is opened');
      await toggle.click();
      expect.ok(await shows(folded.first(), 5_000), 'shown once opened');
      expect.ok(await answer.getByTestId('assistant-copy').isVisible(), 'the answer can be copied');

      await changes.nth(1).getByTestId('assistant-change-undo').click();
      expect.ok(await shows(changes.nth(1).getByText('Undone', { exact: true }), 15_000), `the tag's row says Undone (it shows: ${await changes.nth(1).innerText()})`);
      const afterTag = await getContact(expect, rest(h, OWNER), a.id);
      expect.equal([afterTag.city, afterTag.tags.some((t) => t.name === tag)], ['Paris', false], 'the tag is gone and the city is still Paris');
      expect.equal(await changes.nth(0).getByTestId('assistant-change-undo').count(), 1, "the city's Undo is still offered");

      await changes.nth(0).getByTestId('assistant-change-undo').click();
      expect.ok(await shows(changes.nth(0).getByText('Undone', { exact: true }), 15_000), `the city's row says Undone (it shows: ${await changes.nth(0).innerText()})`);
      expect.equal((await getContact(expect, rest(h, OWNER), a.id)).city, 'Lyon', 'Ada is back in Lyon');
    } finally {
      await page.context().close();
    }
  },
};

export default checks;
