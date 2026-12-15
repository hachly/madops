// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { randomUUID } from 'node:crypto';
import { mkdirSync, readdirSync, statSync } from 'node:fs';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import { acceptanceTemplate } from '../src/acceptance/index.ts';
import type { BrowserPage, HarnessBrowser } from '../src/browser.ts';
import type { ModelAnswer } from '../src/fakes-ai.ts';
import { boot, type Driver, type Harness } from '../src/index.ts';
import { ok, rest } from './attack-records.ts';

let h: Harness;
let browser: HarnessBrowser;

const ADMIN = 'Acme Admin';
const T = 240_000;
const WAIT = 30_000;
const admin = (): Driver => rest(h, ADMIN, 'Acme');
const sleep = (ms: number) => new Promise((r) => setTimeout(r, ms));
const WORD = `Summitview${randomUUID().slice(0, 6)}`;
const TAG = `open-day-${randomUUID().slice(0, 6)}`;
const byTag = { field: 'tags', op: 'is', value: TAG };

interface Board {
  id: string;
  version: number;
  widgets: { id: string; title: string | null }[];
}
let board: Board = { id: '', version: 0, widgets: [] };

function answer(n: string) {
  return {
    summary: `Summitview welcomed 5 new patients in ${n}, most of them from Google.`,
    wentUp: [`New patients rose to 5 from 0 (${n}).`],
    wentDown: [`Referrals stayed low at 1 (${n}).`],
    standsOut: [`Google leads the sources with 3 of 5 (${n}).`],
    nextSteps: [`Thank the patient who referred a friend (${n}).`, `Ask Google patients for a review (${n}).`],
  };
}

function scripted(bodies: readonly unknown[], extra: Partial<Extract<ModelAnswer, { text: string }>> = {}): void {
  h.fakes.ai.script(bodies.map((body) => ({ text: typeof body === 'string' ? body : JSON.stringify(body), for: WORD, ...extra })));
}

function summariesSince(mark: number): string[] {
  return [...new Set(h.fakes.ai.calls.slice(mark).filter((c) => c.prompt.includes(WORD)).map((c) => c.requestId.replace(/-again$/, '')))];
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
  const dir = join(logs, newest, 'dashboards-ai-summary');
  mkdirSync(dir, { recursive: true });
  return dir;
}

interface Opened {
  page: BrowserPage;
  summarizes: string[];
}

async function home(theme: 'light' | 'dark' = 'light', width = 1440, query: Record<string, string> = {}, as = ADMIN): Promise<Opened> {
  const page = await browser.page({ as, subAccount: 'Acme' });
  const summarizes: string[] = [];
  page.on('request', (r) => {
    if (/\/dashboards\/summarize/.test(new URL(r.url()).pathname)) summarizes.push(r.url());
  });
  await page.setViewportSize({ width, height: width < 600 ? 844 : 900 });
  await page.addInitScript({ content: `localStorage.setItem('madops.preferences', JSON.stringify({ theme: ${JSON.stringify(theme)} }))` });
  await page.goto(`${browser.path('Acme', 'home')}?${new URLSearchParams({ dashboard: board.id, ...query }).toString()}`);
  await page.waitForFunction((t) => (globalThis as unknown as { document: { documentElement: { classList: { contains(c: string): boolean } } } }).document.documentElement.classList.contains(t), theme, { timeout: WAIT });
  await page.getByTestId('dashboard-select').waitFor({ state: 'visible', timeout: WAIT });
  await page.getByTestId(`widget-${board.widgets[0]?.id ?? ''}`).waitFor({ state: 'visible', timeout: WAIT });
  return { page, summarizes };
}

const panel = (page: BrowserPage) => page.getByTestId('dashboard-summary');

async function shown(page: BrowserPage): Promise<{ text: string; up: string[]; down: string[]; standsOut: string[]; next: string[]; from: string }> {
  const lines = (testId: string) => page.getByTestId(testId).locator('li').allTextContents().catch(() => [] as string[]);
  return {
    text: (await page.getByTestId('dashboard-summary-text').textContent({ timeout: WAIT })) ?? '',
    up: await lines('dashboard-summary-up'),
    down: await lines('dashboard-summary-down'),
    standsOut: await lines('dashboard-summary-stands-out'),
    next: await lines('dashboard-summary-next'),
    from: ((await page.getByTestId('dashboard-summary-from').textContent()) ?? '').trim(),
  };
}

