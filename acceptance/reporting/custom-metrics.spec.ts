// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { Harness } from '../../tests/src/boot.ts';
import type { BindingFile, Bindings, Expect } from '../../tests/src/acceptance/types.ts';
import { ADMIN, BIRCH_ADMIN, addedEarlier, done, entries, field, forbidden, mentions, poll, refused, rest, undoLast, withRole } from '../_support/steps.ts';
import { CONTACT_TOOLS, HIDES_BUDGET_REPORTING, KIM, M, UNDO_TOOLS, USER, dbNow, figureOf, newContacts, query, settles, stepTag, tagged, total, window, withoutReporting } from './helpers.ts';
import { shows, toastSaying, undoInToast } from './web.ts';

const FIELD_TOOLS = ['custom-fields.list', 'custom-fields.create'];
const SETUP = [...CONTACT_TOOLS, ...FIELD_TOOLS];

export const uses: BindingFile['uses'] = {
  'reporting.metric.custom.ac1': [...SETUP, 'metrics.list', 'metrics.query'],
  'reporting.metric.custom.ac2': SETUP,
  'reporting.metric.custom.ac3': SETUP,
  'reporting.metric.custom.ac4': [...SETUP, 'metrics.query'],
  'reporting.metric.custom.ac5': [...SETUP, 'dashboards.create', 'dashboards.get', ...UNDO_TOOLS],
  'reporting.metric.custom.ac6': [...SETUP, 'metrics.list', 'metrics.query'],
  'reporting.metric.custom.ac7': [...SETUP, ...UNDO_TOOLS, 'metrics.query', 'metrics.list'],
  'reporting.metric.custom.ac8': [...SETUP, 'metrics.query'],
};


const UNIT = 1_000_000;

async function metricsPage(h: Harness) {
  const browser = await h.browser();
  const page = await browser.page({ as: ADMIN, subAccount: 'Acme' });
  await page.goto(browser.path('Acme', 'settings/custom-metrics'));
  await page.getByTestId('custom-metrics').waitFor({ state: 'visible', timeout: 20_000 });
  return page;
}

async function budgetMetric(h: Harness, expect: Expect, tag: string, who = ADMIN, subAccount = 'Acme') {
  await field(h, expect, 'Budget', subAccount);
  return done(
    expect,
    rest(h, who, subAccount),
    M.CustomMetricCreate,
    { name: `${tag} budget`, kind: 'sum', over: 'contact', field: 'budget', filter: tagged(tag), dateBy: 'createdAt' },
    `defining the ${tag} budget Metric`,
  );
}

async function budgets(h: Harness, expect: Expect, tag: string, amounts: readonly number[] = [100, 200, 300]) {
  await field(h, expect, 'Budget');
  return window(h, async () => {
    for (const budget of amounts) await newContacts(h, expect, 1, tag, { fields: { budget } });
  });
}

