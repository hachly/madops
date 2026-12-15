// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { mkdirSync, readdirSync, statSync } from 'node:fs';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import type { BrowserPage, HarnessBrowser } from '../src/browser.ts';
import type { Driver, Harness } from '../src/index.ts';
import { OWNER, bootReporting, facts, ok, rest } from './attack-reporting.ts';
import { randomUUID } from 'node:crypto';

let h: Harness;
let browser: HarnessBrowser;

const ZONE = 'America/New_York';
const ADMIN = 'Acme Admin';
const SOURCE = 'Billboard on I-95';
const DAY = 86_400_000;
const admin = (): Driver => rest(h, ADMIN, 'Acme');
const sleep = (ms: number) => new Promise((r) => setTimeout(r, ms));
const filter = { field: 'source', op: 'is', value: SOURCE };

const PRESET_NAMES = ['Today', 'Yesterday', 'This week', 'Last week', 'This month', 'Last month', 'Last 7 days', 'Last 30 days', 'Last 90 days', 'This year', 'Last 12 months'];
const COMPARE_NAMES = ['vs previous period', 'vs same period last year'];

interface Figure {
  value: number | null;
  byCurrency: { amountMicros: number; currency: string }[];
}
interface Result {
  period: { from: string; to: string };
  total: Figure;
  previous: { compare: string; period: { from: string; to: string }; total: Figure } | null;
}

function todayInZone(): string {
  const parts = Object.fromEntries(new Intl.DateTimeFormat('en-US', { timeZone: ZONE, year: 'numeric', month: '2-digit', day: '2-digit' }).formatToParts(new Date()).map((p) => [p.type, p.value]));
  return `${parts['year']}-${parts['month']}-${parts['day']}`;
}

const noonOn = (date: string) => `${date}T17:00:00.000Z`;

function shiftDays(date: string, days: number): string {
  return new Date(Date.parse(`${date}T00:00:00Z`) + days * DAY).toISOString().slice(0, 10);
}

function rang(startedAt: string): { type: string; data: Record<string, unknown>; factId: string } {
  const id = randomUUID();
  return { type: 'calls.ended', data: { callId: id, startedAt, direction: 'inbound', status: 'answered', source: SOURCE, talkSeconds: 120 }, factId: id };
}

async function query(input: Record<string, unknown>): Promise<Result> {
  return ok<Result>(await admin().call('metrics.query', input), `metrics.query ${JSON.stringify(input)}`);
}

const amountOf = (f: Figure) => f.value ?? f.byCurrency.reduce((sum, m) => sum + m.amountMicros, 0);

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
  const dir = join(logs, newest, 'reporting-yoy');
  mkdirSync(dir, { recursive: true });
  return dir;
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

interface Opened {
  page: BrowserPage;
  asked: { metric: string; period: { from: string; to: string } | { preset: string }; compare: string | null }[];
}

async function open(theme: 'light' | 'dark', width: number, path: string, query: Record<string, string>): Promise<Opened> {
  const page = await browser.page({ as: ADMIN, subAccount: 'Acme' });
  const asked: Opened['asked'] = [];
  page.on('request', (r) => {
    const url = new URL(r.url());
    if (!url.pathname.endsWith('/api/metrics/query')) return;
    const period = url.searchParams.get('period');
    if (period) asked.push({ metric: url.searchParams.get('metric') ?? '', period: JSON.parse(period) as Opened['asked'][number]['period'], compare: url.searchParams.get('compare') });
  });
  await page.setViewportSize({ width, height: width < 600 ? 844 : 900 });
  await page.addInitScript({ content: `localStorage.setItem('madops.preferences', JSON.stringify({ theme: ${JSON.stringify(theme)} }))` });
  await page.goto(`${browser.path('Acme', path)}?${new URLSearchParams(query).toString()}`);
  await page.waitForFunction((t) => (globalThis as unknown as { document: { documentElement: { classList: { contains(c: string): boolean } } } }).document.documentElement.classList.contains(t), theme, { timeout: 30_000 });
  return { page, asked };
}

