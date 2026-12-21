// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { randomUUID } from 'node:crypto';
import { readFileSync } from 'node:fs';
import path from 'node:path';
import { workspaceRoot } from '@mados/db';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import { acceptanceTemplate } from '../src/acceptance/index.ts';
import { boot, type Driver, type Harness, type Outcome } from '../src/index.ts';
import type { BrowserPage } from '../src/browser.ts';
import { asRole } from './attack-records.ts';
import { connectNumber, textIn } from './attack-conversations.ts';
import { OLD_DASHBOARDS, choose, library } from './attack-template-library.ts';

const OWNER = 'Owner of Harbor';
const SAM = 'Sam';
const KIM = 'Kim';
const WAIT = 30_000;
const LIVE = ['upcoming-bookings', 'unread-conversations', 'my-tasks'] as const;
const VIEW = ['view'] as const;
const STAFF = ['view', 'create', 'edit', 'delete', 'export', 'send'] as const;

let h: Harness;
beforeAll(async () => {
  h = await boot({ template: await acceptanceTemplate() });
}, 10 * 60_000);
afterAll(async () => {
  await h?.close();
});

const rest = (who: string, subAccount: string | null = 'Acme'): Driver => h.as(who, { subAccount }).driver('rest');
const sub = (name: string): string => h.world.subAccount(name).id;
const userId = (who: string): string => h.world.user(who).id;
const tag = (): string => randomUUID().slice(0, 6);
const code = (outcome: Outcome): string => (outcome.ok ? 'ok' : outcome.error.code);
const why = (outcome: Outcome): string => (outcome.ok ? `ok ${JSON.stringify(outcome.data).slice(0, 300)}` : `${outcome.error.code}: ${outcome.error.message}`);

function ok<T = Record<string, unknown>>(outcome: Outcome, what: string): T {
  if (!outcome.ok) throw new Error(`${what}: ${JSON.stringify(outcome.error)}`);
  return outcome.data as T;
}

interface PageNode {
  id: string;
  getAttribute(name: string): string | null;
}
interface PageWindow {
  innerWidth: number;
  document: { querySelectorAll(selector: string): Iterable<PageNode> & { length: number }; body: { innerText: string }; documentElement: { scrollWidth: number } };
}

async function until<T>(check: () => Promise<T | null>, ms = 15_000): Promise<T | null> {
  const end = Date.now() + ms;
  for (;;) {
    const value = await check();
    if (value !== null) return value;
    if (Date.now() > end) return null;
    await new Promise((resolve) => setTimeout(resolve, 100));
  }
}

interface Layout {
  x: number;
  y: number;
  w: number;
  h: number;
}
interface Widget {
  id: string;
  type: string;
  title: string | null;
  metric: string | null;
  layout: Layout;
}
interface Dashboard {
  id: string;
  name: string;
  version: number;
  widgets: Widget[];
}
interface Figure {
  widgetId: string;
  state: string;
  result: unknown;
}

const number = (title: string, layout?: Layout) => ({ type: 'number', title, metric: 'contacts.new', ...(layout ? { layout } : {}) });
const live = (type: (typeof LIVE)[number], layout?: Layout) => ({ type, ...(layout ? { layout } : {}) });

async function made(who: string, name: string, widgets: unknown[], subAccount = 'Acme'): Promise<Dashboard> {
  return ok<Dashboard>(await rest(who, subAccount).call('dashboards.create', { name, widgets }), `${who} making the dashboard '${name}'`);
}

async function opened(who: string, id: string, subAccount = 'Acme'): Promise<{ dashboard: Dashboard; figures: Figure[] }> {
  return ok(await rest(who, subAccount).call('dashboards.get', { id }), `${who} opening the dashboard ${id}`);
}

const ids = (d: Dashboard) => d.widgets.map((w) => w.id);
const shape = (d: Dashboard) => d.widgets.map((w) => [w.type, w.title, w.metric, w.layout]);

interface Opened {
  page: BrowserPage;
  sent: string[];
  updates: { status: number; body: string }[];
  reporting: string[];
  trace: () => string;
}

