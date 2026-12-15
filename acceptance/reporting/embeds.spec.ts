// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { BindingFile, Bindings } from '../../tests/src/acceptance/types.ts';
import { ADMIN, done, forbidden, mentions, refused, rest, userId, withRole } from '../_support/steps.ts';
import { KIM, M, USER, VIEW_ONLY_REPORTING, dashboard, figureOf, newContactsWidget, stepTag, withoutReporting } from './helpers.ts';
import { dashboardMenu, dashboardPage, toastSaying } from './web.ts';

const PAGE = 'https://example.com/report';

export const uses: BindingFile['uses'] = {
  'reporting.dashboard.embed.ac1': ['dashboards.create', 'dashboards.get'],
  'reporting.dashboard.embed.ac2': ['dashboards.create', 'dashboards.get', 'dashboards.share'],
  'reporting.dashboard.embed.ac3': ['dashboards.create'],
  'reporting.dashboard.embed.ac5': ['dashboards.create', 'dashboards.get', 'dashboards.share'],
  'reporting.dashboard.embed.ac4': ['dashboards.create', 'dashboards.widgets.add'],
  'reporting.dashboard.embed.ac6': ['dashboards.create'],
};

const HOSTILE = `<!doctype html><body><pre id="out"></pre><script>
const got = {};
const tryRead = (name, fn) => { try { const v = fn(); got[name] = v === undefined || v === null || v === '' ? 'empty' : String(v).slice(0, 80); } catch (e) { got[name] = 'blocked'; } };
tryRead('cookie', () => document.cookie);
tryRead('parentCookie', () => parent.document.cookie);
tryRead('parentSession', () => parent.sessionStorage.getItem('madops.session'));
tryRead('parentLocal', () => parent.localStorage.length);
tryRead('ownLocal', () => localStorage.length);
tryRead('widgets', () => parent.document.body.innerText);
tryRead('siblings', () => parent.frames.length > 1 ? parent.frames[0].document.body.innerText : '');
document.getElementById('out').textContent = JSON.stringify(got);
</script></body>`;

async function withEmbed(h: Parameters<typeof dashboard>[0], expect: Parameters<typeof dashboard>[1], who = USER) {
  const board = await dashboard(h, expect, 'sales', [newContactsWidget(stepTag())], who);
  const added = await done(expect, rest(h, who), M.WidgetAdd, { dashboardId: board.id, widget: { type: 'embed', embed: { url: PAGE } } }, 'adding an embed widget');
  const embed = added.widgets.find((w) => w.type === 'embed');
  if (!embed) throw new Error('no embed widget');
  return { board, embed };
}

export default {
  'reporting.dashboard.embed.ac4': async ({ h, expect }) => {
    const { board } = await withEmbed(h, expect);
    const browser = await h.browser();
    const page = await browser.page({ as: USER, subAccount: 'Acme' });
    await page.route(`${PAGE}**`, (route) => route.fulfill({ status: 200, contentType: 'text/html', body: HOSTILE }));
    await page.goto(browser.path('Acme', `home?dashboard=${board.id}`));
    const frame = page.frameLocator('iframe').first();
    const out = await frame.locator('#out').textContent({ timeout: 20_000 }).catch(() => null);
    expect.ok(out !== null && out.length > 2, `the embedded page ran in its frame: ${String(out)}`);
    const got = JSON.parse(out ?? '{}') as Record<string, string>;
    for (const [what, value] of Object.entries(got)) expect.ok(value === 'blocked' || value === 'empty', `the embedded page reads nothing of the app's (${what}: ${value})`);
  },
  'reporting.dashboard.embed.ac1': async ({ h, expect }) => {
    const { board, embed } = await withEmbed(h, expect);
    expect.equal(embed.embed?.url, PAGE, 'the widget holds the https page');
    const figure = figureOf(await done(expect, rest(h, USER), M.DashboardGet, { id: board.id }, 'opening the dashboard'), embed.id);
    const frame = figure.embed;
    if (!frame) throw new Error('the embed widget has no frame');
    const src = new URL(frame.src);
    expect.equal(src.protocol, 'https:', 'the frame loads over https');
    expect.ok(!h.world.brands.some((b) => b.host === src.host), `the frame is on another origin than the app (${src.host})`);
    expect.ok(frame.sandbox.length > 0, 'the frame is sandboxed');
  },
  'reporting.dashboard.embed.ac2': async ({ h, expect }) => {
    const board = await dashboard(h, expect, 'sales', [newContactsWidget(stepTag())]);
    await done(expect, rest(h, USER), M.DashboardShare, { id: board.id, shares: [{ userId: userId(h, KIM), access: 'view' }] }, 'Sam shares it with Kim');
    await withRole(h, KIM, VIEW_ONLY_REPORTING, async () => {
      forbidden(expect, await rest(h, KIM).call(M.WidgetAdd.name, { dashboardId: board.id, widget: { type: 'embed', embed: { url: PAGE } } }), 'Kim adds an embed widget');
    });
  },
  'reporting.dashboard.embed.ac3': async ({ h, expect }) => {
    const board = await dashboard(h, expect, 'sales', [newContactsWidget(stepTag())]);
    const outcome = await rest(h, USER).call(M.WidgetAdd.name, { dashboardId: board.id, widget: { type: 'embed', embed: { url: 'http://example.com/report' } } });
    const message = refused(expect, outcome, 'invalid_input', 'an embed widget for an http page', 'widget.embed');
    mentions(expect, message, ['https'], 'only https pages can be embedded');
  },
  'reporting.dashboard.embed.ac5': async ({ h, expect }) => {
    const { board, embed } = await withEmbed(h, expect, ADMIN);
    await done(expect, rest(h, ADMIN), M.DashboardShare, { id: board.id, wholeSubAccount: 'view' }, 'shared with Acme');
    const passed = async () => figureOf(await done(expect, rest(h, USER), M.DashboardGet, { id: board.id }, 'Sam opens the dashboard'), embed.id).embed?.passed;
    expect.equal(await passed(), null, 'the page received nothing before the setting was on');
    const page = await dashboardPage(h, ADMIN, board.id);
    await dashboardMenu(page, 'dashboard-embeds');
    await page.getByTestId('embeds-pass').click();
    await page.getByTestId('embeds-hosts').fill(new URL(PAGE).hostname);
    await page.getByTestId('dashboard-embeds-dialog-save').click();
    expect.ok((await toastSaying(page, 'Embedded pages saved')) !== null, 'the Admin turns on passing ids and names to the page on the web');
    const acme = h.world.subAccount('Acme');
    expect.equal(await passed(), { userId: userId(h, USER), userName: USER, subAccountId: acme.id, subAccountName: acme.name }, "the page receives Sam's and Acme's ids and names");
  },
  'reporting.dashboard.embed.ac6': async ({ h, expect }) => {
    const board = await dashboard(h, expect, 'sales', [newContactsWidget(stepTag())]);
    await withRole(h, KIM, withoutReporting([]), async () => {
      forbidden(expect, await rest(h, KIM).call(M.EmbedSettingsUpdate.name, { id: board.id, passIdentity: true }), 'turning on passing ids and names without manage settings');
    });
  },
} satisfies Bindings;
