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
import { allDay } from './attack-calendars.ts';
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
const LEE = 'Acme User';
const DAY = 86_400_000;
const UNIT = 1_000_000;
const admin = (): Driver => rest(h, ADMIN, 'Acme');
const sleep = (ms: number) => new Promise((r) => setTimeout(r, ms));

type Unit = 'count' | 'money' | 'ratio' | 'seconds';
interface Result {
  unit: Unit;
  rows: { key: Record<string, string | null>; value: number | null; byCurrency: { amountMicros: number; currency: string }[] }[];
}

const COLUMNS = [
  { id: 'calls', heading: 'Calls', metric: 'calls.count', by: 'userId', status: null },
  { id: 'answered', heading: 'Answered', metric: 'calls.count', by: 'userId', status: 'answered' },
  { id: 'talk-time', heading: 'Talk time', metric: 'calls.talk-seconds', by: 'userId', status: null },
  { id: 'appointments', heading: 'Appointments', metric: 'calendars.bookings', by: 'userId', status: null },
  { id: 'showed', heading: 'Showed', metric: 'calendars.bookings', by: 'userId', status: 'showed' },
  { id: 'show-rate', heading: 'Show rate', metric: 'calendars.show-rate', by: 'userId', status: null },
  { id: 'new-contacts', heading: 'New Contacts owned', metric: 'contacts.new', by: 'ownerId', status: null },
  { id: 'won', heading: 'Won Opportunities', metric: 'opportunities.won', by: 'ownerId', status: null },
  { id: 'won-revenue', heading: 'Won revenue', metric: 'opportunities.won-revenue', by: 'ownerId', status: null },
] as const;
const CALL_COLUMNS = ['Calls', 'Answered', 'Talk time'];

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
  const dir = join(logs, newest, 'staff-report');
  mkdirSync(dir, { recursive: true });
  return dir;
}

const days = { from: new Date(Date.now() - 2 * DAY).toISOString().slice(0, 10), to: new Date(Date.now() + 3 * DAY).toISOString().slice(0, 10) };
const period = { from: `${days.from}T00:00:00.000Z`, to: new Date(Date.parse(`${days.to}T00:00:00Z`) + DAY).toISOString() };
const tomorrow = new Date(Date.now() + DAY).toISOString().slice(0, 10);

function written(value: number | null, unit: Unit): string {
  if (value === null) return '—';
  if (unit === 'ratio') return new Intl.NumberFormat('en-US', { style: 'percent', maximumFractionDigits: 1 }).format(value);
  if (unit === 'seconds')
    return value >= 3600
      ? new Intl.NumberFormat('en-US', { style: 'unit', unit: 'hour', maximumFractionDigits: 1 }).format(value / 3600)
      : new Intl.NumberFormat('en-US', { style: 'unit', unit: 'minute', maximumFractionDigits: 1 }).format(value / 60);
  if (unit === 'money') return String(value / UNIT);
  return new Intl.NumberFormat('en-US').format(value);
}
const moneyText = (text: string) => (text === '—' ? '—' : String(Number(text.replace(/[^0-9.]/g, ''))));

async function breakdown(column: (typeof COLUMNS)[number], d: Driver = admin()): Promise<Result> {
  return ok<Result>(
    await d.call('metrics.query', { metric: column.metric, period, timeZone: 'UTC', breakdowns: [column.by], ...(column.status ? { filter: { field: 'status', op: 'is', value: column.status } } : {}) }),
    `${column.metric} by ${column.by}`,
  );
}

async function wantedRow(userId: string, columns: readonly (typeof COLUMNS)[number][] = COLUMNS): Promise<Record<string, string>> {
  const out: Record<string, string> = {};
  for (const column of columns) {
    const result = await breakdown(column);
    const row = result.rows.find((r) => (r.key[column.by] ?? null) === userId);
    const value = row ? (row.value ?? (row.byCurrency.length ? row.byCurrency.reduce((s, m) => s + m.amountMicros, 0) : null)) : null;
    out[column.heading] = row ? written(value, result.unit) : '—';
  }
  return out;
}

