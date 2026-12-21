// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { Harness } from '../../tests/src/boot.ts';
import type { BrowserPage } from '../../tests/src/browser.ts';
import type { BindingFile, Bindings, Expect } from '../../tests/src/acceptance/types.ts';
import { ADMIN, OWNER, done, forbidden, rest, userId } from '../_support/steps.ts';
import { P } from '../_support/platform.ts';
import type { In } from '../contracts/shared.ts';
import { CONTACT_TOOLS, KIM, M, USER, dbNow, newContacts, stepTag } from './helpers.ts';

const ACME_USER = 'Acme User';
const TEMPLATE = 'Business overview';
const WAIT = 30_000;

const ROLE_TOOLS = ['roles.list', 'roles.create', 'users.role.set'];

export const uses: BindingFile['uses'] = {
  'reporting.dashboard.default-view.ac1': [...CONTACT_TOOLS, 'dashboards.list', 'metrics.query'],
  'reporting.dashboard.default-view.ac2': ['dashboards.list'],
  'reporting.dashboard.default-view.ac3': ['dashboards.list', 'dashboards.get', 'dashboards.delete'],
  'reporting.dashboard.default-view.ac4': [...ROLE_TOOLS, 'dashboards.list', 'session.get'],
  'reporting.dashboard.default-view.ac5': [...ROLE_TOOLS, 'dashboards.list', 'session.get'],
};

interface Sent {
  method: string;
  tool: string;
  url: URL;
  body: string;
}

interface Opened {
  page: BrowserPage;
  sent: Sent[];
  may: string[][];
}