async function summarise(page: BrowserPage): Promise<void> {
  await page.getByTestId('summarize').click({ timeout: WAIT });
  await page.getByTestId('dashboard-summary-text').waitFor({ state: 'visible', timeout: WAIT });
}

async function gone(page: BrowserPage): Promise<boolean> {
  return panel(page).waitFor({ state: 'detached', timeout: 10_000 }).then(() => true, () => false);
}

async function choose(page: BrowserPage, testId: string, option: string): Promise<void> {
  await page.getByTestId(testId).click({ timeout: WAIT });
  await page.getByRole('option', { name: option, exact: true }).click({ timeout: WAIT });
}

async function lowContrast(page: BrowserPage, selector: string, min = 4.5): Promise<string[]> {
  return page.evaluate(
    ({ selector, min }) => {
      interface Canvas2d {
        fillStyle: string;
        clearRect(x: number, y: number, w: number, h: number): void;
        fillRect(x: number, y: number, w: number, h: number): void;
        getImageData(x: number, y: number, w: number, h: number): { data: ArrayLike<number> };
      }
      interface El {
        textContent: string | null;
        tagName: string;
        parentElement: El | null;
        getAttribute(name: string): string | null;
      }
      const doc = (globalThis as unknown as { document: { createElement(tag: 'canvas'): { getContext(kind: '2d'): Canvas2d | null }; querySelectorAll(s: string): ArrayLike<El> } }).document;
      const view = globalThis as unknown as { getComputedStyle(el: El): { color: string; backgroundColor: string } };
      const ctx = doc.createElement('canvas').getContext('2d');
      if (!ctx) return ['no canvas to read colours with'];
      type Rgba = [number, number, number, number];
      const rgba = (color: string): Rgba => {
        ctx.clearRect(0, 0, 1, 1);
        ctx.fillStyle = '#000';
        ctx.fillStyle = color;
        ctx.fillRect(0, 0, 1, 1);
        const d = ctx.getImageData(0, 0, 1, 1).data;
        return [d[0] ?? 0, d[1] ?? 0, d[2] ?? 0, (d[3] ?? 0) / 255];
      };
      const lum = ([r, g, b]: Rgba) => {
        const f = (v: number) => {
          const s = v / 255;
          return s <= 0.03928 ? s / 12.92 : ((s + 0.055) / 1.055) ** 2.4;
        };
        return 0.2126 * f(r) + 0.7152 * f(g) + 0.0722 * f(b);
      };
      const out: string[] = [];
      for (const el of Array.from(doc.querySelectorAll(selector))) {
        const words = el.textContent?.trim() ?? '';
        if (!words) continue;
        let bg: Rgba = [255, 255, 255, 1];
        for (let n: El | null = el; n; n = n.parentElement) {
          const c = rgba(view.getComputedStyle(n).backgroundColor);
          if (c[3] > 0.5) {
            bg = c;
            break;
          }
        }
        const a = lum(rgba(view.getComputedStyle(el).color));
        const b = lum(bg);
        const ratio = (Math.max(a, b) + 0.05) / (Math.min(a, b) + 0.05);
        if (ratio < min) out.push(`${el.getAttribute('data-testid') ?? el.tagName}: ${ratio.toFixed(2)} ("${words.slice(0, 40)}")`);
      }
      return out;
    },
    { selector, min },
  );
}

function overflow(page: BrowserPage): Promise<number> {
  return page.evaluate(() => {
    const d = (globalThis as unknown as { document: { documentElement: { scrollWidth: number; clientWidth: number } } }).document.documentElement;
    return d.scrollWidth - d.clientWidth;
  });
}

beforeAll(async () => {
  h = await boot({ template: await acceptanceTemplate(), engine: true });
  browser = await h.browser();
  for (const [firstName, lastName, source] of [
    ['Marisol', 'Vega', 'google'],
    ['Ken', 'Watanabe', 'google'],
    ['Priya', 'Raman', 'google'],
    ['Tomas', 'Lindqvist', 'referral'],
    ['Aisha', 'Bello', 'facebook'],
  ] as const) {
    ok(await admin().call('contacts.create', { firstName, lastName, email: `${firstName}.${lastName}.${randomUUID().slice(0, 6)}@baysidedental.example`.toLowerCase(), source, tags: [TAG] }), `adding ${firstName} ${lastName}`);
  }
  board = ok<Board>(
    await admin().call('dashboards.create', {
      name: `${WORD} front desk`,
      widgets: [
        { type: 'number', title: 'New patients', metric: 'contacts.new', compare: true, filter: byTag, layout: { x: 0, y: 0, w: 4, h: 3 } },
        { type: 'pie', title: 'Patients by source', metric: 'contacts.new', breakdowns: ['source'], filter: byTag, layout: { x: 4, y: 0, w: 4, h: 3 } },
        { type: 'text', text: 'Front desk: call back every new patient within a day.', layout: { x: 8, y: 0, w: 4, h: 3 } },
      ],
    }),
    'the dashboard',
  );
}, 10 * 60_000);
afterAll(async () => {
  await h?.close();
});