async function options(page: BrowserPage, trigger: ReturnType<BrowserPage['getByTestId']>): Promise<string[]> {
  await trigger.click();
  const list = page.getByRole('option');
  await list.first().waitFor({ state: 'visible', timeout: 10_000 });
  const names = (await list.allInnerTexts()).map((s) => s.trim());
  await page.keyboard.press('Escape');
  await list.first().waitFor({ state: 'hidden', timeout: 10_000 }).catch(() => undefined);
  return names;
}

async function choose(page: BrowserPage, trigger: ReturnType<BrowserPage['getByTestId']>, option: string): Promise<void> {
  await trigger.click();
  await page.getByRole('option', { name: option, exact: true }).click();
}

async function tileReads(tile: ReturnType<BrowserPage['getByTestId']>, want: { value: string; vs: string }): Promise<{ value: string; vs: string }> {
  const read = async () => {
    const value = ((await tile.getByTestId('kpi-value').innerText({ timeout: 2_000 }).catch(() => '')) || '').trim();
    const text = ((await tile.innerText({ timeout: 2_000 }).catch(() => '')) || '').replace(/\s+/g, ' ');
    const vs = /vs .*?(?:a year ago|the period before)/.exec(text)?.[0] ?? text;
    return { value, vs };
  };
  let last = await read();
  for (let i = 0; i < 120 && JSON.stringify(last) !== JSON.stringify(want); i++) {
    await sleep(250);
    last = await read();
  }
  return last;
}

function countTile(r: Result): { value: string; vs: string } {
  const n = (f: Figure) => (f.value ?? 0).toLocaleString('en-US');
  if (!r.previous) throw new Error('no comparison');
  return { value: n(r.total), vs: `vs ${n(r.previous.total)} ${r.previous.compare === 'previous-year' ? 'a year ago' : 'the period before'}` };
}

const today = todayInZone();
const year = Number(today.slice(0, 4));
const firstOfMonth = `${today.slice(0, 7)}-01`;
const sameMonthLastYear = `${year - 1}${firstOfMonth.slice(4)}`;
let dashboardId = '';
let tiles: { calls: string; revenue: string; line: string } = { calls: '', revenue: '', line: '' };

beforeAll(async () => {
  ({ h } = await bootReporting());
  browser = await h.browser();
  ok(await rest(h, OWNER, 'Acme').call('settings.general.set', { key: 'general.time-zone', value: ZONE }), 'Acme on New York time');
  await facts(h, [
    ...[0, 0, 0].map(() => rang(noonOn(firstOfMonth))),
    ...[0, 0].map(() => rang(noonOn(shiftDays(firstOfMonth, -10)))),
    ...[0, 0, 0, 0].map(() => rang(noonOn(`${year}-01-02`))),
    ...[0, 0, 0, 0, 0].map(() => rang(noonOn(sameMonthLastYear))),
    rang(noonOn(`${year - 1}-01-02`)),
  ]);
  const pipeline = ok<{ id: string; stages: { id: string }[] }>(await admin().call('pipelines.create', { name: `Implants ${randomUUID().slice(0, 6)}`, stages: [{ name: 'Consultation' }, { name: 'Treatment plan' }] }), 'the pipeline');
  const stageId = pipeline.stages[0]?.id ?? '';
  for (const [firstName, lastName, units, closedOn] of [
    ['Marisol', 'Vega', 4_200, today],
    ['Ken', 'Watanabe', 1_800, `${year - 1}${today.slice(4, 7)}-02`],
  ] as const) {
    const contact = ok<{ id: string }>(await admin().call('contacts.create', { firstName, lastName, email: `${firstName}.${lastName}.${randomUUID().slice(0, 6)}@baysidedental.example`.toLowerCase() }), `adding ${firstName}`);
    const opp = ok<{ id: string }>(await admin().call('opportunities.create', { name: `${firstName} ${lastName}: implants`, pipelineId: pipeline.id, stageId, contactId: contact.id, value: { amountMicros: units * 1_000_000 } }), `${firstName}'s Opportunity`);
    ok(await admin().call('opportunities.status.set', { id: opp.id, status: 'won', closedOn }), `${firstName}'s Opportunity won on ${closedOn}`);
  }
  const board = ok<{ id: string; widgets: { id: string }[] }>(
    await admin().call('dashboards.create', {
      name: 'Front desk',
      widgets: [
        { type: 'number', title: 'Billboard calls', metric: 'calls.count', compare: true, filter, layout: { x: 0, y: 0, w: 4, h: 3 } },
        { type: 'number', title: 'Won revenue', metric: 'opportunities.won-revenue', compare: true, layout: { x: 4, y: 0, w: 4, h: 3 } },
        { type: 'line', title: 'Billboard calls by day', metric: 'calls.count', compare: true, filter, layout: { x: 0, y: 3, w: 12, h: 4 } },
      ],
    }),
    'the dashboard',
  );
  dashboardId = board.id;
  tiles = { calls: board.widgets[0]?.id ?? '', revenue: board.widgets[1]?.id ?? '', line: board.widgets[2]?.id ?? '' };
  const closedLastYear = { from: `${year - 1}${today.slice(4, 7)}-01T00:00:00.000Z`, to: `${year - 1}${today.slice(4, 7)}-04T00:00:00.000Z` };
  for (let i = 0; i < 120; i++) {
    const now = await query({ metric: 'opportunities.won-revenue', period: { preset: 'today' } });
    const then = await query({ metric: 'opportunities.won-revenue', period: closedLastYear });
    if (amountOf(now.total) >= 4_200_000_000 && amountOf(then.total) >= 1_800_000_000) break;
    await sleep(250);
  }
}, 10 * 60_000);
afterAll(async () => {
  await h?.close();
});

