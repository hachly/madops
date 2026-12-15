// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { mkdirSync, readdirSync, statSync } from 'node:fs';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import { acceptanceTemplate } from '../src/acceptance/index.ts';
import type { BrowserPage, HarnessBrowser } from '../src/browser.ts';
import { boot, type Driver, type Harness } from '../src/index.ts';
import { ok, rest } from './attack-records.ts';

let h: Harness;
let browser: HarnessBrowser;
beforeAll(async () => {
  h = await boot({ template: await acceptanceTemplate(), engine: true });
  browser = await h.browser();
}, 10 * 60_000);
afterAll(async () => {
  await h?.close();
});

const ADMIN = 'Acme Admin';
const DAY = 86_400_000;
const UNIT = 1_000_000;
const admin = (): Driver => rest(h, ADMIN, 'Acme');
const tag = () => `${Date.now().toString(36)}${Math.random().toString(36).slice(2, 6)}`;
const sleep = (ms: number) => new Promise((r) => setTimeout(r, ms));

type Model = 'first' | 'latest';
interface Result {
  total: { value: number | null; byCurrency: { amountMicros: number; currency: string }[] };
  rows: { key: Record<string, string | null>; value: number | null; byCurrency: { amountMicros: number; currency: string }[] }[];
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
  const dir = join(logs, newest, 'attribution-report');
  mkdirSync(dir, { recursive: true });
  return dir;
}

const days = { from: new Date(Date.now() - 2 * DAY).toISOString().slice(0, 10), to: new Date(Date.now() + 2 * DAY).toISOString().slice(0, 10) };
const period = { from: `${days.from}T00:00:00.000Z`, to: new Date(Date.parse(`${days.to}T00:00:00Z`) + DAY).toISOString() };
const today = new Date().toISOString().slice(0, 10);

const amount = (row: { value: number | null; byCurrency: { amountMicros: number }[] }) => row.value ?? row.byCurrency.reduce((sum, m) => sum + m.amountMicros, 0);

async function bySource(metric: string, model: Model): Promise<Record<string, number>> {
  const result = ok<Result>(await admin().call('metrics.query', { metric, period, timeZone: 'UTC', breakdowns: ['source'], model }), `${metric} by ${model} source`);
  return Object.fromEntries(result.rows.map((r) => [r.key['source'] ?? '(none)', amount(r)]));
}

interface Reading {
  contactsFirst: Record<string, number>;
  contactsLatest: Record<string, number>;
  revenueFirst: Record<string, number>;
  revenueLatest: Record<string, number>;
}

async function reading(): Promise<Reading> {
  return {
    contactsFirst: await bySource('contacts.new', 'first'),
    contactsLatest: await bySource('contacts.new', 'latest'),
    revenueFirst: await bySource('opportunities.won-revenue', 'first'),
    revenueLatest: await bySource('opportunities.won-revenue', 'latest'),
  };
}

function moved(before: Record<string, number>, after: Record<string, number>): Record<string, number> {
  const out: Record<string, number> = {};
  for (const source of new Set([...Object.keys(before), ...Object.keys(after)])) {
    const change = (after[source] ?? 0) - (before[source] ?? 0);
    if (change !== 0) out[source] = change;
  }
  return out;
}

const EXPECTED = {
  contactsFirst: { referral: 3, google: 1 },
  contactsLatest: { referral: 1, google: 2, email: 1 },
  revenueFirst: { referral: 6_500 * UNIT, google: 950 * UNIT },
  revenueLatest: { referral: 500 * UNIT, google: 5_150 * UNIT, email: 1_800 * UNIT },
};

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

async function shownTable(page: BrowserPage): Promise<Record<string, { contacts: number | null; revenue: number | null }>> {
  const rows = await page
    .getByTestId('attribution-report-table-source')
    .getByTestId('attribution-report-row-source')
    .evaluateAll((els) => els.map((el) => Array.from((el as unknown as { querySelectorAll(s: string): ArrayLike<{ innerText: string }> }).querySelectorAll('td')).map((td) => td.innerText.trim())));
  const num = (text: string | undefined) => (text === undefined || text === '—' || text === '' ? null : Number(text.replace(/[^0-9.]/g, '')));
  return Object.fromEntries(rows.map(([label, contacts, revenue]) => [label ?? '', { contacts: num(contacts), revenue: num(revenue) === null ? null : Math.round((num(revenue) ?? 0) * UNIT) }]));
}