async function home(h: Harness, who: string): Promise<Opened> {
  const browser = await h.browser();
  const page = await browser.page({ as: who, subAccount: 'Acme' });
  const sent: Sent[] = [];
  const may: string[][] = [];
  const api = `${browser.origin}/api/`;
  page.on('request', (r) => {
    if (!r.url().startsWith(api)) return;
    const url = new URL(r.url());
    sent.push({ method: r.method(), tool: url.pathname.replace(/^\/api\//, '').split('/').join('.'), url, body: r.postData() ?? '' });
  });
  page.on('response', (r) => {
    if (!r.url().startsWith(`${api}session/get`)) return;
    if (!new URL(r.url()).searchParams.getAll('tools').includes('dashboards.create')) return;
    void r.json().then(
      (body: { data?: { may?: string[] } }) => void may.push(body.data?.may ?? []),
      () => void may.push([]),
    );
  });
  await page.goto(browser.path('Acme', 'home'));
  return { page, sent, may };
}

function writes(sent: readonly Sent[]): string[] {
  return sent.filter((s) => s.method !== 'GET').map((s) => `${s.method} ${s.tool}`);
}

async function settled(sent: readonly Sent[], quiet = 1_500): Promise<void> {
  let count = -1;
  let since = Date.now();
  const until = Date.now() + 20_000;
  while (Date.now() < until) {
    if (sent.length !== count) {
      count = sent.length;
      since = Date.now();
    } else if (Date.now() - since >= quiet) return;
    await new Promise((resolve) => setTimeout(resolve, 100));
  }
}

async function controlsKnown(opened: Opened): Promise<string[] | null> {
  const until = Date.now() + WAIT;
  while (Date.now() < until) {
    const answer = opened.may.at(-1);
    if (answer) return answer;
    await new Promise((resolve) => setTimeout(resolve, 100));
  }
  return null;
}

async function bodyText(page: BrowserPage): Promise<string> {
  return (await page.locator('body').innerText().catch(() => '')).replace(/\s+/g, ' ').slice(0, 400);
}

function shows(locator: ReturnType<BrowserPage['locator']>, ms = WAIT): Promise<boolean> {
  return locator.waitFor({ state: 'visible', timeout: ms }).then(
    () => true,
    () => false,
  );
}

async function drawn(page: BrowserPage, expect: Expect, what: string): Promise<number> {
  const grid = page.getByTestId('dashboard-grid');
  const ready = await shows(grid.locator('[data-testid="kpi-value"]').first());
  expect.ok(ready, `${what}: the widgets are drawn with their figures; the page shows "${await bodyText(page)}"`);
  expect.equal((await page.getByTestId('dashboard-select').innerText()).trim(), TEMPLATE, `${what}: the dashboard shown is '${TEMPLATE}'`);
  return grid.locator(':scope > *').count();
}

async function allDrawn(page: BrowserPage, sent: readonly Sent[]): Promise<number> {
  const tiles = page.getByTestId('dashboard-grid').locator(':scope > *');
  const until = Date.now() + WAIT;
  for (;;) {
    const count = await tiles.count();
    const asked = lastPreview(sent)?.widgets.length ?? -1;
    if (count === asked || Date.now() > until) return count;
    await new Promise((resolve) => setTimeout(resolve, 100));
  }
}

type Named = { type: string; metric?: string | null | undefined; title?: string | null | undefined };
const sameWidget = (a: Named) => (b: Named) =>
  a.type === b.type && (a.metric ?? null) === (b.metric ?? null) && (a.title ?? null) === (b.title ?? null);

async function controls(page: BrowserPage): Promise<Record<string, number>> {
  const out: Record<string, number> = {};
  for (const id of ['add-widget', 'new-dashboard', 'dashboard-menu', 'arrangeable-widget']) out[id] = await page.getByTestId(id).count();
  return out;
}

function lastPreview(sent: readonly Sent[]): { widgets: ReturnType<typeof M.WidgetInput.parse>[]; period: unknown; quick: unknown } | null {
  const ask = sent.filter((s) => s.tool === 'dashboards.preview').at(-1);
  if (!ask) return null;
  const json = (name: string): unknown => {
    const value = ask.url.searchParams.get(name);
    return value === null ? undefined : (JSON.parse(value) as unknown);
  };
  return { widgets: ask.url.searchParams.getAll('widgets').map((w) => M.WidgetInput.parse(JSON.parse(w))), period: json('period'), quick: json('quick') };
}

function previewAsking(page: BrowserPage, name: 'period' | 'quick', text: string): Promise<boolean> {
  return page
    .waitForRequest((r) => r.url().includes('/api/dashboards/preview') && (new URL(r.url()).searchParams.get(name) ?? '').includes(text), { timeout: WAIT })
    .then(
      () => true,
      () => false,
    );
}

async function pickPeriod(page: BrowserPage, label: string): Promise<void> {
  await page.getByTestId('report-period').click({ timeout: WAIT });
  await page.getByRole('option', { name: label, exact: true }).click({ timeout: WAIT });
}

async function rows(h: Harness): Promise<{ id: string; name: string; ownerId: string | null }[]> {
  const { rows: found } = await h.pools.migrator.query<{ id: string; name: string; ownerId: string | null }>(
    'SELECT id, name, owner_id AS "ownerId" FROM report_dashboards WHERE sub_account_id = $1 ORDER BY created_at',
    [h.world.subAccount('Acme').id],
  );
  return found;
}

async function entriesBy(h: Harness, who: string, since: Date): Promise<string[]> {
  const { rows: found } = await h.pools.migrator.query<{ action: string }>('SELECT action FROM activity_log WHERE principal_id = $1 AND at >= $2 ORDER BY at', [userId(h, who), since]);
  return found.map((r) => r.action);
}

async function listed(h: Harness, expect: Expect, who: string, what: string) {
  return (await done(expect, rest(h, who), M.DashboardList, {}, what)).dashboards;
}

async function acmeRole(h: Harness, expect: Expect, name: string, rights: In<typeof P.RoleCreate>['rights']): Promise<string> {
  const found = (await done(expect, rest(h, ADMIN), P.RoleList, {}, "listing Acme's Roles")).roles.find((r) => r.name === name);
  if (found) return found.id;
  return (await done(expect, rest(h, ADMIN), P.RoleCreate, { name, rights }, `Acme's Admin making the Role '${name}'`)).id;
}

async function asAcmeUserWith<T>(h: Harness, expect: Expect, roleId: string, fn: () => Promise<T>): Promise<T> {
  await done(expect, rest(h, ADMIN), P.UsersRoleSet, { userId: userId(h, ACME_USER), role: { roleId } }, `giving ${ACME_USER} the step's Role`);
  try {
    return await fn();
  } finally {
    await rest(h, ADMIN).call(P.UsersRoleSet.name, { userId: userId(h, ACME_USER), role: { builtIn: 'user' } });
  }
}

const VIEW: ['view'] = ['view'];

export const pending: BindingFile['pending'] = {};

export default {
  'reporting.dashboard.default-view.ac1': async ({ h, expect }) => {
    expect.equal(await listed(h, expect, USER, 'Sam lists his dashboards first'), [], 'Sam has no dashboard he may open in Acme');
    const before = await rows(h);
    const period = { preset: 'last-30-days' } as const;
    const count = async (what: string) => {
      const value = (await done(expect, rest(h, USER), M.MetricQuery, { metric: M.METRICS.newContacts, period }, what)).total.value;
      if (value === null) throw new Error(`${what}: no figure`);
      return value;
    };
    const was = await count('new Contacts in the last 30 days before the step adds any');
    await newContacts(h, expect, 3, stepTag('overview'), { who: OWNER });
    const now = await count('new Contacts in the last 30 days, the three included');
    expect.equal(now - was, 3, 'the metrics count the three Contacts added');

    const { page, sent } = await home(h, USER);
    await drawn(page, expect, 'Sam opens Home');
    const widgets = await allDrawn(page, sent);
    const asked = lastPreview(sent);
    if (!asked) throw new Error(`the page drew the dashboard without asking dashboards.preview; it sent ${sent.map((s) => s.tool).join(', ')}`);
    expect.ok(widgets > 0 && widgets === asked.widgets.length, `every widget the page asked for is drawn (${widgets} drawn, ${asked.widgets.length} asked)`);
    expect.equal(asked.period, period, 'the template is drawn for the screen\'s period, the last 30 days');
    const newOnes = asked.widgets.find((w) => w.metric === M.METRICS.newContacts && w.type === 'number');
    if (!newOnes?.title) throw new Error(`the template has no number widget of new Contacts: ${JSON.stringify(asked.widgets).slice(0, 400)}`);
    const tile = page.locator('[data-slot="kpi"]').filter({ has: page.getByText(newOnes.title, { exact: true }) }).first();
    const figure = Number(((await tile.getByTestId('kpi-value').innerText()) || '').replace(/[^\d]/g, ''));
    expect.equal(figure, now, `the '${newOnes.title}' tile shows the figure the metrics answer for Sam, the three included`);
    expect.equal(writes(sent), [], 'opening the page sends only reads');

    const preview = await done(expect, rest(h, USER), M.DashboardPreview, { widgets: asked.widgets, period }, 'dashboards.preview with the same widgets');
    expect.equal(preview.figures.length, asked.widgets.length, 'it answers one figure per widget');
    expect.equal(
      preview.figures.map((f) => f.widgetId).sort(),
      preview.widgets.map((w) => w.id).sort(),
      'each figure names one of the widgets it drew',
    );
    const index = asked.widgets.indexOf(newOnes);
    const answered = preview.figures.find((f) => f.widgetId === preview.widgets[index]?.id);
    expect.equal(answered?.result?.total.value, now, 'its new Contacts figure is the same');

    expect.equal(await listed(h, expect, USER, 'Sam lists his dashboards after'), [], 'Sam still has no dashboard');
    expect.equal(await rows(h), before, 'and no dashboard is saved in Acme');
  },

  'reporting.dashboard.default-view.ac2': async ({ h, expect }) => {
    expect.equal(await listed(h, expect, KIM, 'Kim lists her dashboards first'), [], 'Kim has no dashboard she may open in Acme');
    const before = await rows(h);
    const since = await dbNow(h);
    const { page, sent } = await home(h, KIM);
    await drawn(page, expect, 'Kim opens Home');

    const byPeriod = previewAsking(page, 'period', 'last-7-days');
    await pickPeriod(page, 'Last 7 days');
    expect.ok(await byPeriod, 'picking Last 7 days draws the widgets again for that period');
    const bySource = previewAsking(page, 'quick', '"source":"ads"');
    await page.getByTestId('dashboard-filter').focus({ timeout: WAIT });
    await page.keyboard.press('Enter');
    await page.getByTestId('filter-source').fill('ads');
    await page.getByTestId('filter-source').press('Enter');
    expect.ok(await bySource, "filtering by the source 'ads' draws them again with that filter");
    const chip = page.getByTestId('filter-chip-source');
    expect.ok(await shows(chip), `the source filter shows as a chip; the page shows "${await bodyText(page)}"`);
    expect.ok((await chip.innerText()).includes('ads'), "the chip names the source 'ads'");
    expect.equal(await chip.getByRole('button', { name: 'Remove the Source filter' }).count(), 1, 'and it can be removed');
    await drawn(page, expect, 'with the period and the filter set');
    await settled(sent);

    expect.equal(writes(sent), [], 'the page sends only reads');
    expect.equal(await listed(h, expect, KIM, 'Kim lists her dashboards after'), [], 'Kim still has no dashboard');
    expect.equal(await rows(h), before, 'no dashboard is saved in Acme');
    expect.equal(await entriesBy(h, KIM, since), [], 'the Activity log holds no entry by Kim');
  },

  'reporting.dashboard.default-view.ac3': async ({ h, expect }) => {
    expect.equal(await listed(h, expect, USER, 'Sam lists his dashboards first'), [], 'Sam has no dashboard he may open in Acme');
    expect.equal(await listed(h, expect, KIM, 'Kim lists her dashboards first'), [], 'Kim has none either');
    const before = await rows(h);
    const since = await dbNow(h);
    try {
      const sams = await home(h, USER);
      const { page, sent } = sams;
      await drawn(page, expect, 'Sam opens Home');
      const widgets = await allDrawn(page, sent);
      const asked = lastPreview(sent);
      expect.equal(widgets, asked?.widgets.length ?? -1, 'every widget the page asked for is drawn');
      const head = asked?.widgets[0];
      if (!head) throw new Error('the page drew the template without asking dashboards.preview');
      const may = await controlsKnown(sams);
      expect.ok(may?.includes('dashboards.create'), `the screen is told Sam may create dashboards (session.get answers ${JSON.stringify(may)})`);
      const first = page.getByTestId('arrangeable-widget').first();
      expect.ok(await shows(first), `the drawn template's widgets can be moved; the page shows "${await bodyText(page)}"`);
      expect.equal(await controls(page), { 'add-widget': 1, 'new-dashboard': 1, 'dashboard-menu': 1, 'arrangeable-widget': widgets }, 'Sam is offered every edit control');
      expect.equal(await page.getByTestId('export').count(), 0, 'and no Export while nothing is saved');
      const title = ((await first.getAttribute('aria-label')) ?? '').replace(/^Widget /, '');

      await first.focus();
      await page.keyboard.press('Alt+ArrowRight');
      await page.keyboard.press('Alt+ArrowRight');
      expect.ok(await shows(page.getByTestId('export')), `Export shows once the dashboard is saved; the page shows "${await bodyText(page)}"`);
      await settled(sent);

      const posted = sent.filter((s) => s.method !== 'GET');
      const creates = posted.filter((s) => s.tool === 'dashboards.create');
      const updates = posted.filter((s) => s.tool === 'dashboards.update');
      expect.equal(creates.length, 1, `the two presses send exactly one dashboards.create (the page sent ${writes(sent).join(', ')})`);
      expect.equal(posted.length - creates.length - updates.length, 0, `and nothing but the create and the move (${writes(sent).join(', ')})`);

      const mine = await listed(h, expect, USER, 'Sam lists his dashboards after');
      expect.equal(mine.map((d) => [d.name, d.access]), [[TEMPLATE, 'owner']], `Sam now has one dashboard, '${TEMPLATE}', his own`);
      const saved = mine[0];
      if (!saved) throw new Error('no dashboard saved');
      expect.ok(updates.length >= 1, 'the move is sent');
      expect.equal(
        updates.map((u) => (JSON.parse(u.body) as { id?: string }).id),
        updates.map(() => saved.id),
        'each move is made on the saved dashboard',
      );
      const board = (await done(expect, rest(h, USER), M.DashboardGet, { id: saved.id }, 'Sam opens the saved dashboard')).dashboard;
      expect.equal(board.widgets.length, widgets, 'it holds every widget the template drew');
      expect.equal(board.widgets.findIndex(sameWidget(head)), updates.length, `its first widget, '${title}', comes ${updates.length} place(s) later, one per move sent`);

      const added = (await rows(h)).filter((r) => !before.some((b) => b.id === r.id));
      expect.equal(added.map((r) => [r.id, r.name, r.ownerId]), [[saved.id, TEMPLATE, userId(h, USER)]], 'Acme holds one new dashboard row, owned by Sam');
      expect.equal((await entriesBy(h, USER, since)).filter((a) => a === 'dashboards.create'), ['dashboards.create'], 'the Activity log holds one dashboards.create by Sam');

      expect.equal(await listed(h, expect, KIM, 'Kim lists her dashboards'), [], 'Kim still has no dashboard: the saved one is private to Sam');
      const kim = await home(h, KIM);
      await drawn(kim.page, expect, 'Kim opens Home');
      expect.equal(await kim.page.getByTestId('export').count(), 0, 'and she sees the template drawn, unsaved, with no Export');
    } finally {
      const left = await rest(h, USER).call(M.DashboardList.name, {});
      if (left.ok) for (const d of (left.data as { dashboards: { id: string }[] }).dashboards) await rest(h, USER).call(M.DashboardDelete.name, { id: d.id });
    }
  },

  'reporting.dashboard.default-view.ac4': async ({ h, expect }) => {
    const roleId = await acmeRole(h, expect, 'Report viewer', { reporting: VIEW, contacts: VIEW, opportunities: VIEW, payments: VIEW, conversations: VIEW, calendars: VIEW });
    await asAcmeUserWith(h, expect, roleId, async () => {
      expect.equal(await listed(h, expect, ACME_USER, `${ACME_USER} lists their dashboards first`), [], `${ACME_USER} has no dashboard in Acme`);
      const before = await rows(h);
      const since = await dbNow(h);
      const theirs = await home(h, ACME_USER);
      const { page, sent } = theirs;
      await drawn(page, expect, `${ACME_USER} opens Home`);
      const may = await controlsKnown(theirs);
      expect.ok(may !== null && may.includes('dashboards.list') && !may.includes('dashboards.create'), `the Role may list dashboards but not create them (session.get answers ${JSON.stringify(may)})`);
      await page.waitForTimeout(1_000);
      expect.equal(await controls(page), { 'add-widget': 0, 'new-dashboard': 0, 'dashboard-menu': 0, 'arrangeable-widget': 0 }, 'the template is drawn with no edit control');

      await page.getByTestId('dashboard-grid').locator(':scope > *').first().focus();
      await page.keyboard.press('Alt+ArrowRight');
      const byPeriod = previewAsking(page, 'period', 'last-7-days');
      await pickPeriod(page, 'Last 7 days');
      expect.ok(await byPeriod, 'changing the period draws the widgets again for it');
      await settled(sent);
      expect.equal(writes(sent), [], 'the page sends only reads');

      forbidden(expect, await rest(h, ACME_USER).call(M.DashboardCreate.name, { name: TEMPLATE }), `${ACME_USER} creating a dashboard`);
      expect.equal(await rows(h), before, 'no dashboard is saved in Acme');
      expect.equal(await listed(h, expect, ACME_USER, `${ACME_USER} lists their dashboards after`), [], `${ACME_USER} still has none`);
      expect.equal(await entriesBy(h, ACME_USER, since), [], `the Activity log holds no entry by ${ACME_USER}`);
    });
  },

  'reporting.dashboard.default-view.ac5': async ({ h, expect }) => {
    const roleId = await acmeRole(h, expect, 'Front office', { contacts: VIEW, opportunities: VIEW, conversations: VIEW, calendars: VIEW });
    await asAcmeUserWith(h, expect, roleId, async () => {
      const asked = expect.done<{ may?: string[] }>(await rest(h, ACME_USER).call(P.SessionGet.name, { tools: ['dashboards.list', 'dashboards.create'] }), `${ACME_USER} asks what they may call`);
      expect.equal(asked.may ?? null, [], `the Role may neither list nor create dashboards (session.get answers ${JSON.stringify(asked.may)})`);
      const before = await rows(h);
      const theirs = await home(h, ACME_USER);
      const { page, sent } = theirs;
      const known = await controlsKnown(theirs);
      expect.ok(known !== null && !known.includes('dashboards.list'), `the screen asks what the Role may call and is told it may not list dashboards (${JSON.stringify(known)})`);
      await settled(sent, 2_000);
      const screen = await bodyText(page);
      expect.ok(screen.length > 0, 'the screen is drawn');
      expect.equal(
        {
          picker: await page.getByTestId('dashboard-select').count(),
          grid: await page.getByTestId('dashboard-grid').count(),
          tiles: await page.locator('[data-slot="kpi"]').count(),
        },
        { picker: 0, grid: 0, tiles: 0 },
        `no dashboard or widget is drawn; the page shows "${screen}"`,
      );
      expect.equal(
        { alerts: await page.locator('[data-slot="notice"][role="alert"]').count(), toasts: await page.locator('[data-slot="toast"]').count(), readError: (await page.getByTestId('read-no-access').count()) + (await page.getByText("Settings didn't load").count()) },
        { alerts: 0, toasts: 0, readError: 0 },
        `and no error shows; the page shows "${screen}"`,
      );
      expect.equal(writes(sent), [], 'the page sends only reads');
      forbidden(expect, await rest(h, ACME_USER).call(M.DashboardList.name, {}), `${ACME_USER} listing dashboards`);
      expect.equal(await rows(h), before, 'nothing is saved');
    });
  },
} satisfies Bindings;

export const failing: Bindings = {};
