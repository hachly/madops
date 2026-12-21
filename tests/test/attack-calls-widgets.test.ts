// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { mkdirSync, readdirSync, statSync } from 'node:fs';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { ROLE_ACTIONS, type RoleAction } from '@mados/tools';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import { acceptanceTemplate } from '../src/acceptance/index.ts';
import type { BrowserPage, HarnessBrowser } from '../src/browser.ts';
import { boot, type Driver, type Harness } from '../src/index.ts';
import { ADDRESS, callsFor, established, fresh, topUp } from './attack-phone.ts';
import { asRole, code, ok, rest } from './attack-records.ts';

let h: Harness;
let browser: HarnessBrowser;
beforeAll(async () => {
  h = await topUp(await established(await boot({ template: await acceptanceTemplate() })));
  browser = await h.browser();
}, 10 * 60_000);
afterAll(async () => {
  await h?.close();
});

const ADMIN = 'Acme Admin';
const admin = (): Driver => rest(h, ADMIN, 'Acme');
const sam = (): Driver => rest(h, 'Sam', 'Acme');
const sleep = (ms: number) => new Promise((r) => setTimeout(r, ms));
const tag = () => `${Date.now().toString(36)}${Math.random().toString(36).slice(2, 6)}`;
const PERIOD = { preset: 'last-30-days' } as const;

type Unit = 'count' | 'money' | 'seconds' | 'ratio';
interface Result {
  unit: Unit;
  total: { value: number | null };
  rows: { key: Record<string, string | null>; value: number | null }[];
  series: { date: string; value: number | null }[];
}
interface Widget {
  id: string;
  type: string;
  title: string | null;
  metric: string | null;
  breakdowns: string[];
}
interface Figure {
  widgetId: string;
  state: string;
  problem: string | null;
  result: Result | null;
}

const CALL_WIDGETS = [
  { title: 'Calls', type: 'number', metric: 'calls.count', breakdowns: [] },
  { title: 'Answered calls', type: 'number', metric: 'calls.answered', breakdowns: [] },
  { title: 'Answer rate', type: 'number', metric: 'calls.answer-rate', breakdowns: [] },
  { title: 'Talk time', type: 'number', metric: 'calls.talk-seconds', breakdowns: [] },
  { title: 'Average talk time', type: 'number', metric: 'calls.average-talk-seconds', breakdowns: [] },
  { title: 'First-time callers', type: 'number', metric: 'calls.first-time-callers', breakdowns: [] },
  { title: 'Calls over time', type: 'line', metric: 'calls.count', breakdowns: [] },
  { title: 'Calls by source', type: 'pie', metric: 'calls.count', breakdowns: ['source'] },
  { title: 'Calls by outcome', type: 'bar', metric: 'calls.count', breakdowns: ['status'] },
  { title: 'Top team members by calls', type: 'table', metric: 'calls.count', breakdowns: ['userId'] },
  { title: 'Top team members by talk time', type: 'table', metric: 'calls.talk-seconds', breakdowns: ['userId'] },
  { title: 'Incoming and outgoing calls by outcome', type: 'bar', metric: 'calls.count', breakdowns: ['direction', 'status'] },
] as const;
type CallWidget = (typeof CALL_WIDGETS)[number];

function rightsBut(without: string | null): Record<string, readonly RoleAction[]> {
  const modules = [...new Set(h.registry.tools.map((t) => t.permission?.module).filter((m): m is string => typeof m === 'string'))];
  return Object.fromEntries(modules.filter((m) => m !== without).map((m) => [m, ROLE_ACTIONS]));
}

function written(value: number | null, unit: Unit): string {
  if (value === null) return '—';
  if (unit === 'ratio') return new Intl.NumberFormat('en-US', { style: 'percent', maximumFractionDigits: 1 }).format(value);
  if (unit === 'seconds')
    return value >= 3600
      ? new Intl.NumberFormat('en-US', { style: 'unit', unit: 'hour', maximumFractionDigits: 1 }).format(value / 3600)
      : new Intl.NumberFormat('en-US', { style: 'unit', unit: 'minute', maximumFractionDigits: 1 }).format(value / 60);
  return new Intl.NumberFormat('en-US').format(value);
}