async function shownTable(page: BrowserPage): Promise<{ headings: string[]; rows: Record<string, Record<string, string>> }> {
  const table = page.getByTestId('staff-report-table');
  const headings = (await table.locator('thead th').allInnerTexts()).map((x) => x.trim());
  const rows = await table.getByTestId('staff-report-row').evaluateAll((els) => els.map((el) => Array.from((el as unknown as { querySelectorAll(s: string): ArrayLike<{ innerText: string }> }).querySelectorAll('td')).map((td) => td.innerText.trim())));
  const out: Record<string, Record<string, string>> = {};
  for (const cells of rows) {
    const name = cells[0] ?? '';
    out[name] = Object.fromEntries(headings.slice(1).map((heading, i) => [heading, heading === 'Won revenue' ? moneyText(cells[i + 1] ?? '') : (cells[i + 1] ?? '')]));
  }
  return { headings, rows: out };
}

async function settledRow(page: BrowserPage, name: string, want: Record<string, string>): Promise<Record<string, string> | null> {
  let last: Record<string, string> | null = null;
  for (let i = 0; i < 80; i++) {
    const empty: Record<string, Record<string, string>> = {};
    const table = await shownTable(page).catch(() => ({ headings: [], rows: empty }));
    last = Object.entries(table.rows).find(([label]) => label.startsWith(name))?.[1] ?? null;
    if (JSON.stringify(last) === JSON.stringify(want)) return last;
    await sleep(250);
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

async function report(who: string, theme: 'light' | 'dark', width: number): Promise<BrowserPage> {
  const page = await browser.page({ as: who, subAccount: 'Acme' });
  await page.setViewportSize({ width, height: width < 600 ? 844 : 900 });
  await page.addInitScript({ content: `localStorage.setItem('madops.preferences', JSON.stringify({ theme: ${JSON.stringify(theme)} }))` });
  await page.goto(`${browser.path('Acme', 'reporting')}?${new URLSearchParams({ view: 'staff', from: days.from, to: days.to }).toString()}`);
  await page.waitForFunction((t) => (globalThis as unknown as { document: { documentElement: { classList: { contains(c: string): boolean } } } }).document.documentElement.classList.contains(t), theme, { timeout: 30_000 });
  await page.getByTestId('staff-report').waitFor({ state: 'visible', timeout: 30_000 });
  await page.getByTestId('staff-report-row').first().waitFor({ state: 'visible', timeout: 30_000 });
  return page;
}

describe('Reporting › Staff report', () => {
  const samId = () => h.world.user('Sam').id;
  const leeId = () => h.world.user(LEE).id;
  const samName = () => h.world.user('Sam').name;
  const leeName = () => h.world.user(LEE).name;

  beforeAll(async () => {
    const front = ok<{ id: string; number: string }>(await admin().call('phone-numbers.buy', { number: fresh(), name: 'Front desk', emergencyAddress: ADDRESS }), "Acme's Admin buying the front desk number");
    ok(await admin().call('phone-numbers.update', { id: front.id, routing: { ring: { kind: 'user', userId: samId() }, unanswered: { kind: 'voicemail' } } }), 'the front desk rings Sam, then voicemail');
    const people: Record<string, string> = {};
    for (const [firstName, lastName, phone, owner] of [
      ['Grace', 'Okafor', '+12025550151', samId()],
      ['Malik', 'Johnson', '+12025550152', samId()],
      ['Hana', 'Sato', '+12025550153', leeId()],
    ] as const) {
      people[firstName] = ok<{ id: string }>(await admin().call('contacts.create', { firstName, lastName, phone, ownerId: owner, email: `${firstName}.${lastName}@baysidedental.example`.toLowerCase() }), `adding ${firstName}`).id;
    }
    const voice = h.fakes.voice;
    const grace = await voice.ring({ from: '+12025550151', to: front.number });
    const [kept] = await callsFor(h, grace.externalId);
    if (!kept) throw new Error("Grace's call was not kept");
    ok(await rest(h, 'Sam', 'Acme').call('calls.answer', { id: kept.id }), 'Sam answers Grace');
    await voice.talk(grace.externalId, 120);
    await voice.hangup(grace.externalId);
    const malik = await voice.ring({ from: '+12025550152', to: front.number });
    await voice.hangup(malik.externalId);
    const out = async (who: string, to: string, seconds: number | null) => {
      const mark = voice.calls.length;
      ok(await rest(h, who, 'Acme').call('calls.start', { to, channelAccountId: front.id }), `${who} calling ${to}`);
      const carried = voice.calls.slice(mark).find((c) => c.direction === 'outbound' && !c.drop);
      if (!carried) throw new Error(`the carrier placed no call to ${to}`);
      if (seconds === null) await voice.noAnswer(carried.id);
      else {
        await voice.answer(carried.id);
        await voice.talk(carried.id, seconds);
      }
      await voice.hangup(carried.id);
    };
    await out('Sam', '+12025550152', 45);
    await out(LEE, '+12025550153', 30);
    await out(LEE, '+12025550151', null);
    const calendarOf = async (who: string, userId: string, name: string) => {
      ok(await admin().call('calendars.schedules.set', { userId, hours: allDay('UTC') }), `${who}'s hours`);
      return ok<{ id: string }>(
        await admin().call('calendars.create', { name, timeZone: 'UTC', durationMinutes: 30, slotIntervalMinutes: 30, noticeMinutes: 0, windowDays: 30, assignment: { mode: 'one', userIds: [userId], bookerPicks: false } }),
        `${who}'s calendar`,
      ).id;
    };
    const hygiene = await calendarOf('Sam', samId(), 'Hygiene visits');
    const whitening = await calendarOf(LEE, leeId(), 'Whitening consults');
    const book = async (calendarId: string, contactId: string, time: string) =>
      ok<{ id: string }>(await admin().call('calendars.bookings.create', { calendarId, contactId, start: `${tomorrow}T${time}:00.000Z` }), `booking at ${time}`).id;
    const graceVisit = await book(hygiene, people['Grace'] ?? '', '10:00');
    await book(hygiene, people['Hana'] ?? '', '11:00');
    await book(whitening, people['Malik'] ?? '', '10:00');
    ok(await admin().call('calendars.bookings.update', { id: graceVisit, status: 'showed' }), 'Grace showed');
    const pipeline = ok<{ id: string; stages: { id: string }[] }>(await admin().call('pipelines.create', { name: 'Treatment plans', stages: [{ name: 'Consultation' }, { name: 'Plan sent' }] }), 'the pipeline');
    const today = new Date().toISOString().slice(0, 10);
    for (const [contact, owner, units] of [
      ['Grace', samId(), 2_400],
      ['Hana', leeId(), 1_150],
    ] as const) {
      const opp = ok<{ id: string }>(
        await admin().call('opportunities.create', { name: `${contact}: treatment plan`, pipelineId: pipeline.id, stageId: pipeline.stages[0]?.id ?? '', contactId: people[contact] ?? '', ownerId: owner, value: { amountMicros: units * UNIT } }),
        `${contact}'s treatment plan`,
      );
      ok(await admin().call('opportunities.status.set', { id: opp.id, status: 'won', closedOn: today }), `${contact}'s plan won`);
    }
    for (let i = 0; i < 120; i++) {
      const calls = await breakdown(COLUMNS[0]);
      const visits = await breakdown(COLUMNS[4]);
      const sam = calls.rows.find((r) => r.key['userId'] === samId())?.value;
      const lee = calls.rows.find((r) => r.key['userId'] === leeId())?.value;
      const showed = visits.rows.find((r) => r.key['userId'] === samId())?.value;
      const won = await breakdown(COLUMNS[8]);
      const samWon = won.rows.find((r) => r.key['ownerId'] === samId());
      if (sam === 2 && lee === 2 && showed === 1 && samWon) break;
      await sleep(250);
    }
  }, 5 * 60_000);

  it("guard: metrics.query counts each team member's calls, appointments, Contacts and wins as they were made", async () => {
    const calls = COLUMNS.filter((c) => c.id !== 'show-rate');
    const sam = await wantedRow(samId(), calls);
    const lee = await wantedRow(leeId(), calls);
    const talk = (s: number) => new Intl.NumberFormat('en-US', { style: 'unit', unit: 'minute', maximumFractionDigits: 1 }).format(s / 60);
    expect({ sam, lee }).toEqual({
      sam: { Calls: '2', Answered: '2', 'Talk time': talk(165), Appointments: '2', Showed: '1', 'New Contacts owned': '2', 'Won Opportunities': '1', 'Won revenue': '2400' },
      lee: { Calls: '2', Answered: '1', 'Talk time': talk(30), Appointments: '1', Showed: '—', 'New Contacts owned': '1', 'Won Opportunities': '1', 'Won revenue': '1150' },
    });
  });

  for (const theme of ['light', 'dark'] as const) {
    for (const [size, width] of [
      ['desktop', 1440],
      ['phone', 390],
    ] as const) {
      it(`each team member's row shows what metrics.query answers for them in every column, with both charts (${theme}, ${size})`, async () => {
        const page = await report(ADMIN, theme, width);
        try {
          const sam = await wantedRow(samId());
          const lee = await wantedRow(leeId());
          expect(await settledRow(page, samName(), sam), `${samName()}'s row`).toEqual(sam);
          expect(await settledRow(page, leeName(), lee), `${leeName()}'s row`).toEqual(lee);
          const { headings } = await shownTable(page);
          expect(headings, 'every column, none left out').toEqual(['Team member', ...COLUMNS.map((c) => c.heading)]);
          expect(await page.getByTestId('staff-report-left-out').count(), 'no column is said to be left out').toBe(0);
          for (const chart of ['won-revenue', 'appointments']) {
            const card = page.getByTestId(`staff-report-chart-${chart}`);
            await card.getByTestId('breakdown-bars').waitFor({ state: 'visible', timeout: 30_000 });
            const drawn = await card.innerText();
            expect([drawn.includes(samName()), drawn.includes(leeName()), await card.getByTestId('chart-empty').count()], `the ${chart} bars`).toEqual([true, true, 0]);
          }
          await page.screenshot({ path: join(shotDir(), `admin-${theme}-${size}.png`), fullPage: true }).catch(() => undefined);
          const overflow = await page.evaluate(() => {
            const d = (globalThis as unknown as { document: { documentElement: { scrollWidth: number; clientWidth: number } } }).document.documentElement;
            return d.scrollWidth - d.clientWidth;
          });
          expect(overflow, 'the page does not scroll sideways').toBeLessThanOrEqual(1);
          expect(await lowContrast(page, '[data-testid="staff-report"] h1, [data-testid="staff-report"] h2, [data-testid="staff-report"] td, [data-testid="staff-report"] th'), 'text that does not read').toEqual([]);
        } finally {
          await page.context().close().catch(() => undefined);
        }
      }, 240_000);
    }
  }

  it('a Role with every right but Phone view gets no call columns and is told exactly which are left out, the rest still filled; with Phone too, it gets them all', async () => {
    await asRole(h, 'Kim', { rights: rightsBut(null) }, async () => {
      const page = await report('Kim', 'light', 1440);
      try {
        expect((await shownTable(page)).headings, 'guard: with Phone, every column').toEqual(['Team member', ...COLUMNS.map((c) => c.heading)]);
      } finally {
        await page.context().close().catch(() => undefined);
      }
    });
    await asRole(h, 'Kim', { rights: rightsBut('phone') }, async () => {
      const kim = rest(h, 'Kim', 'Acme');
      expect({
        calls: code(await kim.call('metrics.query', { metric: 'calls.count', period, timeZone: 'UTC', breakdowns: ['userId'] })),
        talk: code(await kim.call('metrics.query', { metric: 'calls.talk-seconds', period, timeZone: 'UTC', breakdowns: ['userId'] })),
      }).toEqual({ calls: 'forbidden', talk: 'forbidden' });
      for (const theme of ['light', 'dark'] as const) {
        const page = await report('Kim', theme, 1440);
        try {
          const rest_ = COLUMNS.filter((c) => !CALL_COLUMNS.includes(c.heading));
          const sam = await wantedRow(samId(), rest_);
          expect(await settledRow(page, samName(), sam), `${samName()}'s row without the call columns`).toEqual(sam);
          const { headings } = await shownTable(page);
          const notice = (await page.getByTestId('staff-report-left-out').innerText({ timeout: 10_000 })).trim();
          await page.screenshot({ path: join(shotDir(), `no-phone-${theme}.png`), fullPage: true }).catch(() => undefined);
          expect({ headings, notice }).toEqual({ headings: ['Team member', ...rest_.map((c) => c.heading)], notice: "Left out, as your Role can't view them: Calls, Answered, Talk time." });
        } finally {
          await page.context().close().catch(() => undefined);
        }
      }
    });
  }, 240_000);
});
