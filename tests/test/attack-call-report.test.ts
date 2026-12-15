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
const DAY = 86_400_000;
const admin = (): Driver => rest(h, ADMIN, 'Acme');
const sam = (): Driver => rest(h, 'Sam', 'Acme');
const sleep = (ms: number) => new Promise((r) => setTimeout(r, ms));

interface Figure {
  value: number | null;
}
interface Result {
  total: Figure & { byCurrency: unknown[] };
  unit: 'count' | 'money' | 'ratio' | 'seconds';
  rows: { key: Record<string, string | null>; value: number | null }[];
}

function rightsBut(without: string | null): Record<string, readonly RoleAction[]> {
  const modules = [...new Set(h.registry.tools.map((t) => t.permission?.module).filter((m): m is string => typeof m === 'string'))];
  return Object.fromEntries(modules.filter((m) => m !== without).map((m) => [m, ROLE_ACTIONS]));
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
  const dir = join(logs, newest, 'call-report');
  mkdirSync(dir, { recursive: true });
  return dir;
}

const days = { from: new Date(Date.now() - 2 * DAY).toISOString().slice(0, 10), to: new Date(Date.now() + 2 * DAY).toISOString().slice(0, 10) };

function written(value: number | null, unit: Result['unit']): string {
  if (value === null) return '—';
  if (unit === 'ratio') return new Intl.NumberFormat('en-US', { style: 'percent', maximumFractionDigits: 1 }).format(value);
  if (unit === 'seconds')
    return value >= 3600
      ? new Intl.NumberFormat('en-US', { style: 'unit', unit: 'hour', maximumFractionDigits: 1 }).format(value / 3600)
      : new Intl.NumberFormat('en-US', { style: 'unit', unit: 'minute', maximumFractionDigits: 1 }).format(value / 60);
  return new Intl.NumberFormat('en-US').format(value);
}

const TILES = [
  { id: 'calls', metric: 'calls.count', status: null, direction: true },
  { id: 'answered', metric: 'calls.count', status: ['answered'], direction: true },
  { id: 'missed', metric: 'calls.count', status: ['missed'], direction: true },
  { id: 'voicemail', metric: 'calls.count', status: ['voicemail'], direction: true },
  { id: 'busy-failed', metric: 'calls.count', status: ['busy', 'failed'], direction: true },
  { id: 'answer-rate', metric: 'calls.answer-rate', status: null, direction: false },
  { id: 'first-time', metric: 'calls.first-time-callers', status: null, direction: false },
  { id: 'talk-time', metric: 'calls.talk-seconds', status: null, direction: true },
] as const;

type Direction = 'inbound' | 'outbound' | undefined;

async function figure(d: Driver, metric: string, parts: { direction?: Direction; number?: string | undefined; status?: readonly string[] | null; breakdowns?: string[] } = {}): Promise<Result> {
  const all: Record<string, unknown>[] = [];
  if (parts.direction) all.push({ field: 'direction', op: 'is', value: parts.direction });
  if (parts.number) all.push({ field: 'numberId', op: 'is', value: parts.number });
  if (parts.status && parts.status.length === 1) all.push({ field: 'status', op: 'is', value: parts.status[0] });
  else if (parts.status) all.push({ any: parts.status.map((value) => ({ field: 'status', op: 'is', value })) });
  const filter = all.length === 0 ? undefined : all.length === 1 ? all[0] : { all };
  return ok<Result>(
    await d.call('metrics.query', { metric, period: { from: `${days.from}T00:00:00.000Z`, to: `${new Date(Date.parse(`${days.to}T00:00:00Z`) + DAY).toISOString()}` }, timeZone: 'UTC', ...(filter ? { filter } : {}), ...(parts.breakdowns ? { breakdowns: parts.breakdowns } : {}) }),
    `${metric} ${JSON.stringify(parts)}`,
  );
}

async function expectedTiles(direction: Direction, number: string | undefined): Promise<Record<string, string>> {
  const out: Record<string, string> = {};
  for (const tile of TILES) {
    const result = await figure(admin(), tile.metric, { ...(tile.direction ? { direction } : {}), number, status: tile.status });
    out[tile.id] = written(result.total.value, result.unit);
  }
  return out;
}