async function asked(w: Pick<CallWidget, 'metric' | 'breakdowns'>, interval?: 'day'): Promise<Result> {
  return ok<Result>(
    await admin().call('metrics.query', { metric: w.metric, period: PERIOD, ...(w.breakdowns.length ? { breakdowns: [...w.breakdowns] } : {}), ...(interval ? { interval } : {}) }),
    `${w.metric} by ${w.breakdowns.join(', ') || 'nothing'}`,
  );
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
  const dir = join(logs, newest, 'calls-widgets');
  mkdirSync(dir, { recursive: true });
  return dir;
}

async function home(who: string, dashboardId: string, theme: 'light' | 'dark' = 'light', width = 1440): Promise<BrowserPage> {
  const page = await browser.page({ as: who, subAccount: 'Acme' });
  await page.setViewportSize({ width, height: width < 600 ? 844 : 900 });
  await page.addInitScript({ content: `localStorage.setItem('madops.preferences', JSON.stringify({ theme: ${JSON.stringify(theme)} }))` });
  await page.goto(`${browser.path('Acme', 'home')}?${new URLSearchParams({ dashboard: dashboardId }).toString()}`);
  await page.waitForFunction((t) => (globalThis as unknown as { document: { documentElement: { classList: { contains(c: string): boolean } } } }).document.documentElement.classList.contains(t), theme, { timeout: 30_000 });
  await page.getByTestId('dashboard-select').waitFor({ state: 'visible', timeout: 30_000 });
  return page;
}

async function library(page: BrowserPage): Promise<{ heading: string; presets: { id: string; title: string }[] }[]> {
  await page.getByTestId('add-widget').click({ timeout: 30_000 });
  const lib = page.getByTestId('widget-library');
  await lib.waitFor({ state: 'visible', timeout: 30_000 });
  await lib.locator('[data-testid^="preset-contacts-"]').first().waitFor({ state: 'visible', timeout: 30_000 });
  return lib.locator('section').evaluateAll((sections) =>
    sections.map((s) => {
      const el = s as unknown as { querySelector(q: string): { textContent: string | null } | null; querySelectorAll(q: string): ArrayLike<{ getAttribute(n: string): string | null; innerText: string }> };
      return {
        heading: (el.querySelector('h3')?.textContent ?? '').trim(),
        presets: Array.from(el.querySelectorAll('[data-testid^="preset-"]')).map((b) => ({ id: b.getAttribute('data-testid') ?? '', title: (b.innerText.split('\n')[0] ?? '').trim() })),
      };
    }),
  );
}

interface Drawn {
  total: string | null;
  values: string[];
  names: string[];
  points: number | null;
  problem: boolean;
}

const tileOf = (page: BrowserPage, widget: Widget) => page.locator(`[data-widget-id="${widget.id}"]`);

async function drawnOf(page: BrowserPage, widget: Widget): Promise<Drawn> {
  const card = tileOf(page, widget);
  await card.waitFor({ state: 'visible', timeout: 30_000 });
  return card.evaluate((node) => {
    interface El {
      textContent: string | null;
      innerText: string;
      getAttribute(n: string): string | null;
      querySelector(q: string): El | null;
      querySelectorAll(q: string): ArrayLike<El>;
    }
    const el = node as unknown as El;
    const text = (e: El | null | undefined) => (e?.innerText ?? '').trim();
    const all = (q: string) => Array.from(el.querySelectorAll(q));
    const kpi = el.querySelector('[data-testid="kpi-value"]');
    const trend = el.querySelector('[data-testid="trend-total"]');
    const series = el.querySelector('[data-testid="series-chart"]');
    let values: string[] = [];
    let names: string[] = [];
    const board = el.querySelector('[data-testid="leaderboard"], [data-testid="breakdown-bars"]');
    const donut = el.querySelector('[data-testid="donut-chart"]');
    const stacked = el.querySelector('[data-testid="stacked-bars"]');
    if (board) {
      const rows = Array.from(board.querySelectorAll('tbody tr')).map((tr) => Array.from(tr.querySelectorAll('td')).map((td) => text(td)));
      const ranked = board.getAttribute('data-testid') === 'leaderboard';
      names = rows.map((r) => r[ranked ? 1 : 0] ?? '');
      values = rows.map((r) => r[ranked ? 2 : 1] ?? '');
    } else if (donut) {
      const items = Array.from(donut.querySelectorAll('[data-testid="chart-legend"] li')).map((li) => Array.from(li.querySelectorAll('span')).map((s) => text(s)));
      names = items.map((r) => r[1] ?? '');
      values = items.map((r) => r[2] ?? '');
    } else if (stacked) {
      const rows = Array.from(stacked.querySelectorAll(':scope > ul:first-child > li')).map((li) => Array.from(li.querySelectorAll(':scope > span:first-child > span')).map((s) => text(s)));
      names = rows.map((r) => r[0] ?? '');
      values = rows.map((r) => r[1] ?? '');
    }
    return {
      total: kpi ? text(kpi) : trend ? text(trend) : null,
      values,
      names,
      points: series ? Number(series.getAttribute('data-points')) : null,
      problem: all('[data-slot="notice"], [role="alert"]').length > 0 || /Can't show this figure/.test(el.innerText),
    };
  });
}