describe("Home › a dashboard's AI summary", () => {
  it('guard: the dashboard draws its five patients for its own period', async () => {
    const opened = ok<{ figures: { widgetId: string; state: string; result: { total: { value: number | null } } | null }[] }>(await admin().call('dashboards.get', { id: board.id }), 'opening the dashboard');
    expect(opened.figures.map((f) => ({ state: f.state, total: f.result?.total.value ?? null }))).toEqual([
      { state: 'ok', total: 5 },
      { state: 'ok', total: 5 },
      { state: 'static', total: null },
    ]);
  });

  it('opening Home on the dashboard asks no model, sends no summary request and shows no summary, while the Summarise button is offered', async () => {
    const mark = h.fakes.ai.calls.length;
    const { page, summarizes } = await home();
    try {
      await page.waitForLoadState('networkidle', { timeout: WAIT }).catch(() => undefined);
      await sleep(1_500);
      const button = page.getByTestId('summarize');
      const offered = await button.waitFor({ state: 'visible', timeout: WAIT }).then(() => true, () => false);
      expect({
        offered,
        hint: offered ? ((await button.innerText()) ?? '').trim() : null,
        panel: await panel(page).count(),
        requests: summarizes.length,
        modelCalls: summariesSince(mark).length,
      }).toEqual({ offered: true, hint: 'Summarise', panel: 0, requests: 0, modelCalls: 0 });
    } finally {
      await page.context().close().catch(() => undefined);
    }
  }, T);

  it('pressing Summarise shows a placeholder while the model writes, then the summary, its lists and what it was written from, after one model call; Close hides it', async () => {
    let release: () => void = () => undefined;
    const held = new Promise<void>((resolve) => {
      release = resolve;
    });
    scripted([answer('the first ask')], { wait: held });
    const { page, summarizes } = await home();
    try {
      const mark = h.fakes.ai.calls.length;
      await page.getByTestId('summarize').click({ timeout: WAIT });
      await panel(page).waitFor({ state: 'visible', timeout: WAIT });
      const writing = {
        busy: await panel(page).getAttribute('aria-busy'),
        says: ((await panel(page).innerText()) ?? '').replace(/\s+/g, ' ').trim(),
        buttonHeld: await page.getByTestId('summarize').isDisabled(),
        text: await page.getByTestId('dashboard-summary-text').count(),
      };
      release();
      await page.getByTestId('dashboard-summary-text').waitFor({ state: 'visible', timeout: WAIT });
      const done = await shown(page);
      const want = answer('the first ask');
      expect({ writing, done, busy: await panel(page).getAttribute('aria-busy'), requests: summarizes.length, modelCalls: summariesSince(mark).length }).toEqual({
        writing: { busy: 'true', says: expect.stringContaining('Summing up what you can see on this dashboard') as string, buttonHeld: true, text: 0 },
        done: { text: want.summary, up: want.wentUp, down: want.wentDown, standsOut: want.standsOut, next: want.nextSteps, from: 'From the 2 figures you can see for this period.' },
        busy: 'false',
        requests: 1,
        modelCalls: 1,
      });
      await page.getByTestId('dashboard-summary-close').click({ timeout: WAIT });
      expect(await gone(page), 'Close hides the summary').toBe(true);
      expect(summariesSince(mark).length, 'closing asks nothing more').toBe(1);
    } finally {
      release();
      await page.context().close().catch(() => undefined);
    }
  }, T);

  it('a Role that may read the dashboard but not use AI is offered no Summarise button and asks nothing; the same Role with create in AI is offered it', async () => {
    const owner = rest(h, 'Owner of Harbor', null);
    const sam = h.world.user('Sam').id;
    const reads = { contacts: ['view'], reporting: ['view'] };
    ok(await admin().call('dashboards.share', { id: board.id, shares: [{ userId: sam, access: 'view' }] }), 'sharing the dashboard with Sam');
    const seen: Record<string, unknown> = {};
    try {
      for (const [label, rights] of [
        ['without', reads],
        ['with', { ...reads, ai: ['create'] }],
      ] as const) {
        const role = ok<{ id: string }>(await owner.call('roles.create', { name: `Front desk ${label} AI ${randomUUID().slice(0, 6)}`, rights }), 'a Role');
        ok(await owner.call('users.role.set', { userId: sam, role: { roleId: role.id } }), 'Sam on the Role');
        const mark = h.fakes.ai.calls.length;
        const { page, summarizes } = await home('light', 1440, {}, 'Sam');
        try {
          await page.waitForLoadState('networkidle', { timeout: WAIT }).catch(() => undefined);
          const button = page.getByTestId('summarize');
          const offered = await button.waitFor({ state: 'visible', timeout: label === 'with' ? WAIT : 5_000 }).then(() => true, () => false);
          seen[label] = { offered, buttons: await button.count(), panel: await panel(page).count(), requests: summarizes.length, modelCalls: summariesSince(mark).length };
        } finally {
          await page.context().close().catch(() => undefined);
        }
      }
    } finally {
      ok(await owner.call('users.role.set', { userId: sam, role: { builtIn: 'user' } }), 'Sam back on User');
      ok(await admin().call('dashboards.share', { id: board.id, shares: [] }), 'the share taken back');
    }
    expect(seen).toEqual({
      without: { offered: false, buttons: 0, panel: 0, requests: 0, modelCalls: 0 },
      with: { offered: true, buttons: 1, panel: 0, requests: 0, modelCalls: 0 },
    });
  }, T);

  it('a summary answered after the period changed is charged once and stays on the new period, shown once and saying the view it was written for', async () => {
    let release: () => void = () => undefined;
    const held = new Promise<void>((resolve) => {
      release = resolve;
    });
    scripted([answer('the late ask')], { wait: held });
    const acme = h.world.subAccount('Acme').id;
    const charged = async () => Number((await h.pools.admin.query<{ n: string }>('SELECT count(*)::text AS n FROM ai_calls WHERE sub_account_id = $1', [acme])).rows[0]?.n ?? 0);
    const madeFor = async (page: BrowserPage) => {
      const label = page.getByTestId('dashboard-summary-for');
      return (await label.count()) === 0 ? null : ((await label.textContent()) ?? '').replace(/\s+/g, ' ').trim();
    };
    const { page, summarizes } = await home();
    try {
      const before = await charged();
      const answered = page.waitForResponse((r) => /\/dashboards\/summarize/.test(new URL(r.url()).pathname), { timeout: WAIT }).then((r) => r.status(), () => 0);
      await page.getByTestId('summarize').click({ timeout: WAIT });
      await panel(page).waitFor({ state: 'visible', timeout: WAIT });
      const writtenFor = await madeFor(page);
      await choose(page, 'report-period', 'Last 7 days');
      await page.waitForURL(/period=last-7-days/, { timeout: WAIT });
      const placeholderOnNew = { panels: await panel(page).count(), busy: await panel(page).getAttribute('aria-busy') };
      release();
      const status = await answered;
      await page.getByTestId('dashboard-summary-text').waitFor({ state: 'visible', timeout: WAIT });
      await sleep(1_500);
      const onNew = { panels: await panel(page).count(), text: (await shown(page)).text, madeFor: await madeFor(page) };
      const calls = (await charged()) - before;
      await page.screenshot({ path: join(shotDir(), 'late-summary-labelled.png'), fullPage: false }).catch(() => undefined);
      await choose(page, 'report-period', 'Last 30 days');
      await page.waitForURL(/period=last-30-days/, { timeout: WAIT });
      await sleep(1_500);
      console.log(`[ai-summary] the late summary, back on the period it was written for: ${JSON.stringify({ panels: await panel(page).count(), madeFor: await madeFor(page) })}`);
      const label = `Written for “${WORD} front desk”, Last 30 days`;
      expect({ writtenFor, status, placeholderOnNew, onNew, calls, requests: summarizes.length }).toEqual({
        writtenFor: null,
        status: 200,
        placeholderOnNew: { panels: 1, busy: 'true' },
        onNew: { panels: 1, text: answer('the late ask').summary, madeFor: label },
        calls: 1,
        requests: 1,
      });
    } finally {
      release();
      await page.context().close().catch(() => undefined);
    }
  }, T);

  it('regression: a summary still being written when the period changes says only the view it was written for while the new period loads, never that the dashboard was changed', async () => {
    let release: () => void = () => undefined;
    const held = new Promise<void>((resolve) => {
      release = resolve;
    });
    let answerGets: () => void = () => undefined;
    const gets = new Promise<void>((resolve) => {
      answerGets = resolve;
    });
    scripted([answer('the loading ask')], { wait: held });
    const { page } = await home();
    try {
      await page.getByTestId('summarize').click({ timeout: WAIT });
      await panel(page).waitFor({ state: 'visible', timeout: WAIT });
      await page.route(
        (url) => /\/dashboards\/get$/.test(url.pathname),
        async (route) => {
          await gets;
          await route.continue().catch(() => undefined);
        },
      );
      await choose(page, 'report-period', 'Last 7 days');
      await page.waitForURL(/period=last-7-days/, { timeout: WAIT });
      await sleep(1_000);
      const label = page.getByTestId('dashboard-summary-for');
      const loading = (await label.count()) === 0 ? null : ((await label.textContent()) ?? '').replace(/\s+/g, ' ').trim();
      console.log(`[ai-summary] the placeholder while the new period loads: ${JSON.stringify(loading)}`);
      answerGets();
      release();
      await page.getByTestId('dashboard-summary-text').waitFor({ state: 'visible', timeout: WAIT });
      expect(loading, 'the placeholder while the new period loads').toBe(`Written for “${WORD} front desk”, Last 30 days`);
    } finally {
      answerGets();
      release();
      await page.context().close().catch(() => undefined);
    }
  }, T);

  it('the summary clears when the period changes, when a quick filter is set, and when the dashboard is edited', async () => {
    scripted(['period', 'filter', 'edit'].map((n) => answer(`the ${n} ask`)));
    const { page } = await home();
    const seen: Record<string, unknown> = {};
    try {
      await summarise(page);
      seen['shownBeforePeriod'] = (await shown(page)).text;
      await choose(page, 'report-period', 'Last 7 days');
      await page.waitForURL(/period=last-7-days/, { timeout: WAIT });
      seen['goneOnPeriod'] = await gone(page);
      await choose(page, 'report-period', 'Last 30 days');
      await page.waitForURL(/period=last-30-days/, { timeout: WAIT });
      await sleep(1_500);
      console.log(`[ai-summary] back on the period it was written for, the summary ${(await panel(page).count()) > 0 ? 'shows again' : 'stays gone'}`);

      if ((await panel(page).count()) === 0) await summarise(page);
      seen['shownBeforeFilter'] = (await page.getByTestId('dashboard-summary-text').count()) === 1;
      await page.getByTestId('dashboard-filter').click({ timeout: WAIT });
      await page.getByTestId('filter-source').fill('google');
      await page.getByTestId('filter-source').press('Enter');
      await page.waitForURL(/source=google/, { timeout: WAIT });
      seen['goneOnFilter'] = await gone(page);
      await page.keyboard.press('Escape');
      await page.getByTestId('filter-chip-source').getByRole('button').click({ timeout: WAIT });
      await page.waitForURL((url) => !url.searchParams.get('source'), { timeout: WAIT });
      await sleep(1_500);
      console.log(`[ai-summary] with the filter taken off again, the summary ${(await panel(page).count()) > 0 ? 'shows again' : 'stays gone'}`);

      if ((await panel(page).count()) === 0) await summarise(page);
      seen['shownBeforeEdit'] = (await page.getByTestId('dashboard-summary-text').count()) === 1;
      await page.getByTestId('add-widget').click({ timeout: WAIT });
      const library = page.getByTestId('widget-library');
      await library.waitFor({ state: 'visible', timeout: WAIT });
      const preset = library.locator('[data-testid^="preset-contacts-"]').first();
      await preset.waitFor({ state: 'visible', timeout: WAIT });
      const added = page.waitForResponse((r) => r.url().includes('/api/dashboards/widgets/add'), { timeout: WAIT }).then((r) => r.status(), () => 0);
      await preset.click({ timeout: WAIT });
      seen['added'] = await added;
      await page.getByTestId('widget-dialog').waitFor({ state: 'hidden', timeout: WAIT });
      seen['goneOnEdit'] = await gone(page);
      const now = ok<{ dashboard: Board }>(await admin().call('dashboards.get', { id: board.id }), 'the dashboard after the edit').dashboard;
      seen['versionMoved'] = now.version > board.version;
      await page.screenshot({ path: join(shotDir(), 'cleared-after-edit.png'), fullPage: true }).catch(() => undefined);
    } finally {
      await page.context().close().catch(() => undefined);
    }
    expect(seen).toEqual({
      shownBeforePeriod: answer('the period ask').summary,
      goneOnPeriod: true,
      shownBeforeFilter: true,
      goneOnFilter: true,
      shownBeforeEdit: true,
      added: 200,
      goneOnEdit: true,
      versionMoved: true,
    });
  }, T);

  it("an answer holding HTML, markdown, over-long lines and a key of its own is drawn as plain capped text, none of it as the page's own", async () => {
    const hostile = {
      summary: `<img src=x onerror="window.__pwned=1"> **Bold claim** [Open](javascript:window.__pwned=2) ${'x'.repeat(2_000)}`,
      wentUp: [`<script>window.__pwned=3</script>${'y'.repeat(2_000)}`],
      wentDown: ['<b>Referrals</b> fell'],
      standsOut: ['<iframe src="https://evil.example/"></iframe>'],
      nextSteps: ['# Heading\n- a list item'],
      secret: 'Unseen words from a key the schema has not',
    };
    scripted([hostile]);
    const { page } = await home();
    try {
      await summarise(page);
      const drawn = await shown(page);
      const inside = await panel(page).evaluate((node) => {
        const el = node as unknown as { querySelectorAll(q: string): ArrayLike<unknown>; textContent: string | null };
        return { elements: el.querySelectorAll('img, script, iframe, a, b, strong, h1, em').length, text: el.textContent ?? '' };
      });
      const pwned = await page.evaluate(() => (globalThis as unknown as { __pwned?: unknown }).__pwned ?? null);
      await page.screenshot({ path: join(shotDir(), 'hostile-answer.png'), fullPage: false }).catch(() => undefined);
      expect({
        elements: inside.elements,
        pwned,
        summaryLength: drawn.text.length,
        summaryStart: drawn.text.slice(0, 120),
        upLengths: drawn.up.map((l) => l.length),
        upStart: drawn.up.map((l) => l.slice(0, 40)),
        down: drawn.down,
        standsOut: drawn.standsOut,
        next: drawn.next,
        secretShown: inside.text.includes('Unseen words'),
      }).toEqual({
        elements: 0,
        pwned: null,
        summaryLength: 1_500,
        summaryStart: hostile.summary.slice(0, 120),
        upLengths: [400],
        upStart: [hostile.wentUp[0]?.slice(0, 40)],
        down: hostile.wentDown,
        standsOut: hostile.standsOut,
        next: hostile.nextSteps,
        secretShown: false,
      });
    } finally {
      await page.context().close().catch(() => undefined);
    }
  }, T);

  for (const theme of ['light', 'dark'] as const) {
    for (const [size, width] of [
      ['desktop', 1440],
      ['phone', 390],
    ] as const) {
      it(`the panel fits the page, reads on its ground and closes (${theme}, ${size})`, async () => {
        scripted([answer(`the ${theme} ${size} ask`)]);
        const { page } = await home(theme, width);
        try {
          await summarise(page);
          const box = await panel(page).boundingBox();
          const close = page.getByTestId('dashboard-summary-close');
          await close.scrollIntoViewIfNeeded({ timeout: WAIT });
          const closeBox = await close.boundingBox();
          await panel(page).screenshot({ path: join(shotDir(), `panel-${theme}-${size}.png`) }).catch(() => undefined);
          await page.screenshot({ path: join(shotDir(), `home-${theme}-${size}.png`), fullPage: true }).catch(() => undefined);
          const fits = box !== null && box.x >= 0 && box.x + box.width <= width + 1;
          const closeIn = closeBox !== null && closeBox.x >= 0 && closeBox.x + closeBox.width <= width + 1 && closeBox.width >= 16 && closeBox.height >= 16;
          const unread = await lowContrast(page, '[data-testid="dashboard-summary"] span, [data-testid="dashboard-summary"] p, [data-testid="dashboard-summary"] li');
          const sideways = await overflow(page);
          await close.click({ timeout: WAIT });
          expect({ text: (await gone(page)) ? 'closed' : 'still open', fits, closeIn, sideways: sideways <= 1, unread }).toEqual({ text: 'closed', fits: true, closeIn: true, sideways: true, unread: [] });
        } finally {
          await page.context().close().catch(() => undefined);
        }
      }, T);
    }
  }
});