async function page(who: string, subAccount: string, rest_ = 'home', query = ''): Promise<Opened> {
  const browser = await h.browser();
  const p = await browser.page({ as: who, subAccount });
  const api = `${browser.origin}/api/`;
  const sent: string[] = [];
  const updates: Opened['updates'] = [];
  const reporting: string[] = [];
  const open = new Map<unknown, string>();
  const lists: string[] = [];
  p.on('request', (r) => {
    if (!r.url().startsWith(api)) return;
    sent.push(`${r.method()} ${new URL(r.url()).pathname.replace(/^\/api\//, '').split('/').join('.')}`);
    open.set(r, `${r.method()} ${new URL(r.url()).pathname}${new URL(r.url()).search.slice(0, 120)}`);
  });
  p.on('requestfinished', (r) => void open.delete(r));
  p.on('requestfailed', (r) => {
    if (r.url().includes('/api/tasks/list')) lists.push(`failed ${r.failure()?.errorText ?? ''}`);
    open.delete(r);
  });
  p.on('response', (r) => {
    const tool = r.url().startsWith(api) ? new URL(r.url()).pathname.replace(/^\/api\//, '').split('/').join('.') : '';
    if (/^(dashboards|metrics)\./.test(tool)) reporting.push(`${r.status()} ${tool}`);
    if (tool === 'tasks.list') lists.push(`${r.status()} limit=${new URL(r.url()).searchParams.get('limit')}`);
    if (r.url().startsWith(`${api}dashboards/update`)) void r.text().then((body) => updates.push({ status: r.status(), body: body.slice(0, 300) }), () => updates.push({ status: r.status(), body: '' }));
  });
  await p.goto(`${browser.path(subAccount, rest_)}${query ? `?${query}` : ''}`);
  const trace = () => `tasks.list asked ${sent.filter((x) => x.endsWith(' tasks.list')).length} time(s), answered ${JSON.stringify(lists)}; still open: ${JSON.stringify([...open.values()])}`;
  return { page: p, sent, updates, reporting, trace };
}

const dashboardPage = (who: string, id: string, subAccount = 'Acme') => page(who, subAccount, 'home', `dashboard=${id}`);

function shows(locator: ReturnType<BrowserPage['locator']>, ms = WAIT): Promise<boolean> {
  return locator.waitFor({ state: 'visible', timeout: ms }).then(
    () => true,
    () => false,
  );
}

async function text(locator: ReturnType<BrowserPage['locator']>): Promise<string> {
  return ((await locator.innerText().catch(() => '')) || '').replace(/\s+/g, ' ');
}

function order(p: BrowserPage): Promise<string[]> {
  return p.getByTestId('arrangeable-widget').evaluateAll((els) => els.map((el) => (el as unknown as { getAttribute(n: string): string | null }).getAttribute('data-widget-id') ?? ''));
}

async function settled(sent: readonly string[], quiet = 1_500): Promise<void> {
  let count = -1;
  let since = Date.now();
  const end = Date.now() + 20_000;
  while (Date.now() < end) {
    if (sent.length !== count) {
      count = sent.length;
      since = Date.now();
    } else if (Date.now() - since >= quiet) return;
    await new Promise((resolve) => setTimeout(resolve, 100));
  }
}

async function savedWhen(who: string, id: string, want: (d: Dashboard) => boolean, subAccount = 'Acme'): Promise<Dashboard> {
  return (await until(async () => {
    const d = (await opened(who, id, subAccount)).dashboard;
    return want(d) ? d : null;
  })) ?? (await opened(who, id, subAccount)).dashboard;
}

const DAY = 86_400_000;

async function calendarIn(subAccount: string, who: string): Promise<string> {
  const d = rest(who, subAccount);
  const hours = { timeZone: 'UTC', weekly: (['mon', 'tue', 'wed', 'thu', 'fri', 'sat', 'sun'] as const).map((day) => ({ day, windows: [{ opens: '00:00', closes: '24:00' }] })), exceptions: [] };
  const room = ok<{ id: string }>(await d.call('calendars.resources.create', { name: `Room ${tag()}`, timeZone: 'UTC', hours }), `adding a Resource in ${subAccount}`).id;
  return ok<{ id: string }>(
    await d.call('calendars.create', { name: `Front desk ${tag()}`, timeZone: 'UTC', durationMinutes: 30, slotIntervalMinutes: 30, noticeMinutes: 0, windowDays: 1500, resources: { pick: 'all', resourceIds: [room] } }),
    `adding a Calendar in ${subAccount}`,
  ).id;
}

async function bookedContact(subAccount: string, who: string, firstName: string, phone?: string): Promise<string> {
  const d = rest(who, subAccount);
  const contactId = ok<{ id: string }>(await d.call('contacts.create', { firstName, lastName: 'Whitlow', email: `${firstName.toLowerCase()}-${tag()}@example.com`, ...(phone ? { phone } : {}) }), `adding ${firstName}`).id;
  const calendarId = await calendarIn(subAccount, who);
  const start = `${new Date(Date.now() + DAY).toISOString().slice(0, 10)}T10:00:00.000Z`;
  ok(await d.call('calendars.bookings.create', { calendarId, contactId, start }), `booking ${firstName} in ${subAccount}`);
  return contactId;
}

async function taskFor(subAccount: string, who: string, title: string): Promise<void> {
  ok(await rest(OWNER, subAccount).call('tasks.create', { title, assigneeIds: [userId(who)], dueAt: new Date(Date.now() + DAY).toISOString() }), `adding the Task '${title}'`);
}

let phones = 0;
const phone = () => `+1202555${String(1000 + (Date.now() % 8000) + ++phones).slice(-4)}`;

describe('The live lists through the tools', () => {
  it('dashboards.create and dashboards.widgets.add take them; dashboards.get answers them static with no figure', async () => {
    const d = await made(SAM, `Front desk ${tag()}`, [live('upcoming-bookings'), live('unread-conversations'), number('New')]);
    const added = ok<Dashboard>(await rest(SAM).call('dashboards.widgets.add', { dashboardId: d.id, version: d.version, widget: live('my-tasks') }), 'adding my-tasks');
    expect(added.widgets.map((w) => w.type)).toEqual(['upcoming-bookings', 'unread-conversations', 'number', 'my-tasks']);
    const { dashboard, figures } = await opened(SAM, d.id);
    const byId = new Map(figures.map((f) => [f.widgetId, f]));
    for (const w of dashboard.widgets.filter((x) => (LIVE as readonly string[]).includes(x.type))) {
      expect({ type: w.type, state: byId.get(w.id)?.state, result: byId.get(w.id)?.result ?? null, metric: w.metric }).toEqual({ type: w.type, state: 'static', result: null, metric: null });
    }
    const tile = dashboard.widgets.find((w) => w.type === 'number');
    expect(byId.get(tile?.id ?? '')?.state, 'the number tile beside them still has its figure').toBe('ok');
    expect(dashboard.widgets.map((w) => [w.type, w.layout.w, w.layout.h])).toEqual([
      ['upcoming-bookings', 4, 4],
      ['unread-conversations', 4, 4],
      ['number', 3, 3],
      ['my-tasks', 4, 4],
    ]);
  });

  it('a live list has no Records behind it, and is neither a figure nor a section of a report, a scheduled report, a template\'s report or an export', async () => {
    const d = await made(SAM, `Desk report ${tag()}`, [live('upcoming-bookings'), number('New contacts'), live('my-tasks'), { type: 'heading', title: 'Below' }, live('unread-conversations')]);
    const liveIds = d.widgets.filter((w) => (LIVE as readonly string[]).includes(w.type)).map((w) => w.id);

    const records = await rest(SAM).call('metrics.records', { dashboardId: d.id, widgetId: liveIds[0] });
    expect(code(records), `metrics.records on a live list: ${why(records)}`).toBe('invalid_input');

    const report = ok<{ id: string; sections: { kind: string; title: string | null; widget: { type: string } | null }[] }>(await rest(SAM).call('reports.create', { name: `From the desk ${tag()}`, dashboardId: d.id }), 'a report from the dashboard');
    expect(report.sections.map((s) => [s.kind, s.widget?.type ?? null])).toEqual([
      ['figure', 'number'],
      ['heading', null],
    ]);

    const schedule = ok<{ reportId: string }>(
      await rest(SAM).call('reports.schedules.create', { dashboardId: d.id, rule: { rule: 'FREQ=WEEKLY;BYDAY=MO', timeZone: 'UTC', startsOn: '2027-01-04', startsAt: '08:00' }, recipients: { userIds: [userId(SAM)], emails: [] } }),
      'a schedule from the dashboard',
    );
    const scheduled = ok<{ sections: { kind: string; widget: { type: string } | null }[] }>(await rest(SAM).call('reports.get', { id: schedule.reportId }), 'the scheduled report');
    expect(scheduled.sections.map((s) => [s.kind, s.widget?.type ?? null])).toEqual([
      ['figure', 'number'],
      ['heading', null],
    ]);

    const template = ok<{ id: string }>(await rest(SAM).call('dashboard-templates.create', { dashboardId: d.id, name: `Desk template ${tag()}` }), 'a template from the dashboard');
    const fromTemplate = ok<{ sections: { kind: string; widget: { type: string } | null }[] }>(await rest(SAM).call('reports.create', { name: `From the template ${tag()}`, templateId: template.id }), 'a report from the template');
    expect(fromTemplate.sections.map((s) => [s.kind, s.widget?.type ?? null])).toEqual([
      ['figure', 'number'],
      ['heading', null],
    ]);

    const pdf = ok<{ figures: { widgetId: string | null }[] }>(await rest(SAM).call('reports.export', { format: 'pdf', dashboardId: d.id }), 'exporting the dashboard');
    expect(pdf.figures.map((f) => f.widgetId)).toEqual([d.widgets.find((w) => w.type === 'number')?.id]);
    const one = ok<{ figures: unknown[] }>(await rest(SAM).call('reports.export', { format: 'pdf', dashboardId: d.id, widgetId: liveIds[1] }), 'exporting one live list');
    expect(one.figures).toEqual([]);
    const csv = await rest(SAM).call('reports.export', { format: 'csv', dashboardId: d.id, widgetId: liveIds[1] });
    expect(code(csv), `a live list as a CSV of rows: ${why(csv)}`).toBe('invalid_input');

    const direct = await rest(SAM).call('reports.create', { name: `Direct ${tag()}`, sections: [{ kind: 'figure', title: 'Desk', widget: { type: 'my-tasks' } }] });
    expect(['ok', 'invalid_input'], why(direct)).toContain(code(direct));
    if (direct.ok) {
      const run = await rest(SAM).call('reports.run', { id: (direct.data as { id: string }).id });
      expect(['ok', 'invalid_input'], why(run)).toContain(code(run));
    }
  });

  it("a copy to Birch keeps the live lists; arranging Acme's dashboard changes neither the copy nor another of Acme's dashboards", async () => {
    const widgets = [live('upcoming-bookings', { x: 0, y: 0, w: 4, h: 4 }), live('my-tasks', { x: 4, y: 0, w: 4, h: 4 }), number('New', { x: 8, y: 0, w: 3, h: 3 })];
    const acme = await made(OWNER, `Front desk ${tag()}`, widgets);
    const other = await made(OWNER, `Second desk ${tag()}`, widgets);
    const copied = ok<{ copies: { clientId: string; dashboardId: string }[] }>(await rest(OWNER, null).call('dashboards.copy', { id: acme.id, toClientIds: [sub('Birch')] }), 'copying it to Birch');
    const copyId = copied.copies[0]?.dashboardId ?? '';
    const birch = (await opened(OWNER, copyId, 'Birch')).dashboard;
    expect(birch.widgets.map((w) => [w.type, w.layout])).toEqual(acme.widgets.map((w) => [w.type, w.layout]));
    const otherBefore = (await opened(OWNER, other.id)).dashboard;

    const [a, b, c] = acme.widgets;
    if (!a || !b || !c) throw new Error('three widgets expected');
    const moved = ok<Dashboard>(
      await rest(OWNER).call('dashboards.update', {
        id: acme.id,
        version: acme.version,
        widgets: [
          { id: c.id, type: c.type, layout: { x: 0, y: 0, w: 6, h: 3 } },
          { id: a.id, type: a.type, layout: { x: 6, y: 0, w: 4, h: 4 } },
          { id: b.id, type: b.type, layout: { x: 0, y: 4, w: 4, h: 6 } },
        ],
      }),
      "arranging Acme's dashboard",
    );
    expect(moved.widgets.map((w) => [w.id, w.type, w.title, w.metric])).toEqual([c, a, b].map((w) => [w.id, w.type, w.title, w.metric]));

    const birchAfter = (await opened(OWNER, copyId, 'Birch')).dashboard;
    expect({ version: birchAfter.version, shape: shape(birchAfter) }, "Birch's copy is untouched").toEqual({ version: birch.version, shape: shape(birch) });
    const otherAfter = (await opened(OWNER, other.id)).dashboard;
    expect({ version: otherAfter.version, shape: shape(otherAfter) }, "Acme's other dashboard is untouched").toEqual({ version: otherBefore.version, shape: shape(otherBefore) });
    expect(code(await rest('Birch Admin', 'Birch').call('dashboards.get', { id: acme.id }))).toBe('not_found');
    expect(code(await rest(OWNER, 'Acme').call('dashboards.get', { id: copyId }))).toBe('not_found');
  });

  it('the ready-made Business overview starts with the three live lists across the top, untitled, its other widgets below them, and its card\'s preview names only its titled widgets; a dashboard made from it keeps all of them', async () => {
    interface BuiltIn {
      id: string;
      name: string;
      widgets: { type: string; title?: string; metric?: string; layout: Layout }[];
    }
    interface Card {
      id: string;
      name: string;
      source: string;
      preview: { kind: string; text?: string };
    }
    const listed = ok<{ builtIns: BuiltIn[]; cards: Card[] }>(await rest(SAM).call('dashboard-templates.list', {}), 'listing the dashboard templates');
    const overview = listed.builtIns.find((b) => b.name === 'Business overview');
    if (!overview) throw new Error(`no Business overview among ${JSON.stringify(listed.builtIns.map((b) => b.name))}`);
    expect(overview.widgets.slice(0, 3).map((w) => [w.type, w.title ?? null, w.metric ?? null, w.layout])).toEqual([
      ['upcoming-bookings', null, null, { x: 0, y: 0, w: 4, h: 4 }],
      ['unread-conversations', null, null, { x: 4, y: 0, w: 4, h: 4 }],
      ['my-tasks', null, null, { x: 8, y: 0, w: 4, h: 4 }],
    ]);
    const below = overview.widgets.slice(3);
    expect({
      count: below.length,
      untitled: below.filter((w) => !w.title || !w.metric).map((w) => w.type),
      overlapping: below.filter((w) => w.layout.y < 4).map((w) => w.title),
      top: Math.min(...below.map((w) => w.layout.y)),
    }).toEqual({ count: 8, untitled: [], overlapping: [], top: 4 });

    const card = listed.cards.find((c) => c.source === 'built-in' && c.id === overview.id);
    const text = card?.preview.kind === 'text' ? (card.preview.text ?? '') : '';
    const titles = below.map((w) => w.title ?? '').join(', ');
    expect({ kind: card?.preview.kind, starts: titles.startsWith(text.replace(/…$/, '')), empty: /(^|, )(, |$)|undefined|null/.test(text) }, `the card's preview: "${text}"`).toEqual({ kind: 'text', starts: true, empty: false });
    const found = ok<{ builtIns: BuiltIn[] }>(await rest(SAM).call('dashboard-templates.list', { query: 'Won revenue' }), 'searching the templates').builtIns.map((b) => b.id);
    expect(found).toContain(overview.id);

    const d = await made(SAM, `Overview ${tag()}`, overview.widgets);
    const { dashboard, figures } = await opened(SAM, d.id);
    const stateOf = new Map(figures.map((f) => [f.widgetId, f.state]));
    expect(dashboard.widgets.map((w) => [w.type, w.layout])).toEqual(overview.widgets.map((w) => [w.type, w.layout]));
    expect(dashboard.widgets.slice(0, 3).map((w) => [w.title, w.metric, stateOf.get(w.id)])).toEqual([
      [null, null, 'static'],
      [null, null, 'static'],
      [null, null, 'static'],
    ]);
    expect(dashboard.widgets.slice(3).filter((w) => stateOf.get(w.id) === 'static').map((w) => w.title), 'no Metric widget is answered static').toEqual([]);
  });

  it('a dashboard saved as a template keeps its live lists, and a dashboard made from that template keeps them, in its own Sub-account and in Birch', async () => {
    const t = tag();
    const d = await made(SAM, `Desk to keep ${t}`, [
      live('upcoming-bookings', { x: 0, y: 0, w: 4, h: 4 }),
      number('New', { x: 4, y: 0, w: 3, h: 2 }),
      live('my-tasks', { x: 7, y: 0, w: 5, h: 6 }),
      live('unread-conversations', { x: 0, y: 4, w: 4, h: 4 }),
    ]);
    const shapeOf = (widgets: readonly Widget[]) => widgets.map((w) => [w.type, w.title, w.metric, w.layout]);
    const saved = ok<{ id: string; widgets: Widget[] }>(await rest(SAM).call('dashboard-templates.create', { dashboardId: d.id, name: `Desk template ${t}` }), 'saving it as a template');
    const listed = ok<{ templates: { id: string; widgets: Widget[] }[] }>(await rest(SAM).call('dashboard-templates.list', {}), 'listing the templates').templates.find((x) => x.id === saved.id);
    expect({ saved: shapeOf(saved.widgets), listed: shapeOf(listed?.widgets ?? []) }).toEqual({ saved: shapeOf(d.widgets), listed: shapeOf(d.widgets) });

    const inputs = (listed?.widgets ?? []).map((w) => {
      const x = w as unknown as Record<string, unknown>;
      const given = (key: string) => (x[key] === null || x[key] === undefined ? {} : { [key]: x[key] });
      return { type: x['type'], ...given('title'), ...given('metric'), ...given('period'), compare: x['compare'], breakdowns: x['breakdowns'], ...given('filter'), riseIsGood: x['riseIsGood'], columns: x['columns'], ...given('text'), ...given('imageFileId'), ...given('embed'), layout: x['layout'] };
    });
    for (const [who, place] of [[SAM, 'Acme'], ['Birch Admin', 'Birch']] as const) {
      const again = await made(who, `From the template ${t}`, inputs, place);
      const { figures } = await opened(who, again.id, place);
      const stateOf = new Map(figures.map((f) => [f.widgetId, f.state]));
      expect({ shape: shapeOf(again.widgets), states: again.widgets.map((w) => [w.type, stateOf.get(w.id)]) }, `made in ${place}`).toEqual({
        shape: shapeOf(d.widgets),
        states: [
          ['upcoming-bookings', 'static'],
          ['number', 'ok'],
          ['my-tasks', 'static'],
          ['unread-conversations', 'static'],
        ],
      });
    }
  });
});

describe('The ready-made dashboards through the tools', () => {
  it('every ready-made dashboard has its number tiles three rows tall, and its widgets fill the grid row by row with no overlap and no gap', async () => {
    interface BuiltIn {
      id: string;
      name: string;
      widgets: { type: string; title?: string; layout: Layout }[];
    }
    const { builtIns } = ok<{ builtIns: BuiltIn[] }>(await rest(SAM).call('dashboard-templates.list', {}), 'listing the dashboard templates');
    expect(builtIns.map((b) => b.name).sort(), 'every ready-made dashboard is listed').toEqual(Object.keys(OLD_DASHBOARDS).sort());

    const label = (w: BuiltIn['widgets'][number]) => `${w.type} ${w.title ?? '(untitled)'} ${JSON.stringify(w.layout)}`;
    const meets = (a: Layout, b: Layout) => a.x < b.x + b.w && b.x < a.x + a.w && a.y < b.y + b.h && b.y < a.y + a.h;
    const packed = (widgets: readonly BuiltIn['widgets'][number][]) => {
      let x = 0;
      let y = 0;
      let row = 0;
      return [...widgets]
        .sort((a, b) => a.layout.y - b.layout.y || a.layout.x - b.layout.x)
        .map((w) => {
          if (x + w.layout.w > 12) {
            y += row;
            x = 0;
            row = 0;
          }
          const at = { x, y, w: w.layout.w, h: w.layout.h };
          x += w.layout.w;
          row = Math.max(row, w.layout.h);
          return [label(w), at] as const;
        });
    };

    for (const b of builtIns) {
      const numbers = b.widgets.filter((w) => w.type === 'number');
      const overlaps: string[] = [];
      b.widgets.forEach((one, i) => {
        for (const other of b.widgets.slice(i + 1)) if (meets(one.layout, other.layout)) overlaps.push(`${label(one)} overlaps ${label(other)}`);
      });
      const bottom = Math.max(...b.widgets.map((w) => w.layout.y + w.layout.h));
      const area = b.widgets.reduce((sum, w) => sum + w.layout.w * w.layout.h, 0);
      expect(
        {
          numbers: numbers.length > 0,
          short: numbers.filter((w) => w.layout.h !== 3).map(label),
          outside: b.widgets.filter((w) => w.layout.x < 0 || w.layout.y < 0 || w.layout.w < 1 || w.layout.h < 1 || w.layout.x + w.layout.w > 12).map(label),
          overlaps,
          cells: { filled: area, grid: 12 * bottom },
        },
        `the ready-made "${b.name}"`,
      ).toEqual({ numbers: true, short: [], outside: [], overlaps: [], cells: { filled: 12 * bottom, grid: 12 * bottom } });
      const byPlace = [...b.widgets].sort((p, q) => p.layout.y - q.layout.y || p.layout.x - q.layout.x);
      expect(byPlace.map((w) => [label(w), w.layout] as const), `the ready-made "${b.name}" as fromTemplate packs it`).toEqual(packed(b.widgets));
    }
  });
});

describe('Each viewer sees their own rows', () => {
  it("a live list on Acme's dashboard shows Acme's bookings, unread texts and Tasks, its copy in Birch only Birch's", async () => {
    const t = tag();
    const acmeName = `Rosalind${t}`;
    const birchName = `Teodora${t}`;
    const acmePhone = phone();
    const birchPhone = phone();
    await bookedContact('Acme', OWNER, acmeName, acmePhone);
    await bookedContact('Birch', OWNER, birchName, birchPhone);
    await taskFor('Acme', OWNER, `Call the Acme supplier ${t}`);
    await taskFor('Birch', OWNER, `Call the Birch supplier ${t}`);
    const acmeNumber = await connectNumber(h, 'Acme');
    const birchNumber = await connectNumber(h, 'Birch');
    expect(await textIn(h, acmePhone, acmeNumber.number, `Is Thursday still on ${t}?`)).toBe(200);
    expect(await textIn(h, birchPhone, birchNumber.number, `Can I move my visit ${t}?`)).toBe(200);

    const tall = (x: number) => ({ x, y: 0, w: 4, h: 12 });
    const acme = await made(OWNER, `Desk ${t}`, [live('upcoming-bookings', tall(0)), live('unread-conversations', tall(4)), live('my-tasks', tall(8))]);
    const copyId = ok<{ copies: { dashboardId: string }[] }>(await rest(OWNER, null).call('dashboards.copy', { id: acme.id, toClientIds: [sub('Birch')] }), 'copying it to Birch').copies[0]?.dashboardId ?? '';

    const seen: Record<string, Record<string, string>> = {};
    for (const [place, id, mine] of [
      ['Acme', acme.id, { bookings: acmeName, conversations: acmeName, tasks: `Acme supplier ${t}` }],
      ['Birch', copyId, { bookings: birchName, conversations: birchName, tasks: `Birch supplier ${t}` }],
    ] as const) {
      const { page: p } = await dashboardPage(OWNER, id, place);
      seen[place] = {};
      for (const [list, want] of Object.entries(mine)) {
        const tile = p.getByTestId(`home-${list}`);
        const own = await shows(tile.getByText(want).first());
        seen[place][list] = own ? 'own row shown' : `own row missing: ${await text(tile)}`;
      }
      const all = await text(p.getByTestId('dashboard-grid'));
      seen[place]['other'] = [acmeName, birchName, `Acme supplier ${t}`, `Birch supplier ${t}`].filter((s) => !Object.values(mine).includes(s) && all.includes(s)).join(', ') || 'none';
    }
    expect(seen).toEqual({
      Acme: { bookings: 'own row shown', conversations: 'own row shown', tasks: 'own row shown', other: 'none' },
      Birch: { bookings: 'own row shown', conversations: 'own row shown', tasks: 'own row shown', other: 'none' },
    });
  });

  it('on a dashboard shared with Kim, my-tasks shows Kim her Tasks and Sam his', async () => {
    const t = tag();
    await taskFor('Acme', SAM, `Sam renews the lease ${t}`);
    await taskFor('Acme', KIM, `Kim orders the paint ${t}`);
    const d = await made(SAM, `Shared desk ${t}`, [live('my-tasks', { x: 0, y: 0, w: 6, h: 12 })]);
    ok(await rest(SAM).call('dashboards.share', { id: d.id, shares: [{ userId: userId(KIM), access: 'view' }] }), 'Sam shares it with Kim');
    const out: Record<string, string> = {};
    for (const [who, mine, theirs] of [
      [SAM, `Sam renews the lease ${t}`, `Kim orders the paint ${t}`],
      [KIM, `Kim orders the paint ${t}`, `Sam renews the lease ${t}`],
    ] as const) {
      const { page: p } = await dashboardPage(who, d.id);
      const tile = p.getByTestId('home-tasks');
      const own = await shows(tile.getByText(mine));
      out[who] = !own ? `own Task missing: ${await text(tile)}` : (await text(tile)).includes(theirs) ? `shows the other's Task: ${await text(tile)}` : 'own only';
    }
    expect(out).toEqual({ [SAM]: 'own only', [KIM]: 'own only' });
  });
});

describe('Roles on Home', () => {
  it('a Role without Reporting gets the front desk lists it may read on Home, and no dashboard, refusal or dashboard read', async () => {
    const t = tag();
    await taskFor('Acme', KIM, `Kim waters the plants ${t}`);
    await asRole(h, KIM, { rights: { contacts: VIEW, calendars: VIEW, conversations: VIEW, tasks: VIEW } }, async () => {
      expect(code(await rest(KIM).call('dashboards.list', {}))).toBe('forbidden');
      const { page: p, sent, reporting } = await page(KIM, 'Acme', 'home');
      const tasks = p.getByTestId('home-tasks');
      expect(await shows(tasks.getByText(`Kim waters the plants ${t}`)), `Kim's own Task on Home: ${await text(p.locator('body'))}`).toBe(true);
      await settled(sent, 2_000);
      expect({
        bookings: await p.getByTestId('home-bookings').count(),
        conversations: await p.getByTestId('home-conversations').count(),
        tasks: await tasks.count(),
        grid: await p.getByTestId('dashboard-grid').count(),
        picker: await p.getByTestId('dashboard-select').count(),
        alerts: await p.locator('[data-slot="notice"][role="alert"]').count(),
        readError: (await p.getByTestId('read-no-access').count()) + (await p.getByText("Settings didn't load").count()),
        reportingAnswered: reporting.filter((r) => r.startsWith('2')),
      }).toEqual({ bookings: 1, conversations: 1, tasks: 1, grid: 0, picker: 0, alerts: 0, readError: 0, reportingAnswered: [] });
    });
  });

  it('a Role with Reporting but no Calendars or Conversations gets the dashboard on Home with neither of those lists drawn or read', async () => {
    const t = tag();
    await taskFor('Acme', KIM, `Kim books the van ${t}`);
    await asRole(h, KIM, { rights: { reporting: VIEW, contacts: VIEW, tasks: VIEW } }, async () => {
      expect([code(await rest(KIM).call('calendars.bookings.list', { filter: 'upcoming' })), code(await rest(KIM).call('conversations.list', {}))], 'the Role is refused both reads').toEqual(['forbidden', 'forbidden']);
      const { page: p, sent } = await page(KIM, 'Acme', 'home');
      const tasks = p.getByTestId('dashboard-grid').getByTestId('home-tasks');
      expect(await shows(tasks.getByText(`Kim books the van ${t}`)), `Kim's own Task in the dashboard on Home: ${await text(p.locator('body'))}`).toBe(true);
      await settled(sent, 2_000);
      expect({
        bookings: await p.getByTestId('home-bookings').count(),
        conversations: await p.getByTestId('home-conversations').count(),
        reads: sent.filter((s) => s.endsWith(' calendars.bookings.list') || s.endsWith(' conversations.list')),
      }).toEqual({ bookings: 0, conversations: 0, reads: [] });
    });
  });

  it('an editor whose Role hides a live list rearranges a shared dashboard and the hidden list stays on it, unchanged', async () => {
    const d = await made(SAM, `Mixed desk ${tag()}`, [live('upcoming-bookings', { x: 0, y: 0, w: 4, h: 4 }), number('First', { x: 4, y: 0, w: 3, h: 3 }), number('Second', { x: 7, y: 0, w: 3, h: 3 }), live('my-tasks', { x: 0, y: 4, w: 4, h: 4 })]);
    ok(await rest(SAM).call('dashboards.share', { id: d.id, shares: [{ userId: userId(KIM), access: 'edit' }] }), 'Sam shares it with Kim to edit');
    const [bookings, first, second, tasks] = d.widgets;
    if (!bookings || !first || !second || !tasks) throw new Error('four widgets expected');
    await asRole(h, KIM, { rights: { reporting: STAFF, contacts: VIEW, tasks: VIEW } }, async () => {
      const { page: p, sent, updates } = await dashboardPage(KIM, d.id);
      const tile = p.locator(`[data-testid="arrangeable-widget"][data-widget-id="${first.id}"]`);
      expect(await shows(tile)).toBe(true);
      expect(await shows(p.getByTestId('home-tasks'))).toBe(true);
      expect(await order(p), 'Kim sees every widget but the bookings').toEqual([first.id, second.id, tasks.id]);
      await tile.focus();
      await p.keyboard.press('Alt+ArrowRight');
      const saved = await savedWhen(KIM, d.id, (x) => x.widgets[1]?.id === second.id);
      await settled(sent);
      expect({ updates: updates.map((u) => u.status), widgets: saved.widgets.map((w) => [w.id, w.type, w.layout.w, w.layout.h]) }).toEqual({
        updates: [200],
        widgets: [
          [bookings.id, 'upcoming-bookings', 4, 4],
          [second.id, 'number', 3, 3],
          [first.id, 'number', 3, 3],
          [tasks.id, 'my-tasks', 4, 4],
        ],
      });
    });
  });
});

describe('Arranging', () => {
  it('three quick Alt+ArrowRight presses and a menu move all land, one save after another, none refused; another dashboard is untouched', async () => {
    const widgets = [live('upcoming-bookings'), number('One'), number('Two'), number('Three'), live('my-tasks')];
    const a = await made(SAM, `Arrange A ${tag()}`, widgets);
    const b = await made(SAM, `Arrange B ${tag()}`, widgets);
    const [w0, w1, w2, w3, w4] = a.widgets;
    if (!w0 || !w1 || !w2 || !w3 || !w4) throw new Error('five widgets expected');
    const { page: p, sent, updates } = await dashboardPage(SAM, a.id);
    const tile = p.locator(`[data-testid="arrangeable-widget"][data-widget-id="${w0.id}"]`);
    expect(await shows(tile)).toBe(true);
    expect(await until(async () => ((await order(p)).length === 5 ? true : null))).toBe(true);
    await tile.focus();
    await p.keyboard.press('Alt+ArrowRight');
    await p.keyboard.press('Alt+ArrowRight');
    await p.keyboard.press('Alt+ArrowRight');
    const keyed = [w1.id, w2.id, w3.id, w0.id, w4.id];
    expect(await until(async () => (JSON.stringify(await order(p)) === JSON.stringify(keyed) ? true : null)), `the screen shows ${JSON.stringify(await order(p))}`).toBe(true);
    const last = p.locator(`[data-widget-id="${w4.id}"]`).first();
    await last.hover();
    await last.getByTestId('widget-menu').click({ timeout: WAIT });
    await p.getByTestId('widget-earlier').click({ timeout: WAIT });
    const want = [w1.id, w2.id, w3.id, w4.id, w0.id];
    const saved = await savedWhen(SAM, a.id, (x) => JSON.stringify(ids(x)) === JSON.stringify(want));
    await settled(sent);
    expect({ saved: ids(saved), refused: updates.filter((u) => u.status !== 200) }).toEqual({ saved: want, refused: [] });
    expect(await order(p), 'the screen agrees').toEqual(want);
    const other = (await opened(SAM, b.id)).dashboard;
    expect({ version: other.version, shape: shape(other) }, 'the other dashboard is untouched').toEqual({ version: b.version, shape: shape(b) });
  });

  it('regression: three moves on the drawn Business overview over a slow connection, the third pressed once the saved dashboard opens, all land on one dashboard, none refused (the screen once dropped the moves, refused a save as changed since and lost one)', async () => {
    const who = 'Acme User';
    const listed = async () => ok<{ dashboards: { id: string }[] }>(await rest(who).call('dashboards.list', {}), `${who}'s dashboards`).dashboards;
    expect(await listed(), `${who} has no dashboard, so the template is drawn`).toEqual([]);
    try {
      const { page: p, sent, updates } = await page(who, 'Acme', 'home');
      const held: (() => void)[] = [];
      const release = () => held.splice(0).forEach((go) => go());
      let saves = 0;
      await p.route('**/api/dashboards/update', async (route) => {
        const gate = () => new Promise<void>((resolve) => held.push(resolve));
        if (++saves > 1) await gate();
        const response = await route.fetch();
        if (saves === 1) await gate();
        await route.fulfill({ response }).catch(() => undefined);
      });
      const tiles = p.getByTestId('arrangeable-widget');
      expect(await shows(tiles.first())).toBe(true);
      const count = (await until(async () => {
        const n = await tiles.count();
        return n >= 11 ? n : null;
      })) ?? (await tiles.count());
      const bookings = p.locator('[data-testid="arrangeable-widget"][aria-label="Widget Upcoming appointments"]');
      expect(await bookings.count(), 'the first tile is the upcoming bookings').toBe(1);
      expect(await order(p).then((o) => o[0]), 'and it comes first').toBe(await bookings.getAttribute('data-widget-id'));
      await bookings.focus();
      await p.keyboard.press('Alt+ArrowRight');
      const first = (await until(() => Promise.resolve(sent.includes('POST dashboards.update') ? true : null), 20_000)) ?? false;
      await p.keyboard.press('Alt+ArrowRight');
      await p.waitForTimeout(300);
      const opened_ = p.waitForResponse((r) => r.url().includes('/api/dashboards/get'), { timeout: 60_000 }).then(() => true, () => false);
      release();
      const opening = await opened_;
      await p.waitForTimeout(500);
      const shown = (await order(p)).indexOf((await bookings.getAttribute('data-widget-id')) ?? '');
      await bookings.focus();
      await p.keyboard.press('Alt+ArrowRight');
      const end = Date.now() + 8_000;
      while (Date.now() < end) {
        release();
        await p.waitForTimeout(200);
      }
      await settled(sent, 3_000);
      const mine = await listed();
      const board = mine[0] ? (await opened(who, mine[0].id)).dashboard : null;
      expect({
        first,
        opening,
        shownBeforeThird: shown,
        creates: sent.filter((x) => x === 'POST dashboards.create').length,
        dashboards: mine.length,
        widgets: board?.widgets.length ?? 0,
        movedTo: board?.widgets.findIndex((w) => w.type === 'upcoming-bookings') ?? -1,
        refused: updates.filter((u) => u.status !== 200),
      }).toEqual({ first: true, opening: true, shownBeforeThird: 2, creates: 1, dashboards: 1, widgets: count, movedTo: 3, refused: [] });
      await p.close();
    } finally {
      for (const d of await listed()) await rest(who).call('dashboards.delete', { id: d.id });
    }
  }, 180_000);

  it('the menu makes a tile wider, narrower, taller and shorter, each saved', async () => {
    const d = await made(SAM, `Sizes ${tag()}`, [number('One'), live('my-tasks')]);
    const [one] = d.widgets;
    if (!one) throw new Error('a widget expected');
    const { page: p } = await page(SAM, 'Acme', 'reporting', `dashboard=${d.id}`);
    expect(await until(() => Promise.resolve(new URL(p.url()).pathname.endsWith('/home') ? true : null)), `the old address lands on Home: ${p.url()}`).toBe(true);
    const tile = p.locator(`[data-widget-id="${one.id}"]`).first();
    expect(await shows(tile)).toBe(true);
    const pick = async (item: string) => {
      await tile.hover();
      await tile.getByTestId('widget-menu').click({ timeout: WAIT });
      await p.getByTestId(item).click({ timeout: WAIT });
    };
    const steps: [string, number, number][] = [];
    for (const [item, w, hh] of [
      ['widget-wider', one.layout.w + 1, one.layout.h],
      ['widget-taller', one.layout.w + 1, one.layout.h + 1],
      ['widget-narrower', one.layout.w, one.layout.h + 1],
      ['widget-shorter', one.layout.w, one.layout.h],
    ] as const) {
      await pick(item);
      const saved = await savedWhen(SAM, d.id, (x) => x.widgets[0]?.layout.w === w && x.widgets[0]?.layout.h === hh);
      steps.push([item, saved.widgets[0]?.layout.w ?? 0, saved.widgets[0]?.layout.h ?? 0]);
    }
    expect(steps).toEqual([
      ['widget-wider', one.layout.w + 1, one.layout.h],
      ['widget-taller', one.layout.w + 1, one.layout.h + 1],
      ['widget-narrower', one.layout.w, one.layout.h + 1],
      ['widget-shorter', one.layout.w, one.layout.h],
    ]);
  });

  it('two quick drags by the header both land, none refused', async () => {
    const d = await made(SAM, `Drag ${tag()}`, [number('Alpha', { x: 0, y: 0, w: 3, h: 3 }), number('Bravo', { x: 3, y: 0, w: 3, h: 3 }), number('Charlie', { x: 6, y: 0, w: 3, h: 3 }), number('Delta', { x: 9, y: 0, w: 3, h: 3 })]);
    const [a, b, c, dd] = d.widgets;
    if (!a || !b || !c || !dd) throw new Error('four widgets expected');
    const { page: p, sent, updates } = await dashboardPage(SAM, d.id);
    const tileOf = (id: string) => p.locator(`[data-testid="arrangeable-widget"][data-widget-id="${id}"]`);
    expect(await shows(tileOf(dd.id))).toBe(true);
    const before = await p.evaluate(() => [...(globalThis as unknown as PageWindow).document.querySelectorAll('[data-testid]')].filter((el) => (el.getAttribute('data-testid') ?? '').startsWith('widget-')).length);
    const midDrag: { tiles: number; widgetIds: number; widgetTestIds: number; twiceIds: string[]; ghost: boolean }[] = [];
    const drag = async (from: string, onto: string, title: string) => {
      const box = await tileOf(from).boundingBox();
      const header = box ? { x: box.x, y: box.y, width: box.width, height: 24 } : null;
      const target = await tileOf(onto).boundingBox();
      if (!header || !target) throw new Error('a tile is not on the screen');
      await p.mouse.move(header.x + 24, header.y + header.height / 2);
      await p.mouse.down();
      const steps = 12;
      const toX = target.x + target.width * 0.8;
      const toY = target.y + target.height / 2;
      for (let i = 1; i <= steps; i++) await p.mouse.move(header.x + 24 + ((toX - header.x - 24) * i) / steps, header.y + header.height / 2 + ((toY - header.y - header.height / 2) * i) / steps);
      midDrag.push(await p.evaluate((name) => {
        const all = [...(globalThis as unknown as PageWindow).document.querySelectorAll('[data-testid]')].map((el) => el.getAttribute('data-testid') ?? '');
        const idsOnPage = [...(globalThis as unknown as PageWindow).document.querySelectorAll('[id]')].map((el) => el.id);
        return {
          tiles: (globalThis as unknown as PageWindow).document.querySelectorAll('[data-testid="arrangeable-widget"]').length,
          widgetIds: (globalThis as unknown as PageWindow).document.querySelectorAll('[data-widget-id]').length,
          widgetTestIds: all.filter((x) => x.startsWith('widget-')).length,
          twiceIds: idsOnPage.filter((x, i) => idsOnPage.indexOf(x) !== i),
          ghost: (globalThis as unknown as PageWindow).document.body.innerText.split(name).length - 1 >= 2,
        };
      }, title));
      await p.mouse.up();
    };
    await drag(a.id, c.id, 'Alpha');
    await drag(b.id, dd.id, 'Bravo');
    const want = [c.id, a.id, dd.id, b.id];
    const saved = await savedWhen(SAM, d.id, (x) => JSON.stringify(ids(x)) === JSON.stringify(want));
    await settled(sent);
    expect({ screen: await order(p), saved: ids(saved), refused: updates.filter((u) => u.status !== 200) }).toEqual({ screen: want, saved: want, refused: [] });
    expect(midDrag, 'the ghost adds no tile, widget testid or id').toEqual(midDrag.map(() => ({ tiles: 4, widgetIds: 4, widgetTestIds: before, twiceIds: [], ghost: true })));
  });

  it('Alt+Shift and an arrow make a focused tile wider and narrower, each saved, none refused; past 12 columns nothing is sent', async () => {
    const d = await made(SAM, `Keyed sizes ${tag()}`, [number('Narrow', { x: 0, y: 0, w: 3, h: 2 }), live('my-tasks', { x: 3, y: 0, w: 4, h: 4 }), number('Full', { x: 0, y: 4, w: 12, h: 2 })]);
    const [narrow, tasks, full] = d.widgets;
    if (!narrow || !tasks || !full) throw new Error('three widgets expected');
    const { page: p, sent, updates } = await dashboardPage(SAM, d.id);
    const tileOf = (id: string) => p.locator(`[data-testid="arrangeable-widget"][data-widget-id="${id}"]`);
    expect(await shows(tileOf(full.id))).toBe(true);
    await tileOf(narrow.id).focus();
    await p.keyboard.press('Alt+Shift+ArrowRight');
    await p.keyboard.press('Alt+Shift+ArrowRight');
    await p.keyboard.press('Alt+Shift+ArrowLeft');
    await savedWhen(SAM, d.id, (x) => x.widgets[0]?.layout.w === 4);
    await settled(sent);
    const saved = (await opened(SAM, d.id)).dashboard;
    const before = updates.length;
    await tileOf(full.id).focus();
    await p.keyboard.press('Alt+Shift+ArrowRight');
    await settled(sent);
    const after = (await opened(SAM, d.id)).dashboard;
    expect({
      sizes: saved.widgets.map((w) => [w.id, w.layout.w, w.layout.h]),
      order: ids(saved),
      refused: updates.filter((u) => u.status !== 200),
      sentPastTwelve: updates.length - before,
      fullAfter: after.widgets.find((w) => w.id === full.id)?.layout.w,
      screen: await tileOf(narrow.id).getAttribute('data-width'),
    }).toEqual({
      sizes: [
        [narrow.id, 4, 2],
        [tasks.id, 4, 4],
        [full.id, 12, 2],
      ],
      order: [narrow.id, tasks.id, full.id],
      refused: [],
      sentPastTwelve: 0,
      fullAfter: 12,
      screen: '4',
    });
  });

  it('dragging a tile\'s corner makes it two columns wider and a row taller, saved once, none refused', async () => {
    const d = await made(SAM, `Corner ${tag()}`, [number('Corner', { x: 0, y: 0, w: 3, h: 2 }), live('my-tasks', { x: 3, y: 0, w: 4, h: 4 })]);
    const [corner, tasks] = d.widgets;
    if (!corner || !tasks) throw new Error('two widgets expected');
    const { page: p, sent, updates } = await dashboardPage(SAM, d.id);
    const tile = p.locator(`[data-testid="arrangeable-widget"][data-widget-id="${corner.id}"]`);
    expect(await shows(tile)).toBe(true);
    const grid = await p.getByTestId('dashboard-grid').evaluate((el) => {
      const node = el as unknown as { clientWidth: number };
      const style = (globalThis as unknown as { getComputedStyle(e: unknown): { gridTemplateColumns: string; columnGap: string; rowGap: string; gridAutoRows: string } }).getComputedStyle(el);
      const columns = style.gridTemplateColumns.split(' ').filter(Boolean).length;
      const gap = Number.parseFloat(style.columnGap) || 0;
      return { columns, column: (node.clientWidth - gap * (columns - 1)) / columns + gap, row: (Number.parseFloat(style.gridAutoRows) || 0) + (Number.parseFloat(style.rowGap) || 0) };
    });
    expect(grid.columns, 'the full 12-column grid at 1280 wide').toBe(12);
    await tile.hover();
    const handle = tile.getByTestId('widget-resize');
    const box = await handle.boundingBox();
    if (!box) throw new Error('the corner is not on the screen');
    const from = { x: box.x + box.width / 2, y: box.y + box.height / 2 };
    await p.mouse.move(from.x, from.y);
    await p.mouse.down();
    for (let i = 1; i <= 10; i++) await p.mouse.move(from.x + (2 * grid.column * i) / 10, from.y + (grid.row * i) / 10);
    await p.mouse.up();
    const saved = await savedWhen(SAM, d.id, (x) => x.widgets[0]?.layout.w === 5 && x.widgets[0]?.layout.h === 3);
    await settled(sent);
    expect({ size: [saved.widgets[0]?.layout.w, saved.widgets[0]?.layout.h], other: saved.widgets[1]?.layout, updates: updates.map((u) => u.status) }).toEqual({ size: [5, 3], other: { ...tasks.layout, x: 5 }, updates: [200] });
  });

  it('at phone width the grid is one column in the dashboard\'s order', async () => {
    const d = await made(SAM, `Phone ${tag()}`, [number('One', { x: 0, y: 0, w: 3, h: 3 }), live('my-tasks', { x: 3, y: 0, w: 4, h: 4 }), number('Two', { x: 7, y: 0, w: 5, h: 3 }), live('upcoming-bookings', { x: 0, y: 4, w: 12, h: 4 })]);
    const { page: p } = await dashboardPage(SAM, d.id);
    await p.setViewportSize({ width: 375, height: 812 });
    await p.reload();
    const tiles = p.getByTestId('arrangeable-widget');
    expect(await shows(tiles.nth(3))).toBe(true);
    const boxes = await tiles.evaluateAll((els) =>
      els.map((el) => {
        const r = (el as unknown as { getBoundingClientRect(): { x: number; y: number; width: number; height: number } }).getBoundingClientRect();
        return { id: (el as unknown as { getAttribute(n: string): string | null }).getAttribute('data-widget-id'), x: Math.round(r.x), y: Math.round(r.y), width: Math.round(r.width) };
      }),
    );
    expect(boxes.map((b) => b.id), 'in the dashboard\'s order').toEqual(ids(d));
    expect(new Set(boxes.map((b) => `${b.x}:${b.width}`)).size, `one column: ${JSON.stringify(boxes)}`).toBe(1);
    expect(boxes.every((b, i) => i === 0 || b.y > (boxes[i - 1]?.y ?? 0)), `each below the one before: ${JSON.stringify(boxes)}`).toBe(true);
    expect(await p.evaluate(() => (globalThis as unknown as PageWindow).document.documentElement.scrollWidth <= (globalThis as unknown as PageWindow).innerWidth), 'and no sideways scroll').toBe(true);
  });
});

describe('Templates and the widget library on the web', () => {
  it('Add widget\'s library opens with the Business overview group holding the three live lists; adding one sends it untitled with no Metric and draws it; a Role without Calendars is not offered the bookings list', async () => {
    const t = tag();
    await taskFor('Acme', SAM, `Sam calls the printer ${t}`);
    const d = await made(SAM, `Library ${t}`, [number('Only', { x: 0, y: 0, w: 3, h: 2 })]);
    const offered = async (p: BrowserPage) => {
      await p.getByTestId('add-widget').click({ timeout: WAIT });
      const lib = p.getByTestId('widget-library');
      await lib.getByTestId(/^preset-overview-/).first().waitFor({ state: 'visible', timeout: WAIT }).catch(() => undefined);
      await lib.locator('[data-testid^="preset-contacts-"]').first().waitFor({ state: 'visible', timeout: WAIT }).catch(() => undefined);
      return {
        first: ((await lib.locator('h3').first().innerText().catch(() => '')) || '').trim(),
        presets: await lib.locator('[data-testid^="preset-"]').evaluateAll((els) => els.map((el) => (el as unknown as { getAttribute(n: string): string | null }).getAttribute('data-testid') ?? '')),
      };
    };
    const { page: p, trace } = await dashboardPage(SAM, d.id);
    expect(await shows(p.locator(`[data-widget-id="${d.widgets[0]?.id ?? ''}"]`))).toBe(true);
    const sams = await offered(p);
    expect({ first: sams.first, lead: sams.presets.slice(0, 3), overview: sams.presets.filter((x) => x.startsWith('preset-overview-')).length }).toEqual({
      first: 'Business overview',
      lead: ['preset-overview-upcoming-bookings', 'preset-overview-unread-conversations', 'preset-overview-my-tasks'],
      overview: 3,
    });
    const asked = p.waitForRequest((r) => r.url().includes('/api/dashboards/widgets/add'), { timeout: WAIT });
    await p.getByTestId('preset-overview-my-tasks').click({ timeout: WAIT });
    const body = JSON.parse((await asked).postData() ?? '{}') as { widget?: Record<string, unknown> };
    expect({ type: body.widget?.['type'], title: body.widget?.['title'] ?? null, metric: body.widget?.['metric'] ?? null, w: (body.widget?.['layout'] as Layout | undefined)?.w, h: (body.widget?.['layout'] as Layout | undefined)?.h }).toEqual({ type: 'my-tasks', title: null, metric: null, w: 4, h: 4 });
    const grid = p.getByTestId('dashboard-grid');
    expect(await shows(grid.getByTestId('home-tasks').getByText(`Sam calls the printer ${t}`)), `the added list draws Sam's Task: ${await text(grid)}; ${trace()}`).toBe(true);
    const saved = (await opened(SAM, d.id)).dashboard;
    expect(saved.widgets.map((w) => [w.type, w.title, w.metric])).toEqual([
      ['number', 'Only', 'contacts.new'],
      ['my-tasks', null, null],
    ]);

    await asRole(h, KIM, { rights: { reporting: STAFF, contacts: VIEW, conversations: VIEW, tasks: VIEW } }, async () => {
      const kims = await made(KIM, `Kim's library ${t}`, [number('Only', { x: 0, y: 0, w: 3, h: 2 })]);
      const { page: k } = await dashboardPage(KIM, kims.id);
      expect(await shows(k.locator(`[data-widget-id="${kims.widgets[0]?.id ?? ''}"]`))).toBe(true);
      const theirs = await offered(k);
      expect(theirs.presets.filter((x) => x.startsWith('preset-overview-')), 'no bookings list for a Role without Calendars').toEqual(['preset-overview-unread-conversations', 'preset-overview-my-tasks']);
    });
  });


  it("New dashboard from a saved template holding the live lists sends them and draws them, the viewer's own rows in each", async () => {
    const t = tag();
    await taskFor('Acme', SAM, `Sam signs the order ${t}`);
    const source = await made(SAM, `Lists to save ${t}`, [live('upcoming-bookings', { x: 0, y: 0, w: 4, h: 4 }), number('New', { x: 4, y: 0, w: 3, h: 2 }), live('my-tasks', { x: 7, y: 0, w: 5, h: 12 }), live('unread-conversations', { x: 0, y: 4, w: 4, h: 4 })]);
    const name = `Lists template ${t}`;
    ok(await rest(SAM).call('dashboard-templates.create', { dashboardId: source.id, name }), 'saving it as a template');
    const previous = await made(SAM, `Before the lists ${t}`, [live('my-tasks', { x: 0, y: 0, w: 5, h: 12 })]);
    const { page: p, trace } = await dashboardPage(SAM, previous.id);
    const savedName = `From the lists ${t}`;
    await p.getByTestId('new-dashboard').click({ timeout: WAIT });
    const dialog = p.getByTestId('dashboard-dialog');
    expect(await shows(dialog)).toBe(true);
    await dialog.getByTestId('dashboard-template-browse').click({ timeout: WAIT });
    await library(p, 'template');
    await choose(p, 'template', name);
    await p.getByTestId('dashboard-name').fill(savedName);
    const asked = p.waitForRequest((r) => r.url().includes('/api/dashboards/create'), { timeout: WAIT });
    await p.getByTestId('dashboard-create').click({ timeout: WAIT });
    const body = JSON.parse((await asked).postData() ?? '{}') as { widgets?: { type: string; layout?: Layout }[] };
    expect((body.widgets ?? []).map((w) => [w.type, w.layout?.w, w.layout?.h])).toEqual([
      ['upcoming-bookings', 4, 4],
      ['number', 3, 2],
      ['my-tasks', 5, 12],
      ['unread-conversations', 4, 4],
    ]);
    await p.getByTestId('dashboard-select').getByText(savedName, { exact: true }).waitFor({ timeout: WAIT });
    const id = new URL(p.url()).searchParams.get('dashboard');
    if (!id || id === previous.id) throw new Error(`Expected the saved dashboard's address, got ${p.url()}`);
    const saved = (await opened(SAM, id)).dashboard;
    expect(saved.name).toBe(savedName);
    await expect.poll(() => order(p), { timeout: WAIT }).toEqual(ids(saved));
    const grid = p.getByTestId('dashboard-grid');
    expect(await shows(grid.getByTestId('home-tasks').getByText(`Sam signs the order ${t}`)), `the new dashboard draws Sam's Task: ${await text(grid)}; ${trace()}`).toBe(true);
    expect({ bookings: await grid.getByTestId('home-bookings').count(), conversations: await grid.getByTestId('home-conversations').count(), tasks: await grid.getByTestId('home-tasks').count() }).toEqual({ bookings: 1, conversations: 1, tasks: 1 });
  });
});

describe('Tall live lists', () => {
  it('a my-tasks tile at every height from 4 to the grid\'s 24 rows asks tasks.list once and lists the viewer\'s Tasks (the newest due once it is tall enough)', async () => {
    const t = tag();
    await taskFor('Acme', SAM, `Sam books the hall ${t}`);
    const out: Record<string, string> = {};
    for (const rows of [4, 12, 24]) {
      const d = await made(SAM, `Tall ${rows} ${t}`, [live('my-tasks', { x: 0, y: 0, w: 6, h: rows })]);
      const { page: p, trace } = await dashboardPage(SAM, d.id);
      const tile = p.getByTestId('home-tasks');
      const want = rows === 4 ? tile.locator('li').first() : tile.getByText(`Sam books the hall ${t}`);
      const own = await shows(want);
      out[rows] = own ? 'listed' : `missing; the tile says "${await text(tile)}", skeletons ${await tile.locator('[aria-busy="true"]').count()}; ${trace()}`;
      await p.close();
    }
    expect(out).toEqual({ 4: 'listed', 12: 'listed', 24: 'listed' });
  });
});

describe('Needs attention', () => {
  it('Home shows no Needs attention items while the top bar still lists them', async () => {
    const who = 'Acme Admin';
    const items = async () => ok<{ items: { id: string; title?: string }[] }>(await rest(who).call('needs-attention.list', {}), 'Needs attention').items;
    const contactId = ok<{ id: string }>(await rest(who).call('contacts.create', { firstName: 'Philippa', lastName: 'Ormsby', email: `philippa-${tag()}@example.com` }), 'adding Philippa').id;
    const asked = await h.assistant(who, { subAccount: 'Acme' }).driver('mcp').call('contacts.erase', { id: contactId });
    expect(code(asked), `the assistant's erase waits for a person: ${why(asked)}`).not.toBe('ok');
    const waiting = (await until(async () => {
      const now = await items();
      return now.length > 0 ? now : null;
    })) ?? [];
    expect(waiting.length, 'something waits in Acme for its Admin').toBeGreaterThan(0);
    const { page: p, sent } = await page(who, 'Acme', 'home');
    const mark = p.getByTestId('needs-attention');
    expect(await shows(mark.getByText(String(waiting.length), { exact: true })), `the top bar counts ${waiting.length}: ${await text(mark)}`).toBe(true);
    await settled(sent, 2_000);
    const home = p.getByTestId('module-home');
    expect({
      panel: await p.getByTestId('home-needs-attention').count(),
      listOnHome: await home.getByTestId('needs-attention-list').count(),
      nothingLine: await home.getByText(/nothing needs you/i).count(),
    }).toEqual({ panel: 0, listOnHome: 0, nothingLine: 0 });
    await mark.click({ timeout: WAIT });
    const list = p.getByRole('dialog').getByTestId('needs-attention-list');
    expect(await shows(list), 'the top bar opens its list').toBe(true);
    expect(await list.locator('li').count()).toBe(waiting.length);
  });
});

describe("Reporting's migration 0016 over dashboards saved before it", () => {
  const MIGRATION = path.join(workspaceRoot(), 'packages/modules/reporting/migrations/0016_business_overview_lists.sql');
  const migrate = async () => {
    await h.pools.migrator.query(readFileSync(MIGRATION, 'utf8'));
  };
  const before = async (subAccount: string, name: string, widgets: unknown[], deleted = false): Promise<string> => {
    const id = randomUUID();
    const place = h.world.subAccount(subAccount);
    await h.pools.migrator.query(
      'INSERT INTO report_dashboards (sub_account_id, account_id, id, name, owner_id, widgets, version, deleted_at) VALUES ($1, $2, $3, $4, $5, $6::jsonb, 3, $7)',
      [place.id, place.accountId, id, name, userId(OWNER), JSON.stringify(widgets), deleted ? new Date().toISOString() : null],
    );
    return id;
  };
  const stored = (type: string, title: string | null, metric: string | null, layout: Layout) => ({
    id: randomUUID(),
    type,
    title,
    metric,
    period: null,
    compare: type === 'number',
    breakdowns: [],
    filter: null,
    riseIsGood: true,
    columns: [],
    text: null,
    imageFileId: null,
    embed: null,
    layout,
  });
  const row = async (id: string) =>
    (await h.pools.migrator.query<{ name: string; version: string; widgets: Widget[] }>('SELECT name, version, widgets FROM report_dashboards WHERE id = $1', [id])).rows[0];

  it('gives each Sub-account\'s Business overview the three lists across the top from its own widgets, once, and leaves every other dashboard alone', async () => {
    const acmeWidgets = [stored('number', 'New contacts', 'contacts.new', { x: 0, y: 0, w: 3, h: 2 }), stored('line', 'Trend', 'contacts.new', { x: 3, y: 0, w: 9, h: 4 })];
    const birchWidgets = [stored('number', 'Collected', 'payments.collected', { x: 0, y: 2, w: 3, h: 2 })];
    const acme = await before('Acme', 'Business overview', acmeWidgets);
    const birch = await before('Birch', 'Business overview', birchWidgets);
    const renamed = await before('Acme', 'Business overview (old)', acmeWidgets.map((w) => ({ ...w, id: randomUUID() })));
    const lower = await before('Acme', 'business overview', acmeWidgets.map((w) => ({ ...w, id: randomUUID() })));
    const trashed = await before('Acme', 'Business overview', acmeWidgets.map((w) => ({ ...w, id: randomUUID() })), true);
    const hasOne = await before('Acme', 'Business overview', [stored('my-tasks', null, null, { x: 0, y: 0, w: 4, h: 4 }), ...acmeWidgets.map((w) => ({ ...w, id: randomUUID() }))]);
    const untouched = [renamed, lower, trashed, hasOne];
    const was = await Promise.all(untouched.map(row));

    await migrate();
    const live3 = (r: Awaited<ReturnType<typeof row>>) => (r?.widgets ?? []).slice(0, 3).map((w) => [w.type, w.title, w.metric, w.layout]);
    const top = [
      ['upcoming-bookings', null, null, { x: 0, y: 0, w: 4, h: 4 }],
      ['unread-conversations', null, null, { x: 4, y: 0, w: 4, h: 4 }],
      ['my-tasks', null, null, { x: 8, y: 0, w: 4, h: 4 }],
    ];
    const a = await row(acme);
    const b = await row(birch);
    expect({ version: a?.version, top: live3(a), rest: a?.widgets.slice(3) }).toEqual({ version: '4', top, rest: acmeWidgets.map((w) => ({ ...w, layout: { ...w.layout, y: w.layout.y + 4 } })) });
    expect({ version: b?.version, top: live3(b), rest: b?.widgets.slice(3) }).toEqual({ version: '4', top, rest: birchWidgets.map((w) => ({ ...w, layout: { ...w.layout, y: w.layout.y + 4 } })) });
    expect(new Set([...(a?.widgets ?? []), ...(b?.widgets ?? [])].map((w) => w.id)).size, 'every widget id is its own').toBe(5 + 4);
    expect(await Promise.all(untouched.map(row)), 'renamed, lower-case, trashed and already-listing dashboards are untouched').toEqual(was);

    const once = await Promise.all([acme, birch, ...untouched].map(row));
    await migrate();
    expect(await Promise.all([acme, birch, ...untouched].map(row))).toEqual(once);

    const { dashboard, figures } = await opened(OWNER, acme);
    expect(figures.filter((f) => f.state === 'static').length).toBe(3);
    const reversed = [...dashboard.widgets].reverse();
    const arranged = await rest(OWNER).call('dashboards.update', { id: acme, version: dashboard.version, widgets: reversed.map((w) => ({ id: w.id, type: w.type, layout: w.layout })) });
    expect(code(arranged), why(arranged)).toBe('ok');
    expect(code(await rest('Birch Admin', 'Birch').call('dashboards.get', { id: acme }))).toBe('not_found');
  });

  it('regression: a Business overview with no room for three more (58 widgets or more) is left as it was, and one of 57 gets them and reaches 60; both can still be arranged and have a widget removed', async () => {
    const tiles = (n: number) => Array.from({ length: n }, (_, i) => stored('number', `Tile ${i + 1}`, 'contacts.new', { x: (i % 4) * 3, y: Math.floor(i / 4) * 3, w: 3, h: 3 }));
    const full = await before('Acme', 'Business overview', tiles(59));
    const roomy = await before('Acme', 'Business overview', tiles(57));
    const fullWas = await row(full);
    await migrate();
    const fullNow = await row(full);
    const out: Record<string, unknown> = { full: { same: JSON.stringify(fullNow) === JSON.stringify(fullWas), widgets: fullNow?.widgets.length } };
    for (const [name, id] of [['full', full], ['roomy', roomy]] as const) {
      const { dashboard } = await opened(OWNER, id);
      const moved = await rest(OWNER).call('dashboards.update', { id, version: dashboard.version, widgets: [...dashboard.widgets].reverse().map((w) => ({ id: w.id, type: w.type, layout: w.layout })) });
      const version = moved.ok ? (moved.data as { version: number }).version : dashboard.version;
      const removed = await rest(OWNER).call('dashboards.update', { id, version, widgets: [...dashboard.widgets].reverse().slice(1).map((w) => ({ id: w.id, type: w.type, layout: w.layout })) });
      out[name] = { ...(out[name] as object), opened: dashboard.widgets.length, moved: code(moved), removed: code(removed), said: moved.ok && removed.ok ? '' : `${why(moved)} / ${why(removed)}` };
    }
    expect(out).toEqual({
      full: { same: true, widgets: 59, opened: 59, moved: 'ok', removed: 'ok', said: '' },
      roomy: { opened: 60, moved: 'ok', removed: 'ok', said: '' },
    });
  });
});

it('keeps the previously selected dashboard while a template save is in flight and reloads the new widget IDs after it finishes', async () => {
  const t = tag();
  const previous = await made(SAM, `Daily tasks ${t}`, [live('my-tasks', { x: 0, y: 0, w: 4, h: 4 })]);
  const source = await made(SAM, `Weekly panels ${t}`, [
    live('my-tasks', { x: 0, y: 0, w: 4, h: 4 }),
    live('upcoming-bookings', { x: 4, y: 0, w: 4, h: 4 }),
  ]);
  const template = `Weekly template ${t}`;
  const title = `My new overview ${t}`;
  ok(await rest(SAM).call('dashboard-templates.create', { name: template, dashboardId: source.id }), 'save the template');
  const { page: p } = await dashboardPage(SAM, previous.id);
  let release = () => {};
  const released = new Promise<void>((resolve) => { release = resolve; });
  let saved = false;
  try {
    await p.route('**/api/dashboards/create', async (route) => {
      const response = await route.fetch();
      saved = response.ok();
      await released;
      await route.fulfill({ response });
    });
    await p.getByTestId('new-dashboard').click();
    await p.getByTestId('dashboard-template-browse').click();
    await library(p, 'template');
    await choose(p, 'template', template);
    await p.getByTestId('dashboard-name').fill(title);
    await p.getByTestId('dashboard-create').click();
    await expect.poll(() => saved, { timeout: WAIT }).toBe(true);
    expect(new URL(p.url()).searchParams.get('dashboard')).toBe(previous.id);
    expect(await order(p)).toEqual(ids(previous));

    release();
    await p.waitForURL((url) => {
      const selected = url.searchParams.get('dashboard');
      return selected !== null && selected !== previous.id;
    });
    const selected = new URL(p.url()).searchParams.get('dashboard');
    if (!selected) throw new Error('The new dashboard has no selected id');
    const { dashboard } = await opened(SAM, selected);
    expect(dashboard.name).toBe(title);
    expect(dashboard.widgets.map((widget) => widget.type)).toEqual(['my-tasks', 'upcoming-bookings']);
    await p.reload();
    await expect.poll(() => order(p), { timeout: WAIT }).toEqual(ids(dashboard));
    expect(await p.getByTestId('dashboard-select').innerText()).toContain(title);
  } finally {
    release();
    await p.context().close();
  }
}, 180_000);