async function wanted(widget: Widget): Promise<Drawn> {
  const result = await asked({ metric: widget.metric as CallWidget['metric'], breakdowns: widget.breakdowns as unknown as CallWidget['breakdowns'] }, widget.type === 'line' ? 'day' : undefined);
  const byDesc = (a: number, b: number) => b - a;
  if (widget.breakdowns.length === 0) {
    return { total: written(result.total.value, result.unit), values: [], names: [], points: widget.type === 'line' ? result.series.length : null, problem: false };
  }
  if (widget.breakdowns.length === 2) {
    const sums = new Map<string, number>();
    for (const r of result.rows) sums.set(r.key[widget.breakdowns[0] ?? ''] ?? '', (sums.get(r.key[widget.breakdowns[0] ?? ''] ?? '') ?? 0) + (r.value ?? 0));
    return { total: null, values: [...sums.values()].sort(byDesc).map((v) => written(v, result.unit)), names: [], points: null, problem: false };
  }
  return { total: null, values: result.rows.map((r) => r.value ?? 0).sort(byDesc).map((v) => written(v, result.unit)), names: [], points: null, problem: false };
}

async function settledDrawn(page: BrowserPage, widget: Widget, want: Drawn): Promise<Drawn> {
  const same = (d: Drawn) => JSON.stringify({ ...d, names: [] }) === JSON.stringify(want);
  let last = await drawnOf(page, widget);
  for (let i = 0; i < 60 && !same(last); i++) {
    await sleep(250);
    last = await drawnOf(page, widget);
  }
  return last;
}