describe('Reporting › the period picker with the same period last year', () => {
  it('guard: the billboard reads differently against the period before and against a year earlier, and last year holds the won Opportunity', async () => {
    const before = await query({ metric: 'calls.count', period: { preset: 'this-month' }, compare: 'previous-period', filter });
    const lastYear = await query({ metric: 'calls.count', period: { preset: 'this-month' }, compare: 'previous-year', filter });
    const revenue = await query({ metric: 'opportunities.won-revenue', period: { preset: 'this-year' }, compare: 'previous-year' });
    expect({ month: before.total.value, before: before.previous?.total.value, lastYear: lastYear.previous?.total.value }).toEqual({ month: 3, before: 2, lastYear: 5 });
    expect(amountOf(revenue.previous?.total ?? { value: 0, byCurrency: [] })).toBeGreaterThanOrEqual(1_800_000_000);
  });

  for (const theme of ['light', 'dark'] as const) {
    for (const [size, width] of [
      ['desktop', 1440],
      ['phone', 390],
    ] as const) {
      it(`Home: a dashboard and an address saved before compare with the period before; the picker offers the year presets and the same period last year, each kept in the address and read as metrics.query answers it (${theme}, ${size})`, async () => {
        const { page } = await open(theme, width, 'home', { dashboard: dashboardId, period: 'this-month' });
        try {
          const calls = page.getByTestId(`widget-${tiles.calls}`);
          await calls.waitFor({ state: 'visible', timeout: 30_000 });
          const period = page.getByTestId('report-period');
          const compare = page.getByTestId('report-compare-to');
          const asBefore = await query({ metric: 'calls.count', period: { preset: 'this-month' }, compare: 'previous-period', filter, interval: 'day' });
          expect(await tileReads(calls, countTile(asBefore)), 'this month against the period before').toEqual(countTile(asBefore));
          expect((await compare.innerText()).trim(), 'the comparison starts on the period before').toBe('vs previous period');
          expect(await options(page, period), 'the presets offered').toEqual([...PRESET_NAMES, 'Custom range']);
          expect(await options(page, compare), 'what to compare with').toEqual(COMPARE_NAMES);

          await choose(page, compare, 'vs same period last year');
          await page.waitForURL(/compare=previous-year/, { timeout: 10_000 });
          const month = await query({ metric: 'calls.count', period: { preset: 'this-month' }, compare: 'previous-year', filter, interval: 'day' });
          expect(await tileReads(calls, countTile(month)), 'this month against a year earlier').toEqual(countTile(month));

          for (const [name, preset] of [
            ['Last 12 months', 'last-12-months'],
            ['This year', 'this-year'],
          ] as const) {
            await choose(page, period, name);
            await page.waitForURL(new RegExp(`period=${preset}`), { timeout: 10_000 });
            expect(page.url(), `${name} keeps the comparison`).toMatch(/compare=previous-year/);
            const want = countTile(await query({ metric: 'calls.count', period: { preset }, compare: 'previous-year', filter, interval: 'week' }));
            expect(await tileReads(calls, want), `${name} against a year earlier`).toEqual(want);
            const revenue = await query({ metric: 'opportunities.won-revenue', period: { preset }, compare: 'previous-year' });
            const revenueText = ((await page.getByTestId(`widget-${tiles.revenue}`).innerText()) || '').replace(/\s+/g, ' ');
            expect(revenueText, `${name}: won revenue says it compares with a year ago`).toMatch(/vs .+ a year ago/);
            const shownBefore = Number((/vs (.+?) a year ago/.exec(revenueText)?.[1] ?? '').replace(/[^0-9.]/g, ''));
            expect(Math.round(shownBefore * 1_000_000), `${name}: won revenue a year ago`).toBe(amountOf(revenue.previous?.total ?? { value: null, byCurrency: [] }));
            expect((await period.innerText()).trim()).toBe(name);
          }
          await page.getByTestId(`widget-${tiles.line}`).locator('svg').first().waitFor({ state: 'visible', timeout: 30_000 });
          await page.screenshot({ path: join(shotDir(), `home-${theme}-${size}.png`), fullPage: true }).catch(() => undefined);
          expect(await overflow(page), 'the page does not scroll sideways').toBeLessThanOrEqual(1);
          expect(await lowContrast(page, '[data-testid="report-period"], [data-testid="report-compare-to"], [data-slot="kpi"] span'), 'text that does not read').toEqual([]);

          await choose(page, compare, 'vs previous period');
          const year_ = countTile(await query({ metric: 'calls.count', period: { preset: 'this-year' }, compare: 'previous-period', filter, interval: 'week' }));
          expect(await tileReads(calls, year_), 'this year against the period before').toEqual(year_);
          expect(page.url()).not.toMatch(/compare=previous-year/);
        } finally {
          await page.context().close().catch(() => undefined);
        }
      }, 240_000);

      it(`the Attribution and Appointment reports: an address naming a year preset and the same period last year shows both, asks for the span metrics.query resolves, and reads its figures against a year earlier (${theme}, ${size})`, async () => {
        for (const [view, preset, name, testId] of [
          ['attribution', 'this-year', 'This year', 'attribution-report'],
          ['appointments', 'last-12-months', 'Last 12 months', 'appointment-report'],
        ] as const) {
          const { page, asked } = await open(theme, width, 'reporting', { view, period: preset, compare: 'previous-year' });
          try {
            await page.getByTestId(testId).waitFor({ state: 'visible', timeout: 30_000 });
            const picker = page.getByTestId(`${testId}-period`);
            expect((await picker.getByTestId('report-period').innerText()).trim(), `${view}: the period`).toBe(name);
            expect((await picker.getByTestId('report-compare-to').innerText()).trim(), `${view}: the comparison`).toBe('vs same period last year');
            expect(await options(page, picker.getByTestId('report-period')), `${view}: the presets offered`).toEqual([...PRESET_NAMES, 'Custom range']);
            expect(await options(page, picker.getByTestId('report-compare-to')), `${view}: what to compare with`).toEqual(COMPARE_NAMES);
            const metric = view === 'attribution' ? 'opportunities.won-revenue' : 'calendars.bookings';
            const resolved = await query({ metric: 'contacts.new', period: { preset } });
            const tileId = view === 'attribution' ? 'attribution-report-won-revenue' : 'appointment-report-booked';
            const tile = page.getByTestId(tileId);
            await tile.getByTestId('kpi-value').waitFor({ state: 'visible', timeout: 30_000 });
            const want = { from: Date.parse(resolved.period.from), to: Date.parse(resolved.period.to) };
            const spanOf = (a: Opened['asked'][number]) => ('from' in a.period ? { from: Date.parse(a.period.from), to: Date.parse(a.period.to) } : a.period);
            const lastAsked = () => {
              const last = new Map<string, Opened['asked'][number]>();
              for (const a of asked) if (a.compare === 'previous-year') last.set(a.metric, a);
              return [...last.values()];
            };
            for (let i = 0; i < 120 && !(lastAsked().length > 0 && lastAsked().every((a) => JSON.stringify(spanOf(a)) === JSON.stringify(want))); i++) await sleep(250);
            expect(lastAsked().length, `${view}: its tiles ask metrics.query against a year earlier`).toBeGreaterThan(0);
            for (const a of lastAsked()) expect(spanOf(a), `${view}: ${a.metric}'s span is the preset's in Acme's zone`).toEqual(want);
            const text = async () => ((await tile.innerText()) || '').replace(/\s+/g, ' ');
            if (view === 'attribution') {
              const r = await query({ metric, period: resolved.period, compare: 'previous-year' });
              const before = amountOf(r.previous?.total ?? { value: null, byCurrency: [] });
              const shown = async () => Math.round(Number((/vs (.+?) a year ago/.exec(await text())?.[1] ?? '').replace(/[^0-9.]/g, '')) * 1_000_000);
              for (let i = 0; i < 120 && (await shown()) !== before; i++) await sleep(250);
              expect(await shown(), 'won revenue a year ago').toBe(before);
            }
            expect(await text(), `${view}: the tile compares with a year ago`).toMatch(/vs .+ a year ago/);
            await page.screenshot({ path: join(shotDir(), `${view}-${theme}-${size}.png`), fullPage: true }).catch(() => undefined);
            expect(await overflow(page), `${view}: the page does not scroll sideways`).toBeLessThanOrEqual(1);
            expect(await lowContrast(page, `[data-testid="${testId}-period"] button, [data-testid="${testId}"] [data-slot="kpi"] span`), `${view}: text that does not read`).toEqual([]);
          } finally {
            await page.context().close().catch(() => undefined);
          }
        }
      }, 240_000);

      it(`the Call and Staff reports offer This year and Last 12 months and draw each with no error (${theme}, ${size})`, async () => {
        for (const [view, testId] of [
          ['calls', 'call-report'],
          ['staff', 'staff-report'],
        ] as const) {
          const { page } = await open(theme, width, 'reporting', { view });
          try {
            await page.getByTestId(testId).waitFor({ state: 'visible', timeout: 30_000 });
            const period = page.getByTestId(`${testId}-period`).getByTestId('report-period');
            const offered = await options(page, period);
            expect(offered.filter((o) => o === 'This year' || o === 'Last 12 months'), `${view}: the year presets`).toEqual(['This year', 'Last 12 months']);
            for (const [name, preset] of [
              ['This year', 'this-year'],
              ['Last 12 months', 'last-12-months'],
            ] as const) {
              await choose(page, period, name);
              await page.waitForURL(new RegExp(`period=${preset}`), { timeout: 10_000 });
              if (view === 'calls') {
                const calls = page.getByTestId('call-report-calls');
                const r = await query({ metric: 'calls.count', period: { preset } });
                const want = (r.total.value ?? 0).toLocaleString('en-US');
                let shown = '';
                for (let i = 0; i < 120 && shown !== want; i++) {
                  shown = ((await calls.getByTestId('kpi-value').innerText({ timeout: 2_000 }).catch(() => '')) || '').trim();
                  if (shown !== want) await sleep(250);
                }
                expect(shown, `${view} ${name}: the Calls tile`).toBe(want);
              } else {
                await page.getByTestId('staff-report-table').waitFor({ state: 'visible', timeout: 30_000 });
              }
              expect(await page.getByTestId(`${testId}-error`).count(), `${view} ${name}: no error`).toBe(0);
            }
            await page.screenshot({ path: join(shotDir(), `${view}-${theme}-${size}.png`), fullPage: true }).catch(() => undefined);
            expect(await overflow(page), `${view}: the page does not scroll sideways`).toBeLessThanOrEqual(1);
          } finally {
            await page.context().close().catch(() => undefined);
          }
        }
      }, 240_000);
    }
  }
});