async function settledRows(page: BrowserPage, want: Record<string, { contacts: number | null; revenue: number | null }>): Promise<Record<string, { contacts: number | null; revenue: number | null }>> {
  const pick = (all: Awaited<ReturnType<typeof shownTable>>) => Object.fromEntries(Object.keys(want).map((s) => [s, all[s] ?? null]));
  let last = pick(await shownTable(page).catch(() => ({})));
  for (let i = 0; i < 80 && JSON.stringify(last) !== JSON.stringify(want); i++) {
    await sleep(250);
    last = pick(await shownTable(page).catch(() => ({})));
  }
  return last as Record<string, { contacts: number | null; revenue: number | null }>;
}

async function wantedRows(model: Model): Promise<Record<string, { contacts: number | null; revenue: number | null }>> {
  const contacts = await bySource('contacts.new', model);
  const revenue = await bySource('opportunities.won-revenue', model);
  return Object.fromEntries(['referral', 'google', 'email'].map((s) => [s, contacts[s] === undefined && revenue[s] === undefined ? null : { contacts: contacts[s] ?? null, revenue: revenue[s] ?? null }])) as Record<string, { contacts: number | null; revenue: number | null }>;
}

async function tiles(page: BrowserPage): Promise<Record<string, string>> {
  const out: Record<string, string> = {};
  for (const id of ['new-contacts', 'won-revenue', 'won', 'win-rate']) out[id] = ((await page.getByTestId(`attribution-report-${id}`).getByTestId('kpi-value').innerText({ timeout: 30_000 })) ?? '').trim();
  return out;
}

