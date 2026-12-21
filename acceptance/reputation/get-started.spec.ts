// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { BindingFile, Bindings } from '../../tests/src/acceptance/types.ts';
import { ADMIN, BIRCH_ADMIN, KIM, M, PROFILE, SAM, SMS_TOOLS, ada, asLacking, call, connectSite, done, forbidden, number, onlyNewSites, refused, rest } from './helpers.ts';
import { LayoutGet, LayoutSet, OverviewGet, STEP_ORDER, aiPlain, aiSettings, nextOpen, overview, plainRequests, reviewList, send } from './support-a.ts';
import type { Harness } from '../../tests/src/boot.ts';
import type { Expect } from '../../tests/src/acceptance/types.ts';
import { overviewSetupRowsOpen } from './screens.ts';

const WAIT = 20_000;
const SETUP = ['review-sources.list', 'review-sources.disconnect', 'review-widgets.list', 'review-widgets.delete', 'review-requests.settings.update', 'reputation.settings.update'];

export const uses: BindingFile['uses'] = {
  'reputation.get-started.ac1': SETUP,
  'reputation.get-started.ac2': [...SETUP, 'review-sources.connect', 'review-widgets.create', 'review-requests.send', ...SMS_TOOLS],
  'reputation.get-started.ac3': [],
  'reputation.get-started.ac4': [],
  'reputation.get-started.ac5': [],
  'reputation.get-started.ac6': [...SETUP, 'review-sources.connect', 'review-widgets.create', 'review-requests.send', ...SMS_TOOLS],
  'reputation.get-started.ac7': ['reviews.list'],
  'reputation.get-started.ac8': [],
};

export const pending: BindingFile['pending'] = {};

async function bare(h: Harness, expect: Expect): Promise<void> {
  await onlyNewSites(h, expect);
  await plainRequests(h, expect);
  await aiPlain(h, expect);
  const list = await rest(h, ADMIN).call('review-widgets.list', {});
  const widgets = list.ok ? ((list.data as { widgets?: { id: string }[] }).widgets ?? []) : [];
  for (const w of widgets) await done(expect, rest(h, ADMIN), M.WidgetDelete, { id: w.id }, 'deleting a Review widget');
}

const shown = (o: { steps: Record<string, boolean> }) => STEP_ORDER.filter((s) => o.steps[s]);