describe('Reporting › the widget library’s Calls group', () => {
  let dashboardId = '';
  let widgets: Widget[] = [];
  let samName = '';

  beforeAll(async () => {
    samName = h.world.user('Sam').name;
    const samId = h.world.user('Sam').id;
    const routing = { ring: { kind: 'user', userId: samId }, unanswered: { kind: 'voicemail' } };
    const number = async (name: string) => {
      const bought = ok<{ id: string; number: string }>(await admin().call('phone-numbers.buy', { number: fresh(), name, emergencyAddress: ADDRESS }), `Acme's Admin buying ${name}`);
      ok(await admin().call('phone-numbers.update', { id: bought.id, routing }), `${name} rings Sam, then voicemail`);
      return bought;
    };
    const frontDesk = await number('Front desk');
    const salesLine = await number('Sales line');
    ok(await admin().call('call-tracking.sources.assign', { numberId: frontDesk.id, source: 'Billboard' }), 'the front desk serves the Billboard source');
    const person = async (firstName: string, lastName: string, phone: string) => {
      ok(await admin().call('contacts.create', { firstName, lastName, phone, email: `${firstName}.${lastName}@baysidedental.example`.toLowerCase() }), `adding ${firstName}`);
      return phone;
    };
    const grace = await person('Grace', 'Okafor', '+12025550141');
    const malik = await person('Malik', 'Johnson', '+12025550142');
    const hana = await person('Hana', 'Sato', '+12025550143');
    const voice = h.fakes.voice;
    const graceCall = await voice.ring({ from: grace, to: frontDesk.number });
    const [kept] = await callsFor(h, graceCall.externalId);
    if (!kept) throw new Error("Grace's call was not kept");
    ok(await sam().call('calls.answer', { id: kept.id }), 'Sam answers Grace');
    await voice.talk(graceCall.externalId, 120);
    await voice.hangup(graceCall.externalId);
    const malikCall = await voice.ring({ from: malik, to: frontDesk.number });
    await voice.hangup(malikCall.externalId);
    const hanaCall = await voice.ring({ from: hana, to: salesLine.number });
    await voice.noAnswer(hanaCall.externalId);
    await voice.leaveVoicemail(hanaCall.externalId, 20, 'Hi, this is Hana, please call me back about the whitening offer.');
    await voice.hangup(hanaCall.externalId);
    const mark = voice.calls.length;
    const placed = ok<{ status: string }>(await sam().call('calls.start', { to: malik, channelAccountId: salesLine.id }), 'Sam calling Malik back');
    const carried = voice.calls.slice(mark).find((c) => c.direction === 'outbound' && !c.drop);
    if (!carried) throw new Error(`the carrier placed no call to Malik (${placed.status})`);
    await voice.answer(carried.id);
    await voice.talk(carried.id, 45);
    await voice.hangup(carried.id);
    for (let i = 0; i < 120; i++) {
      const all = await asked({ metric: 'calls.count', breakdowns: [] });
      const talk = await asked({ metric: 'calls.talk-seconds', breakdowns: [] });
      if (all.total.value === 4 && talk.total.value === 165) break;
      await sleep(250);
    }
    dashboardId = ok<{ id: string }>(await admin().call('dashboards.create', { name: `Front desk calls ${tag()}` }), 'an empty dashboard').id;
  }, 5 * 60_000);

  it('guard: metrics.query counts the calls made', async () => {
    const total = async (metric: CallWidget['metric']) => (await asked({ metric, breakdowns: [] })).total.value;
    const rows = async (metric: CallWidget['metric'], by: string) => Object.fromEntries((await asked({ metric, breakdowns: [by] as unknown as CallWidget['breakdowns'] })).rows.map((r) => [r.key[by] ?? '(none)', r.value]));
    expect({
      calls: await total('calls.count'),
      answered: await total('calls.answered'),
      answerRate: await total('calls.answer-rate'),
      talk: await total('calls.talk-seconds'),
      average: await total('calls.average-talk-seconds'),
      firstTime: await total('calls.first-time-callers'),
      bySource: await rows('calls.count', 'source'),
      byStatus: await rows('calls.count', 'status'),
      byDirection: await rows('calls.count', 'direction'),
      samTalk: (await rows('calls.talk-seconds', 'userId'))[h.world.user('Sam').id],
    }).toEqual({
      calls: 4,
      answered: 2,
      answerRate: 1 / 3,
      talk: 165,
      average: 82.5,
      firstTime: 3,
      bySource: { Billboard: 2, '(none)': 2 },
      byStatus: { answered: 2, missed: 1, voicemail: 1 },
      byDirection: { inbound: 3, outbound: 1 },
      samTalk: 165,
    });
  });

  it("the library has a Calls group of the twelve call widgets, the Conversations group none; the Admin adds each, saved over its call Metric", async () => {
    const page = await home(ADMIN, dashboardId);
    try {
      const groups = await library(page);
      const calls = groups.find((g) => g.heading === 'Calls');
      const conversations = groups.find((g) => g.heading === 'Conversations');
      expect({
        calls: calls?.presets.map((p) => p.title) ?? null,
        allCallIds: (calls?.presets ?? []).every((p) => p.id.startsWith('preset-calls-')),
        conversationsCallWidgets: (conversations?.presets ?? []).filter((p) => /call/i.test(p.title)).map((p) => p.title),
        elsewhere: groups.filter((g) => g.heading !== 'Calls').flatMap((g) => g.presets).filter((p) => /\bcall/i.test(p.title)).map((p) => p.title),
      }).toEqual({ calls: CALL_WIDGETS.map((w) => w.title), allCallIds: true, conversationsCallWidgets: [], elsewhere: [] });
      await page.screenshot({ path: join(shotDir(), 'library.png'), fullPage: false }).catch(() => undefined);
      for (const [i, preset] of (calls?.presets ?? []).entries()) {
        if (i > 0) await library(page);
        const added = page.waitForResponse((r) => r.url().includes('/api/dashboards/widgets/add'), { timeout: 30_000 });
        await page.getByTestId(preset.id).click({ timeout: 30_000 });
        expect((await added).status(), `adding ${preset.title}`).toBe(200);
        await page.getByTestId('widget-dialog').waitFor({ state: 'hidden', timeout: 30_000 });
      }
    } finally {
      await page.context().close().catch(() => undefined);
    }
    const saved = ok<{ dashboard: { widgets: Widget[] } }>(await admin().call('dashboards.get', { id: dashboardId }), 'the dashboard as saved').dashboard.widgets;
    widgets = saved;
    expect(saved.map((w) => ({ title: w.title, type: w.type, metric: w.metric, breakdowns: w.breakdowns }))).toEqual(CALL_WIDGETS.map((w) => ({ ...w, breakdowns: [...w.breakdowns] })));
  }, 300_000);

  it("dashboards.get answers each call widget's figure as metrics.query answers it", async () => {
    expect(widgets.length, 'guard: the twelve widgets were added').toBe(12);
    const figures = ok<{ figures: Figure[] }>(await admin().call('dashboards.get', { id: dashboardId, period: PERIOD }), 'opening the dashboard').figures;
    const got: Record<string, unknown> = {};
    const want: Record<string, unknown> = {};
    for (const w of widgets) {
      const f = figures.find((x) => x.widgetId === w.id);
      const q = await asked({ metric: w.metric as CallWidget['metric'], breakdowns: w.breakdowns as unknown as CallWidget['breakdowns'] });
      const shape = (r: Result | null | undefined) => (r ? { total: r.total.value, rows: [...r.rows].map((x) => [JSON.stringify(x.key), x.value]).sort() } : null);
      got[w.title ?? w.id] = { state: f?.state ?? null, ...shape(f?.result) };
      want[w.title ?? w.id] = { state: 'ok', ...shape(q) };
    }
    expect(got).toEqual(want);
  }, 120_000);

  for (const [theme, size, width] of [
    ['light', 'desktop', 1440],
    ['dark', 'phone', 390],
  ] as const) {
    it(`each call widget draws what metrics.query answers: every total and row, Sam and Billboard by name (${theme}, ${size})`, async () => {
      expect(widgets.length, 'guard: the twelve widgets were added').toBe(12);
      const page = await home(ADMIN, dashboardId, theme, width);
      try {
        const got: Record<string, Drawn> = {};
        const want: Record<string, Drawn> = {};
        const named: Record<string, boolean> = {};
        for (const w of widgets) {
          const key = w.title ?? w.id;
          want[key] = await wanted(w);
          await tileOf(page, w).scrollIntoViewIfNeeded().catch(() => undefined);
          const drawn = await settledDrawn(page, w, want[key]);
          got[key] = { ...drawn, names: [] };
          if (w.title === 'Calls by source') named['Billboard in the source donut'] = drawn.names.includes('Billboard');
          if (w.breakdowns[0] === 'userId') named[`Sam in ${w.title}`] = drawn.names.includes(samName);
        }
        await page.screenshot({ path: join(shotDir(), `widgets-${theme}-${size}.png`), fullPage: true }).catch(() => undefined);
        expect(Object.values(want).every((d) => d.total !== '—' && d.total !== '0' && (d.total !== null || d.values.length > 0)), `guard: ${JSON.stringify(want)}`).toBe(true);
        expect(want['Average talk time']?.total, 'guard: average talk time reads as a duration').toBe('1.4 min');
        expect(got).toEqual(want);
        expect(named).toEqual({ 'Billboard in the source donut': true, [`Sam in Top team members by calls`]: true, [`Sam in Top team members by talk time`]: true });
        const overflow = await page.evaluate(() => {
          const d = (globalThis as unknown as { document: { documentElement: { scrollWidth: number; clientWidth: number } } }).document.documentElement;
          return d.scrollWidth - d.clientWidth;
        });
        expect(overflow, 'the page does not scroll sideways').toBeLessThanOrEqual(1);
      } finally {
        await page.context().close().catch(() => undefined);
      }
    }, 240_000);
  }

  it('regression: a Role with every right but Phone view is offered no call widget in the library', async () => {
    await asRole(h, 'Kim', { rights: rightsBut('phone') }, async () => {
      const own = ok<{ id: string }>(await rest(h, 'Kim', 'Acme').call('dashboards.create', { name: `Kim's dashboard ${tag()}` }), "Kim's own dashboard").id;
      const page = await home('Kim', own);
      try {
        const groups = await library(page);
        await page.screenshot({ path: join(shotDir(), 'library-no-phone.png'), fullPage: false }).catch(() => undefined);
        expect({
          guard: groups.some((g) => g.heading === 'Contacts'),
          callsGroup: groups.some((g) => g.heading === 'Calls'),
          callPresets: groups.flatMap((g) => g.presets).filter((p) => p.id.startsWith('preset-calls-') || /\bcall/i.test(p.title)).map((p) => p.title),
        }).toEqual({ guard: true, callsGroup: false, callPresets: [] });
      } finally {
        await page.context().close().catch(() => undefined);
      }
    });
  }, 180_000);

  it('a Role with every right but Phone view adds no call widget: through the tools each is refused, and whatever the library offers it, clicking it adds nothing', async () => {
    await asRole(h, 'Kim', { rights: rightsBut('phone') }, async () => {
      const kim = rest(h, 'Kim', 'Acme');
      const own = ok<{ id: string; version: number }>(await kim.call('dashboards.create', { name: `Kim's calls ${tag()}` }), "Kim's own dashboard");
      const refused: Record<string, string> = {};
      for (const w of CALL_WIDGETS) {
        const out = await kim.call('dashboards.widgets.add', { dashboardId: own.id, version: own.version, widget: { type: w.type, metric: w.metric, title: w.title, ...(w.breakdowns.length ? { breakdowns: [...w.breakdowns] } : {}), layout: { x: 0, y: 0, w: 4, h: 3 } } });
        refused[w.title] = code(out);
      }
      expect(refused).toEqual(Object.fromEntries(CALL_WIDGETS.map((w) => [w.title, 'forbidden'])));
      const page = await home('Kim', own.id);
      try {
        const offered = (await library(page)).flatMap((g) => g.presets).filter((p) => p.id.startsWith('preset-calls-'));
        const answers: string[] = [];
        for (const preset of offered) {
          if (!(await page.getByTestId('widget-dialog').isVisible())) await library(page);
          const added = page.waitForResponse((r) => r.url().includes('/api/dashboards/widgets/add'), { timeout: 30_000 });
          await page.getByTestId(preset.id).click({ timeout: 30_000 });
          answers.push(`${preset.title}: ${(await added).status()}`);
        }
        await page.screenshot({ path: join(shotDir(), 'add-no-phone.png'), fullPage: false }).catch(() => undefined);
        const saved = ok<{ dashboard: { widgets: Widget[] } }>(await kim.call('dashboards.get', { id: own.id }), "Kim's dashboard as saved").dashboard.widgets;
        expect({ added: saved.length, refusedOnTheWeb: answers.filter((a) => !a.endsWith(': 403')) }).toEqual({ added: 0, refusedOnTheWeb: [] });
      } finally {
        await page.context().close().catch(() => undefined);
      }
    });
  }, 240_000);

  it("on the Admin's dashboard of call widgets shared with it, a Role with every right but Phone view sees no call figure; with Phone view it sees them", async () => {
    expect(widgets.length, 'guard: the twelve widgets were added').toBe(12);
    const kimId = h.world.user('Kim').id;
    ok(await admin().call('dashboards.share', { id: dashboardId, shares: [{ userId: kimId, access: 'view' }] }), 'sharing the dashboard with Kim');
    await asRole(h, 'Kim', { rights: rightsBut(null) }, async () => {
      const page = await home('Kim', dashboardId);
      try {
        const calls = widgets.find((w) => w.title === 'Calls');
        if (!calls) throw new Error('no Calls widget');
        expect((await settledDrawn(page, calls, await wanted(calls))).total, 'guard: with Phone, Kim sees the calls').toBe('4');
      } finally {
        await page.context().close().catch(() => undefined);
      }
    });
    await asRole(h, 'Kim', { rights: rightsBut('phone') }, async () => {
      const kim = rest(h, 'Kim', 'Acme');
      const opened = await kim.call('dashboards.get', { id: dashboardId });
      const figures = opened.ok ? (opened.data as { figures: Figure[] }).figures : [];
      expect({ code: code(opened), withFigure: figures.filter((f) => f.result !== null).length }).toMatchObject({ withFigure: 0 });
      const page = await home('Kim', dashboardId);
      try {
        await page.waitForLoadState('networkidle', { timeout: 30_000 }).catch(() => undefined);
        await sleep(1_000);
        await page.screenshot({ path: join(shotDir(), 'shared-no-phone.png'), fullPage: true }).catch(() => undefined);
        const shown = await page.evaluate(() => {
          const doc = (globalThis as unknown as { document: { querySelectorAll(q: string): ArrayLike<{ innerText: string }>; querySelector(q: string): { innerText: string } | null } }).document;
          const count = (q: string) => Array.from(doc.querySelectorAll(q)).filter((e) => /\d/.test(e.innerText)).length;
          return {
            figures: count('[data-testid="kpi-value"]') + count('[data-testid="trend-total"]'),
            charts: doc.querySelectorAll('[data-testid="leaderboard"], [data-testid="breakdown-bars"], [data-testid="donut-chart"], [data-testid="stacked-bars"], [data-testid="series-chart"]').length,
            grid: doc.querySelector('[data-testid="dashboard-grid"]')?.innerText ?? '',
          };
        });
        expect({ figures: shown.figures, charts: shown.charts, names: [samName, 'Billboard'].filter((n) => shown.grid.includes(n)) }).toEqual({ figures: 0, charts: 0, names: [] });
      } finally {
        await page.context().close().catch(() => undefined);
      }
    });
  }, 240_000);

  it("regression: a dashboard with a Calls tile beside a New Contacts tile, shared with a Role without Phone view, shows it New Contacts and says the Calls tile cannot show its figure", async () => {
    const kimId = h.world.user('Kim').id;
    const mixed = ok<{ id: string; widgets: Widget[] }>(
      await admin().call('dashboards.create', {
        name: `Front desk overview ${tag()}`,
        widgets: [
          { type: 'number', metric: 'contacts.new', title: 'New Contacts', layout: { x: 0, y: 0, w: 4, h: 3 } },
          { type: 'number', metric: 'calls.count', title: 'Calls', layout: { x: 4, y: 0, w: 4, h: 3 } },
        ],
      }),
      'a dashboard of New Contacts and Calls',
    );
    ok(await admin().call('dashboards.share', { id: mixed.id, shares: [{ userId: kimId, access: 'view' }] }), 'sharing it with Kim');
    const contactsWidget = mixed.widgets.find((w) => w.metric === 'contacts.new');
    const callsWidget = mixed.widgets.find((w) => w.metric === 'calls.count');
    if (!contactsWidget || !callsWidget) throw new Error('the dashboard lacks a widget');
    const newContacts = ok<Result>(await admin().call('metrics.query', { metric: 'contacts.new', period: PERIOD }), 'new Contacts').total.value;
    await asRole(h, 'Kim', { rights: rightsBut('phone') }, async () => {
      const opened = await rest(h, 'Kim', 'Acme').call('dashboards.get', { id: mixed.id, period: PERIOD });
      const figures = opened.ok ? (opened.data as { figures: Figure[] }).figures : [];
      const page = await home('Kim', mixed.id);
      try {
        await page.waitForLoadState('networkidle', { timeout: 30_000 }).catch(() => undefined);
        const contactsTile = await tileOf(page, contactsWidget).innerText({ timeout: 15_000 }).catch(() => '');
        const callsTile = await tileOf(page, callsWidget).innerText({ timeout: 15_000 }).catch(() => '');
        await page.screenshot({ path: join(shotDir(), 'mixed-no-phone.png'), fullPage: true }).catch(() => undefined);
        expect({
          answered: code(opened),
          contacts: figures.find((f) => f.widgetId === contactsWidget.id)?.result?.total.value ?? null,
          calls: figures.find((f) => f.widgetId === callsWidget.id)?.result ?? null,
          contactsTile: contactsTile.includes(written(newContacts, 'count')),
          callsTileSays: /Can't show this figure/.test(callsTile),
        }).toEqual({ answered: 'ok', contacts: newContacts, calls: null, contactsTile: true, callsTileSays: true });
      } finally {
        await page.context().close().catch(() => undefined);
      }
    });
  }, 180_000);
});