async function shownTiles(page: BrowserPage): Promise<Record<string, string>> {
  const out: Record<string, string> = {};
  for (const tile of TILES) out[tile.id] = ((await page.getByTestId(`call-report-${tile.id}`).getByTestId('kpi-value').innerText({ timeout: 30_000 })) ?? '').trim();
  return out;
}

async function settledTiles(page: BrowserPage, want: Record<string, string>): Promise<Record<string, string>> {
  let last = await shownTiles(page);
  for (let i = 0; i < 60 && JSON.stringify(last) !== JSON.stringify(want); i++) {
    await sleep(250);
    last = await shownTiles(page);
  }
  return last;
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

async function report(who: string, theme: 'light' | 'dark', width: number, extra: Record<string, string> = {}): Promise<BrowserPage> {
  const page = await browser.page({ as: who, subAccount: 'Acme' });
  await page.setViewportSize({ width, height: width < 600 ? 844 : 900 });
  await page.addInitScript({ content: `localStorage.setItem('madops.preferences', JSON.stringify({ theme: ${JSON.stringify(theme)} }))` });
  const query = new URLSearchParams({ view: 'calls', from: days.from, to: days.to, ...extra });
  await page.goto(`${browser.path('Acme', 'reporting')}?${query.toString()}`);
  await page.waitForFunction((t) => (globalThis as unknown as { document: { documentElement: { classList: { contains(c: string): boolean } } } }).document.documentElement.classList.contains(t), theme, { timeout: 30_000 });
  await page.getByTestId('call-report').waitFor({ state: 'visible', timeout: 30_000 });
  return page;
}

async function choose(page: BrowserPage, testId: string, option: string): Promise<void> {
  await page.getByTestId(testId).click();
  await page.getByRole('option', { name: option, exact: true }).click();
}

describe('Reporting › Call report', () => {
  let front = '';
  let sales = '';

  beforeAll(async () => {
    const samId = h.world.user('Sam').id;
    const routing = { ring: { kind: 'user', userId: samId }, unanswered: { kind: 'voicemail' } };
    const number = async (name: string) => {
      const bought = ok<{ id: string; number: string }>(await admin().call('phone-numbers.buy', { number: fresh(), name, emergencyAddress: ADDRESS }), `Acme's Admin buying ${name}`);
      ok(await admin().call('phone-numbers.update', { id: bought.id, routing }), `${name} rings Sam, then voicemail`);
      return bought;
    };
    const frontDesk = await number('Front desk');
    const salesLine = await number('Sales line');
    front = frontDesk.id;
    sales = salesLine.id;
    const person = async (firstName: string, lastName: string, phone: string) => {
      ok(await admin().call('contacts.create', { firstName, lastName, phone, email: `${firstName}.${lastName}@baysidedental.example`.toLowerCase() }), `adding ${firstName}`);
      return phone;
    };
    const grace = await person('Grace', 'Okafor', '+12025550131');
    const malik = await person('Malik', 'Johnson', '+12025550132');
    const hana = await person('Hana', 'Sato', '+12025550133');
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
    const out = async (to: string, from: string) => {
      const mark = voice.calls.length;
      const placed = ok<{ status: string }>(await sam().call('calls.start', { to, channelAccountId: from }), `Sam calling ${to}`);
      const carried = voice.calls.slice(mark).find((c) => c.direction === 'outbound' && !c.drop);
      if (!carried) throw new Error(`the carrier placed no call to ${to} (${placed.status})`);
      return carried.id;
    };
    const toMalik = await out(malik, salesLine.id);
    await voice.answer(toMalik);
    await voice.talk(toMalik, 45);
    await voice.hangup(toMalik);
    const toHana = await out(hana, frontDesk.id);
    await voice.noAnswer(toHana);
    await voice.hangup(toHana);
    for (let i = 0; i < 120; i++) {
      const all = await figure(admin(), 'calls.count');
      const talk = await figure(admin(), 'calls.talk-seconds');
      if (all.total.value === 5 && talk.total.value === 165) break;
      await sleep(250);
    }
  }, 5 * 60_000);

  it('guard: metrics.query counts the calls made, by direction, number and result', async () => {
    const count = async (parts: Parameters<typeof figure>[2]) => (await figure(admin(), 'calls.count', parts)).total.value;
    const talk = async (parts: Parameters<typeof figure>[2]) => (await figure(admin(), 'calls.talk-seconds', parts)).total.value;
    const byNumber = await figure(admin(), 'calls.count', { breakdowns: ['numberId'] });
    const onNumber = (id: string) => byNumber.rows.find((r) => r.key['numberId'] === id)?.value ?? 0;
    expect({
      all: await count({}),
      inbound: await count({ direction: 'inbound' }),
      outbound: await count({ direction: 'outbound' }),
      front: onNumber(front),
      sales: onNumber(sales),
      frontFiltered: await count({ number: front }),
      salesFiltered: await count({ number: sales }),
      frontInbound: await count({ direction: 'inbound', number: front }),
      answered: await count({ status: ['answered'] }),
      missed: await count({ status: ['missed'] }),
      voicemail: await count({ status: ['voicemail'] }),
      talk: await talk({}),
      talkInbound: await talk({ direction: 'inbound' }),
    }).toEqual({ all: 5, inbound: 3, outbound: 2, front: 3, sales: 2, frontFiltered: 3, salesFiltered: 2, frontInbound: 2, answered: 2, missed: 2, voicemail: 1, talk: 165, talkInbound: 120 });
  });

  for (const theme of ['light', 'dark'] as const) {
    for (const [size, width] of [
      ['desktop', 1440],
      ['phone', 390],
    ] as const) {
      it(`every tile shows what metrics.query answers, the Calls and number selectors change the address and the figures, and the tables name Sam and each number (${theme}, ${size})`, async () => {
        const page = await report(ADMIN, theme, width);
        try {
          const all = await expectedTiles(undefined, undefined);
          expect(all['calls'], 'guard: all 5 calls').toBe('5');
          expect(await settledTiles(page, all), 'all calls, any number').toEqual(all);
          await page.getByTestId('call-report-chart-day').locator('svg').first().waitFor({ state: 'visible', timeout: 30_000 });
          await page.getByTestId('call-report-chart-status').locator('svg').first().waitFor({ state: 'visible', timeout: 30_000 });
          const staffRows = page.getByTestId('call-report-table-staff').getByTestId('call-report-row-staff');
          await staffRows.first().waitFor({ state: 'visible', timeout: 30_000 });
          const staff = await staffRows.evaluateAll((els) => els.map((el) => ((el as unknown as { innerText: string }).innerText ?? '').replace(/\s+/g, ' ').trim()));
          const byUser = await figure(admin(), 'calls.count', { breakdowns: ['userId'] });
          const samCalls = byUser.rows.find((r) => r.key['userId'] === h.world.user('Sam').id)?.value ?? 0;
          expect(samCalls, "guard: Sam's three calls (one answered, two placed)").toBe(3);
          expect(staff.some((row) => row.startsWith('Sam') && row.includes(' 3 ')), `a row for Sam with his 3 calls (${JSON.stringify(staff)})`).toBe(true);
          const numberRows = await page
            .getByTestId('call-report-table-number')
            .getByTestId('call-report-row-number')
            .evaluateAll((els) => els.map((el) => ((el as unknown as { innerText: string }).innerText ?? '').replace(/\s+/g, ' ').trim()));
          expect(
            ['Front desk 3 ', 'Sales line 2 '].map((start) => numberRows.some((row) => `${row} `.startsWith(start))),
            `a row for each number by its name with its calls (${JSON.stringify(numberRows)})`,
          ).toEqual([true, true]);
          await page.screenshot({ path: join(shotDir(), `all-${theme}-${size}.png`), fullPage: true }).catch(() => undefined);
          const overflow = await page.evaluate(() => {
            const d = (globalThis as unknown as { document: { documentElement: { scrollWidth: number; clientWidth: number } } }).document.documentElement;
            return d.scrollWidth - d.clientWidth;
          });
          expect(overflow, 'the page does not scroll sideways').toBeLessThanOrEqual(1);
          expect(await lowContrast(page, '[data-testid="call-report"] [data-slot="kpi"] span, [data-testid="call-report"] h1, [data-testid="call-report"] h2, [data-testid="call-report"] td, [data-testid="call-report"] th'), 'text that does not read').toEqual([]);

          await choose(page, 'call-report-direction', 'Incoming');
          await page.waitForURL(/direction=inbound/, { timeout: 10_000 });
          const inbound = await expectedTiles('inbound', undefined);
          expect(inbound['calls'], 'guard: 3 incoming calls').toBe('3');
          expect(await settledTiles(page, inbound), 'incoming calls').toEqual(inbound);

          await choose(page, 'call-report-number', 'Front desk');
          await page.waitForURL(new RegExp(`number=${front}`), { timeout: 10_000 });
          const frontInbound = await expectedTiles('inbound', front);
          expect(frontInbound['calls'], 'guard: 2 incoming calls to the front desk').toBe('2');
          expect(await settledTiles(page, frontInbound), 'incoming calls to the front desk').toEqual(frontInbound);
          await page.screenshot({ path: join(shotDir(), `front-inbound-${theme}-${size}.png`), fullPage: true }).catch(() => undefined);

          await choose(page, 'call-report-direction', 'All calls');
          const frontAll = await expectedTiles(undefined, front);
          expect(frontAll['calls'], 'guard: 3 calls on the front desk').toBe('3');
          expect(await settledTiles(page, frontAll), 'every call on the front desk').toEqual(frontAll);
          expect(page.url(), 'All calls leaves the direction out of the address').not.toMatch(/direction=/);

          await choose(page, 'call-report-number', 'Any number');
          expect(await settledTiles(page, all), 'all calls again').toEqual(all);
          expect(page.url(), 'Any number leaves the number out of the address').not.toMatch(/number=/);

          await choose(page, 'call-report-direction', 'Outgoing');
          await page.waitForURL(/direction=outbound/, { timeout: 10_000 });
          const outbound = await expectedTiles('outbound', undefined);
          expect(outbound['calls'], 'guard: 2 outgoing calls').toBe('2');
          expect(await settledTiles(page, outbound), 'outgoing calls').toEqual(outbound);
          const numberHead = (await page.getByTestId('call-report-table-number').locator('thead').innerText()).replace(/\s+/g, ' ');
          expect(['Answer rate', 'First-time callers'].filter((w) => numberHead.includes(w)), 'the tables drop the incoming-only columns').toEqual([]);
        } finally {
          await page.context().close().catch(() => undefined);
        }
      }, 240_000);
    }
  }

  it('regression: choosing a number in the Call report reads its figures, where metrics.query refused any numberId filter on the call Metrics and the report showed "The call figures couldn\'t be read"', async () => {
    const page = await report(ADMIN, 'light', 1440);
    try {
      await settledTiles(page, await expectedTiles(undefined, undefined));
      await choose(page, 'call-report-number', 'Front desk');
      await page.waitForURL(new RegExp(`number=${front}`), { timeout: 10_000 });
      await page.waitForTimeout(2_000);
      await page.screenshot({ path: join(shotDir(), 'front-desk.png'), fullPage: true }).catch(() => undefined);
      const server = await figure(admin(), 'calls.count', { number: front }).then(
        (r) => r.total.value,
        (e: unknown) => String(e),
      );
      expect({
        server,
        error: await page.getByTestId('call-report-error').count(),
        calls: ((await page.getByTestId('call-report-calls').getByTestId('kpi-value').innerText({ timeout: 5_000 }).catch(() => '')) ?? '').trim(),
      }).toEqual({ server: 3, error: 0, calls: '3' });
    } finally {
      await page.context().close().catch(() => undefined);
    }
  }, 120_000);

  it('regression: with Outgoing chosen, the Answer rate and First-time callers tiles say "Incoming calls only" beside the incoming figures, which they showed unlabelled', async () => {
    const page = await report(ADMIN, 'light', 1440, { direction: 'outbound' });
    try {
      await settledTiles(page, await expectedTiles('outbound', undefined));
      const tile = async (id: string) => ({
        text: (await page.getByTestId(`call-report-${id}`).innerText()).replace(/\s+/g, ' ').trim(),
        value: ((await page.getByTestId(`call-report-${id}`).getByTestId('kpi-value').innerText()) ?? '').trim(),
      });
      await page.getByTestId('call-report-figures').screenshot({ path: join(shotDir(), 'outgoing-tiles.png') }).catch(() => undefined);
      const labelled = (t: { text: string; value: string }) => t.text.includes('Incoming calls only') || t.value === '—';
      const rate = await tile('answer-rate');
      const first = await tile('first-time');
      expect({ rate: labelled(rate), first: labelled(first) }, `the tiles read "${rate.text}" and "${first.text}"`).toEqual({ rate: true, first: true });
    } finally {
      await page.context().close().catch(() => undefined);
    }
  }, 120_000);

  it("all six call Metrics take Acme's own number as a filter, and refuse Birch's number and an id that names none as not found in this Sub-account", async () => {
    const birch = ok<{ id: string }>(await rest(h, 'Birch Admin', 'Birch').call('phone-numbers.buy', { number: fresh(), name: 'Birch front desk', emergencyAddress: ADDRESS }), "Birch's Admin buying a number");
    const metrics = ['calls.count', 'calls.answered', 'calls.answer-rate', 'calls.talk-seconds', 'calls.first-time-callers', 'calls.average-talk-seconds'];
    const asked = async (metric: string, numberId: string) => {
      const out = await admin().call('metrics.query', { metric, period: { from: `${days.from}T00:00:00.000Z`, to: new Date(Date.parse(`${days.to}T00:00:00Z`) + DAY).toISOString() }, timeZone: 'UTC', filter: { field: 'numberId', op: 'is', value: numberId } });
      return out.ok ? 'ok' : `${out.error.code}${/not found in this Sub-account/.test(out.error.message) ? ' (not found)' : `: ${out.error.message}`}`;
    };
    const missing = '01a2069a-0000-7000-8000-000000000001';
    const seen: Record<string, string[]> = {};
    for (const metric of metrics) seen[metric] = [await asked(metric, front), await asked(metric, birch.id), await asked(metric, missing)];
    expect(seen).toEqual(Object.fromEntries(metrics.map((m) => [m, ['ok', 'invalid_input (not found)', 'invalid_input (not found)']])));
    expect((await figure(admin(), 'calls.answered', { number: front })).total.value, 'the front desk answered 1 call (Grace)').toBe(1);
  }, 120_000);

  it('a Role with every right but Phone view is refused: the report says so and draws no figure, and the server refuses it the call Metrics and the numbers; with Phone too, it shows them', async () => {
    await asRole(h, 'Kim', { rights: rightsBut(null) }, async () => {
      const page = await report('Kim', 'light', 1440);
      try {
        expect(((await page.getByTestId('call-report-calls').getByTestId('kpi-value').innerText({ timeout: 30_000 })) ?? '').trim(), 'guard: with Phone, the calls show').toBe('5');
      } finally {
        await page.context().close().catch(() => undefined);
      }
    });
    await asRole(h, 'Kim', { rights: rightsBut('phone') }, async () => {
      const kim = rest(h, 'Kim', 'Acme');
      expect({
        calls: code(await kim.call('metrics.query', { metric: 'calls.count', period: { preset: 'last-30-days' } })),
        talk: code(await kim.call('metrics.query', { metric: 'calls.talk-seconds', period: { preset: 'last-30-days' } })),
        rate: code(await kim.call('metrics.query', { metric: 'calls.answer-rate', period: { preset: 'last-30-days' } })),
        numbers: code(await kim.call('phone-numbers.list', {})),
      }).toEqual({ calls: 'forbidden', talk: 'forbidden', rate: 'forbidden', numbers: 'forbidden' });
      const page = await report('Kim', 'light', 1440);
      try {
        await page.getByTestId('call-report-error').waitFor({ state: 'visible', timeout: 30_000 });
        await page.waitForTimeout(1_000);
        await page.screenshot({ path: join(shotDir(), 'no-phone.png'), fullPage: true }).catch(() => undefined);
        expect({
          error: (await page.getByTestId('call-report-error').innerText()).includes("The call figures couldn't be read."),
          figures: await page.getByTestId('call-report').getByTestId('kpi-value').count(),
          rows: await page.locator('[data-testid^="call-report-row-"]').count(),
          numbers: (await page.getByTestId('call-report').innerText()).includes('Front desk'),
        }).toEqual({ error: true, figures: 0, rows: 0, numbers: false });
      } finally {
        await page.context().close().catch(() => undefined);
      }
    });
  }, 240_000);
});