export default {
  'reporting.metric.custom.ac1': async ({ h, expect }) => {
    const vip = stepTag('vip');
    const { period } = await budgets(h, expect, vip);
    const name = `${vip} budget`;
    const page = await metricsPage(h);
    await page.getByTestId('custom-metric-new').click();
    await page.getByTestId('metric-name').fill(name);
    await page.getByTestId('metric-kind').click();
    await page.getByRole('option', { name: 'Adds up a field' }).click();
    await page.getByTestId('metric-field').click();
    await page.getByRole('option', { name: 'Budget', exact: true }).click();
    await page.getByTestId('metric-tag').fill(vip);
    await page.getByTestId('custom-metric-save').click();
    expect.ok((await toastSaying(page, `Created ${name}`)) !== null, 'the Admin defines the Metric on the web');
    const listed = (await done(expect, rest(h, ADMIN), M.MetricList, {}, 'listing Metrics')).metrics.find((m) => m.custom?.name === name)?.custom;
    if (!listed) throw new Error(`the web made no Metric named ${name}`);
    const metric = listed;
    expect.equal([metric.kind, metric.field, metric.key], ['sum', 'budget', `custom:${metric.id}`], "it sums Budget, and the Metric's key is custom:<id>");
    const read = async () => total(await query(expect, rest(h, ADMIN), { metric: metric.key, period }, 'reading the Metric'));
    expect.equal(await settles(read, (v) => v === 600 * UNIT, 'the Metric to be built'), 600 * UNIT, 'it shows 600');
  },
  'reporting.metric.custom.ac2': async ({ h, expect }) => {
    await field(h, expect, 'Budget');
    await withRole(h, KIM, withoutReporting([]), async () => {
      const outcome = await rest(h, KIM).call(M.CustomMetricCreate.name, { name: 'budget', kind: 'sum', over: 'contact', field: 'budget' });
      forbidden(expect, outcome, 'defining a Metric without manage settings in Reporting');
    });
  },
  'reporting.metric.custom.ac3': async ({ h, expect }) => {
    const admin = rest(h, ADMIN);
    const rate = await done(expect, admin, M.CustomMetricCreate, { name: `close rate ${stepTag()}`, kind: 'formula', formula: { op: 'ratio', metrics: [M.METRICS.wonRevenue, M.METRICS.newContacts] } }, "defining 'close rate'");
    const outcome = await admin.call(M.CustomMetricUpdate.name, { id: rate.id, formula: { op: 'ratio', metrics: [M.METRICS.wonRevenue, rate.key] } });
    const message = refused(expect, outcome, 'invalid_input', 'changing its formula to divide by itself', 'formula');
    mentions(expect, message, ['itself'], 'saying a Metric cannot refer to itself');
  },
  'reporting.metric.custom.ac4': async ({ h, expect }) => {
    const vip = stepTag('vip');
    const gold = stepTag('gold');
    await field(h, expect, 'Budget');
    const DAY = 86_400_000;
    for (const days of [80, 40, 1]) {
      const made = [...(await newContacts(h, expect, 1, vip, { fields: { budget: 100 } })), ...(await newContacts(h, expect, 1, gold, { fields: { budget: 10 } }))];
      await addedEarlier(h, made.map((c) => c.id), days * DAY);
    }
    const now = (await dbNow(h)).getTime();
    const period = { from: new Date(now - 90 * DAY).toISOString(), to: new Date(now + 60_000).toISOString() };
    const metric = await budgetMetric(h, expect, vip);
    const byDay = async () => {
      const result = await query(expect, rest(h, ADMIN), { metric: metric.key, period, interval: 'day', timeZone: 'UTC' }, 'reading the Metric by day');
      return result.series.filter((s) => (s.value ?? 0) > 0).map((s) => s.value);
    };
    const read = async () => total(await query(expect, rest(h, ADMIN), { metric: metric.key, period, timeZone: 'UTC' }, 'reading the Metric'));
    await settles(read, (v) => v === 300 * UNIT, "the 'vip' budget Metric has its 90 days of figures");
    expect.equal(await byDay(), [100 * UNIT, 100 * UNIT, 100 * UNIT], "'vip' on each of the three days");
    await done(expect, rest(h, ADMIN), M.CustomMetricUpdate, { id: metric.id, filter: tagged(gold) }, "changing its filter to the tag 'gold'");
    await settles(read, (v) => v === 30 * UNIT, "all 90 days to be rebuilt for 'gold'");
    expect.equal(await byDay(), [10 * UNIT, 10 * UNIT, 10 * UNIT], "all 90 days are rebuilt for 'gold'");
    const logged = await entries(h, metric.id);
    expect.ok(logged.some((e) => e.lines.some((l) => JSON.stringify(l.before ?? null).includes(vip))), 'the old version stays in the Activity log');
  },
  'reporting.metric.custom.ac5': async ({ h, expect }) => {
    const metric = await budgetMetric(h, expect, stepTag('vip'));
    const board = await done(expect, rest(h, ADMIN), M.DashboardCreate, { name: 'sales', widgets: [{ type: 'number', metric: metric.key }] }, "the dashboard 'sales' uses the Metric");
    const widget = board.widgets[0];
    if (!widget) throw new Error('no widget');
    const state = async () => {
      const opened = await rest(h, ADMIN).call(M.DashboardGet.name, { id: board.id });
      return opened.ok ? figureOf(M.DashboardGet.output.parse(opened.data), widget.id).state : `refused: ${opened.error.message}`;
    };
    const page = await metricsPage(h);
    const row = page.locator(`[data-testid="custom-metric"][data-key="${metric.key}"]`);
    await row.getByTestId('custom-metric-menu').click({ timeout: 20_000 });
    await page.getByTestId('custom-metric-delete').click();
    expect.ok((await toastSaying(page, /^Deleted /)) !== null, 'deleting the Metric on the web');
    expect.ok(!(await done(expect, rest(h, ADMIN), M.MetricList, {}, 'listing Metrics')).metrics.some((m) => m.key === metric.key), 'it is deleted');
    expect.equal(await state(), 'missing-metric', 'the widget shows the Metric missing');
    expect.ok(await undoInToast(page, /^Deleted /), 'undoing from the toast');
    expect.ok(await shows(row), 'the Metric is back in the list');
    const back = await poll(async () => ((await state()) === 'ok' ? 'ok' : null), 'the widget to show a figure again', 30_000).catch(() => state());
    expect.equal(back, 'ok', 'undo brings it back: the widget shows a figure');
  },
  'reporting.metric.custom.ac6': async ({ h, expect }) => {
    const metric = await budgetMetric(h, expect, stepTag('vip'));
    expect.ok((await done(expect, rest(h, USER), M.MetricList, {}, 'Sam lists Metrics')).metrics.some((m) => m.key === metric.key), 'Sam, who sees Budget, has it listed');
    await withRole(h, KIM, HIDES_BUDGET_REPORTING, async () => {
      const list = await done(expect, rest(h, KIM), M.MetricList, {}, 'Kim lists Metrics');
      expect.ok(!list.metrics.some((m) => m.key === metric.key || m.custom?.id === metric.id), 'it is not listed');
      expect.refused(await rest(h, KIM).call(M.MetricQuery.name, { metric: metric.key, period: { preset: 'today' } }), 'not_found', 'reading it by id is refused as unknown');
    });
  },
  'reporting.metric.custom.ac7': async ({ h, expect }) => {
    const vip = stepTag('vip');
    const gold = stepTag('gold');
    const { period } = await window(h, async () => {
      await budgets(h, expect, vip, [100]);
      await budgets(h, expect, gold, [50]);
    });
    const metric = await budgetMetric(h, expect, vip);
    const read = async () => total(await query(expect, rest(h, ADMIN), { metric: metric.key, period }, 'reading the Metric'));
    await settles(read, (v) => v === 100 * UNIT, "the Metric sums the 'vip' Budget");
    await done(expect, rest(h, ADMIN), M.CustomMetricUpdate, { id: metric.id, filter: tagged(gold) }, "changing the filter to 'gold'");
    await settles(read, (v) => v === 50 * UNIT, "the figures are rebuilt for 'gold'");
    await undoLast(h, expect, rest(h, ADMIN), metric.id, 'undoing the change');
    const back = (await done(expect, rest(h, ADMIN), M.MetricList, { module: 'reporting' }, 'reading the Metric back')).metrics.find((m) => m.custom?.id === metric.id);
    expect.equal(back?.custom?.filter, tagged(vip), 'the previous filter is back');
    await settles(read, (v) => v === 100 * UNIT, 'and the figures are rebuilt to match it');
  },
  'reporting.metric.custom.ac8': async ({ h, expect }) => {
    const metric = await budgetMetric(h, expect, stepTag('vip'));
    const outcome = await rest(h, BIRCH_ADMIN, 'Birch').call(M.MetricQuery.name, { metric: metric.key, period: { preset: 'today' } });
    expect.refused(outcome, 'not_found', "the Admin of Birch reads Acme's Metric by id");
  },
} satisfies Bindings;