describe('Reporting › Attribution report', () => {
  let before: Reading;
  let after: Reading;
  const sameContacts: string[] = [];
  const oppSources: (string | null)[] = [];

  beforeAll(async () => {
    before = await reading();
    const t = tag();
    const form = ok<{ id: string }>(
      await admin().call('sites.forms.create', {
        name: `Book a consultation ${t}`,
        fields: [
          { key: 'name', label: 'Name', type: 'text', mapTo: 'contact.name' },
          { key: 'email', label: 'Email', type: 'email', mapTo: 'contact.email', required: true },
        ],
      }),
      'the consultation form',
    );
    ok(await admin().call('sites.forms.update', { id: form.id, publish: true }), 'publishing the form');
    const site = ok<{ id: string; pages: { id: string }[] }>(await admin().call('sites.projects.create', { type: 'website', name: `Bayside Dental ${t}` }), 'the site');
    const home = site.pages[0];
    if (!home) throw new Error('the site has no page');
    ok(
      await admin().call('sites.pages.update', { projectId: site.id, pageId: home.id, document: { format: 1, kind: 'web', body: [{ type: 'section', props: {}, children: [{ type: 'form', props: { formId: form.id } }] }] } }),
      'the home page with the form',
    );
    const live = ok<{ projects: { id: string; live: { url: string } | null }[] }>(await admin().call('sites.projects.publish', { id: site.id }), 'publishing the site').projects.find((p) => p.id === site.id)?.live;
    if (!live) throw new Error('the site has no live address');

    const pipeline = ok<{ id: string; stages: { id: string; name: string }[] }>(await admin().call('pipelines.create', { name: `Treatments ${t}`, stages: [{ name: 'Consultation' }, { name: 'Treatment plan' }] }), 'the pipeline');
    const stageId = pipeline.stages[0]?.id ?? '';
    const patient = async (firstName: string, lastName: string, source: string, units: number) => {
      const email = `${firstName}.${lastName}.${t}@baysidedental.example`.toLowerCase().normalize('NFD').replace(/[^\x20-\x7e]/g, '');
      const contact = ok<{ id: string }>(await admin().call('contacts.create', { firstName, lastName, email, source }), `adding ${firstName}`);
      const opp = ok<{ id: string; source?: string | null }>(await admin().call('opportunities.create', { name: `${firstName} ${lastName}: implants`, pipelineId: pipeline.id, stageId, contactId: contact.id, value: { amountMicros: units * UNIT } }), `${firstName}'s Opportunity`);
      oppSources.push(opp.source ?? null);
      ok(await admin().call('opportunities.status.set', { id: opp.id, status: 'won', closedOn: today }), `${firstName}'s Opportunity won`);
      return { id: contact.id, email, firstName, lastName };
    };
    const marisol = await patient('Marisol', 'Vega', 'referral', 4_200);
    const tomas = await patient('Tomás', 'Herrera', 'referral', 1_800);
    await patient('Ken', 'Watanabe', 'referral', 500);
    await patient('Aisha', 'Bello', 'google', 950);
    await sleep(65_000);
    const comesBack = async (who: typeof marisol, address: string, query: string) => {
      const url = new URL(live.url);
      url.search = query;
      const visitor = h.visitor({ address, country: 'US', region: 'California', city: 'San Diego', userAgent: 'Mozilla/5.0 (iPhone; CPU iPhone OS 18_0 like Mac OS X) Safari/604.1', brand: 'Harbor Digital', subAccount: 'Acme' }).driver;
      const device = ok<{ visitorToken: string | null }>(await visitor.call('sites.visits.record', { url: url.href }), `${who.firstName} landing`).visitorToken;
      const sent = ok<{ submissionId: string | null }>(
        await visitor.call('sites.forms.submit', { formId: form.id, answers: { name: `${who.firstName} ${who.lastName}`, email: who.email }, pageUrl: url.href, ...(device ? { deviceToken: device } : {}) }),
        `${who.firstName} sending the form`,
      );
      const submission = sent.submissionId ? ok<{ contactId: string | null }>(await admin().call('sites.submissions.get', { id: sent.submissionId }), 'reading the submission') : { contactId: null };
      if (submission.contactId === who.id) sameContacts.push(who.firstName);
    };
    await comesBack(marisol, '68.101.12.40', 'utm_source=google&utm_medium=cpc&utm_campaign=implant-consult');
    await comesBack(tomas, '68.101.12.41', 'utm_source=newsletter&utm_medium=email&utm_campaign=november-checkup');
    for (let i = 0; i < 120; i++) {
      after = await reading();
      if (JSON.stringify({ a: moved(before.contactsLatest, after.contactsLatest), b: moved(before.revenueLatest, after.revenueLatest), c: moved(before.revenueFirst, after.revenueFirst) }) === JSON.stringify({ a: EXPECTED.contactsLatest, b: EXPECTED.revenueLatest, c: EXPECTED.revenueFirst })) break;
      await sleep(250);
    }
  }, 5 * 60_000);

  it('guard: the forms reached the patients the practice added, no Opportunity names a source of its own, and metrics.query moved by exactly the first and the latest sources', () => {
    expect({ sameContacts, oppSources }).toEqual({ sameContacts: ['Marisol', 'Tomás'], oppSources: [null, null, null, null] });
    expect({
      contactsFirst: moved(before.contactsFirst, after.contactsFirst),
      contactsLatest: moved(before.contactsLatest, after.contactsLatest),
      revenueFirst: moved(before.revenueFirst, after.revenueFirst),
      revenueLatest: moved(before.revenueLatest, after.revenueLatest),
    }).toEqual(EXPECTED);
  });

  for (const theme of ['light', 'dark'] as const) {
    for (const [size, width] of [
      ['desktop', 1440],
      ['phone', 390],
    ] as const) {
      it(`by first source and then by latest, the table and charts show metrics.query's figures for each model, and the switch changes the address and the rows but not the tiles (${theme}, ${size})`, async () => {
        const page = await browser.page({ as: ADMIN, subAccount: 'Acme' });
        try {
          await page.setViewportSize({ width, height: width < 600 ? 844 : 900 });
          await page.addInitScript({ content: `localStorage.setItem('madops.preferences', JSON.stringify({ theme: ${JSON.stringify(theme)} }))` });
          await page.goto(`${browser.path('Acme', 'reporting')}?${new URLSearchParams({ view: 'attribution', from: days.from, to: days.to }).toString()}`);
          await page.waitForFunction((t) => (globalThis as unknown as { document: { documentElement: { classList: { contains(c: string): boolean } } } }).document.documentElement.classList.contains(t), theme, { timeout: 30_000 });
          const report = page.getByTestId('attribution-report');
          await report.waitFor({ state: 'visible', timeout: 30_000 });
          expect((await page.getByTestId('attribution-report-model').innerText()).trim(), 'the switch starts on the first source').toBe('First source');

          const first = await wantedRows('first');
          expect(first, 'guard: by first source').toEqual({ referral: { contacts: after.contactsFirst['referral'] ?? null, revenue: after.revenueFirst['referral'] ?? null }, google: { contacts: after.contactsFirst['google'] ?? null, revenue: after.revenueFirst['google'] ?? null }, email: first['email'] ?? null });
          expect(await settledRows(page, first), 'the table by first source').toEqual(first);
          const firstTiles = await tiles(page);
          await page.getByTestId('attribution-report-chart-new-contacts').locator('svg').first().waitFor({ state: 'visible', timeout: 30_000 });
          await page.getByTestId('attribution-report-chart-won-revenue').getByTestId('breakdown-bars').waitFor({ state: 'visible', timeout: 30_000 });
          expect(await page.getByTestId('attribution-report-chart-won-revenue').innerText(), 'the won revenue bars name referral by first source').toContain('referral');
          await page.screenshot({ path: join(shotDir(), `first-${theme}-${size}.png`), fullPage: true }).catch(() => undefined);
          const overflow = async () =>
            page.evaluate(() => {
              const d = (globalThis as unknown as { document: { documentElement: { scrollWidth: number; clientWidth: number } } }).document.documentElement;
              return d.scrollWidth - d.clientWidth;
            });
          expect(await overflow(), 'the page does not scroll sideways').toBeLessThanOrEqual(1);
          expect(await lowContrast(page, '[data-testid="attribution-report"] [data-slot="kpi"] span, [data-testid="attribution-report"] h1, [data-testid="attribution-report"] h2, [data-testid="attribution-report"] td, [data-testid="attribution-report"] th'), 'text that does not read').toEqual([]);

          await page.getByTestId('attribution-report-model').click();
          await page.getByRole('option', { name: 'Latest source', exact: true }).click();
          await page.waitForURL(/model=latest/, { timeout: 10_000 });
          const latest = await wantedRows('latest');
          expect(latest, 'guard: by latest source').toEqual({
            referral: { contacts: after.contactsLatest['referral'] ?? null, revenue: after.revenueLatest['referral'] ?? null },
            google: { contacts: after.contactsLatest['google'] ?? null, revenue: after.revenueLatest['google'] ?? null },
            email: { contacts: after.contactsLatest['email'] ?? null, revenue: after.revenueLatest['email'] ?? null },
          });
          const shown = await settledRows(page, latest);
          expect(shown, 'the table by latest source').toEqual(latest);
          expect(shown, 'and it differs from the first source').not.toEqual(first);
          expect(await tiles(page), 'the tiles do not follow the model').toEqual(firstTiles);
          const bars = page.getByTestId('attribution-report-chart-won-revenue');
          for (let i = 0; i < 40 && !(await bars.innerText()).includes('email'); i++) await sleep(250);
          expect(await bars.innerText(), 'the won revenue bars name email by latest source').toContain('email');
          await page.screenshot({ path: join(shotDir(), `latest-${theme}-${size}.png`), fullPage: true }).catch(() => undefined);
          expect(await overflow(), 'the page does not scroll sideways by latest source').toBeLessThanOrEqual(1);
          expect(await lowContrast(page, '[data-testid="attribution-report"] td, [data-testid="attribution-report"] th'), 'text that does not read by latest source').toEqual([]);

          await page.getByTestId('attribution-report-model').click();
          await page.getByRole('option', { name: 'First source', exact: true }).click();
          expect(await settledRows(page, first), 'the table by first source again').toEqual(first);
          expect(page.url()).not.toMatch(/model=/);
        } finally {
          await page.context().close().catch(() => undefined);
        }
      }, 240_000);
    }
  }
});