export default {
  'reputation.get-started.ac1': async ({ h, expect }) => {
    await bare(h, expect);
    const o = await overview(h, expect);
    expect.equal([o.done, o.total], [0, 6], 'the checklist shows 0 of 6 done');
    expect.equal(shown(o), [], 'every step is open');
    expect.equal(nextOpen(o), 'businessProfile', 'the first open step is connecting a business profile');
  },

  'reputation.get-started.ac2': async ({ h, expect }) => {
    await bare(h, expect);
    expect.equal((await overview(h, expect)).done, 0, "Acme's checklist shows 0 of 6");
    await number(h, expect);
    const profile = await connectSite(h, expect, { site: PROFILE, name: 'Acme on the business profile' });
    await done(expect, rest(h, SAM), M.WidgetCreate, { name: 'Homepage reviews', sourceIds: [profile.source.id] }, 'building a Review widget');
    const a = await ada(h, expect);
    expect.equal((await send(h, expect, { contactId: a.id, channel: 'sms' })).status, 'sent', 'Sam asks Ada for a review');
    const o = await overview(h, expect);
    expect.equal(shown(o), ['businessProfile', 'reviewWidget', 'firstRequest'], 'the profile, widget and request steps show done without anyone ticking them');
    expect.equal(o.done, 3, 'the count says 3 are done');
    expect.equal(nextOpen(o), 'reviewLink', 'the next open step is the first one still to do');
  },

  'reputation.get-started.ac3': async ({ h, expect }) => {
    await done(expect, rest(h, SAM), LayoutSet, { getStartedSkipped: false }, 'Sam sees the checklist');
    await done(expect, rest(h, KIM), LayoutSet, { getStartedSkipped: false }, 'Kim sees the checklist');
    try {
      expect.equal((await done(expect, rest(h, SAM), LayoutSet, { getStartedSkipped: true }, 'Sam skipping it')).getStartedSkipped, true, 'Sam skips it');
      expect.equal((await done(expect, rest(h, SAM), LayoutGet, {}, "reading Sam's layout")).getStartedSkipped, true, 'the checklist is hidden for Sam');
      expect.equal((await done(expect, rest(h, KIM), LayoutGet, {}, "reading Kim's layout")).getStartedSkipped, false, 'while Kim still sees it');
    } finally {
      await done(expect, rest(h, SAM), LayoutSet, { getStartedSkipped: false }, 'Sam showing it again');
    }
  },

  'reputation.get-started.ac4': async ({ h, expect }) => {
    await asLacking(h, 'reputation', ['view'], async (d) => forbidden(expect, await call(d, OverviewGet, {}), 'reading the overview'));
  },

  'reputation.get-started.ac5': async ({ h, expect }) => {
    const before = await overview(h, expect);
    const open = nextOpen(before);
    expect.ok(open !== null, 'a step is still open');
    if (open === null) return;
    refused(expect, await rest(h, ADMIN).call('reputation.layout.set', { steps: { [open]: true } }), 'invalid_input', `asking to mark ${open} done`);
    expect.equal((await overview(h, expect)).steps[open], false, 'the step stays open');
  },

  'reputation.get-started.ac6': async ({ h, expect }) => {
    try {
      const at = await overview(h, expect);
      if (!at.steps.businessProfile) await connectSite(h, expect, { site: PROFILE, name: 'Acme on the business profile' });
      if (!at.steps.reviewWidget) {
        const sources = await done(expect, rest(h, ADMIN), M.SourceList, { status: 'connected' }, 'listing connected sites');
        await done(expect, rest(h, SAM), M.WidgetCreate, { name: 'Homepage reviews', sourceIds: sources.sources.map((s) => s.id).slice(0, 1) }, 'building a Review widget');
      }
      if (!at.steps.firstRequest) {
        await number(h, expect);
        await send(h, expect, { contactId: (await ada(h, expect)).id, channel: 'sms' });
      }
      await aiSettings(h, expect, { aiMode: 'suggest' });
      const acme = await overview(h, expect);
      expect.equal(acme.done, 4, `Acme has done four of the six steps (${shown(acme).join(', ')})`);
      const birch = await overview(h, expect, BIRCH_ADMIN, 'Birch');
      expect.equal([birch.done, shown(birch)], [0, []], "Birch's checklist counts only Birch's own steps, none of Acme's");
    } finally {
      await aiPlain(h, expect);
    }
  },

  'reputation.get-started.ac7': async ({ h, expect }) => {
    expect.equal((await reviewList(h, expect, {}, ADMIN)).length, 0, 'Acme has no reviews');
    const browser = await h.browser();
    const page = await browser.page({ as: ADMIN, subAccount: 'Acme' });
    await page.goto(browser.path('Acme', 'reputation'));
    const card = page.getByTestId('overview-get-started');
    await card.waitFor({ state: 'visible', timeout: WAIT });
    const steps = card.locator('li[data-testid^="overview-step-"]');
    expect.equal(await steps.count(), 6, 'the checklist shows its six steps');
    await page.getByTestId('overview-empty-trend').waitFor({ state: 'visible', timeout: WAIT });
    await page.getByTestId('overview-empty-response').waitFor({ state: 'visible', timeout: WAIT });
    await page
      .waitForFunction(`[...document.querySelectorAll('[data-testid^="overview-section-"]')].every((s) => s.querySelector('[data-slot="skeleton"]') === null)`, undefined, { timeout: WAIT })
      .catch(() => undefined);
    const empties = page.locator('[data-testid^="overview-section-"] [data-slot="empty-state"]');
    const n = await empties.count();
    expect.ok(n >= 2, `the empty sections show what fills them (${n})`);
    for (let i = 0; i < n; i++) {
      const empty = empties.nth(i);
      const id = (await empty.getAttribute('data-testid')) ?? `empty section ${i + 1}`;
      const lines = (await empty.locator('p').allInnerTexts()).map((t) => t.trim()).filter((t) => t !== '');
      expect.equal(lines.length, 1, `${id} shows one line (${JSON.stringify(lines)})`);
      expect.ok((await empty.locator('a, button').count()) >= 1, `${id} offers the action that fills it`);
    }
  },
  'reputation.get-started.ac8': overviewSetupRowsOpen,
} satisfies Bindings;

export const failing: Bindings = {};
