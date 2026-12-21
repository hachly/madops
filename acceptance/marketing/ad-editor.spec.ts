// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { Harness } from '../../tests/src/boot.ts';
import type { BrowserPage } from '../../tests/src/browser.ts';
import type { BindingFile, Bindings, Expect } from '../../tests/src/acceptance/types.ts';
import { A, adAccount, micros } from './ads-support.ts';
import { RUN_TOOLS, adOf, built, campaignOf, netCampaign, nyDate, setOf } from './ad-levels-support.ts';
import { WAIT, adManager, shownNumber, spentOn } from './ad-manager-support.ts';
import { SAM, call, lacking, poll, refused, rest, withRole } from './helpers.ts';

const BUILD = ['ad-accounts.connect', 'ad-campaigns.create', 'ad-sets.create', 'ads.create', 'ad-campaigns.get', 'ad-sets.get', 'ads.get'] as const;

export const uses: BindingFile['uses'] = {
  'marketing.ads.editor.ac1': [...BUILD],
  'marketing.ads.editor.ac2': [...BUILD, 'ads.publish'],
  'marketing.ads.editor.ac3': [...RUN_TOOLS, 'ad-campaigns.get', 'ad-campaigns.list'],
  'marketing.ads.editor.ac4': [...BUILD, 'session.get'],
  'marketing.ads.editor.ac5': [...RUN_TOOLS, 'ad-campaigns.get', 'session.get'],
  'marketing.ads.editor.ac6': [...BUILD],
};

const VIEW_ONLY = lacking('marketing', ['create', 'edit', 'delete', 'export', 'send', 'publish', 'manage-settings']);

async function editorOf(h: Harness, who: string, adCampaignId: string, query = ''): Promise<BrowserPage> {
  const browser = await h.browser();
  const page = await browser.page({ as: who, subAccount: 'Acme' });
  await page.goto(`${browser.path('Acme', `marketing/ad-campaigns/${adCampaignId}`)}${query}`);
  await page.getByTestId('ads-editor').waitFor({ state: 'visible', timeout: WAIT });
  return page;
}

async function savedCampaign(h: Harness, expect: Expect, id: string) {
  return expect.done<{ notes?: string; budget: { kind: string; amountMicros: number } | null; budgetAt?: string; shareBudget?: boolean }>(await rest(h, SAM).call(A.AdCampaignGet.name, { id }), 'reading the Ad campaign');
}

async function readOnlyForm(page: BrowserPage): Promise<boolean> {
  const fieldset = page.locator('fieldset[data-read-only]').first();
  const marked = await fieldset.waitFor({ state: 'attached', timeout: WAIT }).then(() => true, () => false);
  if (!marked || (await fieldset.getAttribute('disabled')) === null) return false;
  const notes = page.getByTestId('ads-editor-campaign-notes');
  await notes.waitFor({ state: 'visible', timeout: WAIT });
  return notes.isDisabled();
}

async function save(page: BrowserPage): Promise<boolean> {
  await page.getByTestId('ads-editor-save').click({ timeout: WAIT });
  return page.getByTestId('ads-editor-unsaved').waitFor({ state: 'detached', timeout: WAIT }).then(() => true, () => false);
}

async function stripOf(strip: ReturnType<BrowserPage['getByTestId']>): Promise<{ label: string; value: string }[]> {
  await strip.locator('dt').first().waitFor({ state: 'visible', timeout: WAIT });
  const cells: { label: string; value: string }[] = [];
  for (const cell of await strip.locator('dt').all()) {
    const label = ((await cell.textContent()) ?? '').trim();
    const value = ((await cell.locator('xpath=following-sibling::dd[1]').textContent().catch(() => null)) ?? '').trim();
    cells.push({ label, value });
  }
  return cells;
}

const bound = {
  'marketing.ads.editor.ac1': async ({ h, expect }) => {
    const { account } = await adAccount(h, expect);
    const b = await built(h, expect, account.id, { name: 'Boiler service, spring' });
    const set = b.sets[0]?.set;
    const ad = b.ads[0];
    if (!set || !ad) throw new Error('the Ad campaign holds no Ad set or ad');
    const page = await editorOf(h, SAM, b.campaign.id);
    const NOTES = 'Run it again in the autumn if it books well.';
    const SET = 'Manchester, homeowners';
    const AD = 'Boiler check, photo of the van';
    await page.getByTestId('ads-editor-campaign-notes').fill(NOTES, { timeout: WAIT });
    await page.getByTestId(`ads-editor-tree-set-${set.id}-open`).click({ timeout: WAIT });
    await page.getByTestId('ads-editor-set-name').fill(SET, { timeout: WAIT });
    await page.getByTestId(`ads-editor-tree-ad-${ad.id}-open`).click({ timeout: WAIT });
    await page.getByTestId('ads-editor-ad-name').fill(AD, { timeout: WAIT });
    expect.ok(await save(page), `Save leaves nothing unsaved (${(await page.locator('[data-testid="ads-editor-refusal"], [role="alert"]').first().textContent().catch(() => null)) ?? ''})`);
    const [campaign, setNow, adNow] = [await savedCampaign(h, expect, b.campaign.id), await setOf(h, expect, set.id), await adOf(h, expect, ad.id)];
    expect.equal([campaign.notes ?? null, setNow.name, adNow.name], [NOTES, SET, AD], "the Ad campaign's notes, the Ad set's name and the ad's name read back through REST as saved");
    await page.reload();
    await page.getByTestId('ads-editor').waitFor({ state: 'visible', timeout: WAIT });
    expect.equal(await page.getByTestId('ads-editor-ad-name').inputValue({ timeout: WAIT }), AD, "after the reload the editor shows the ad's name");
    await page.getByTestId(`ads-editor-tree-set-${set.id}-open`).click({ timeout: WAIT });
    expect.equal(await page.getByTestId('ads-editor-set-name').inputValue({ timeout: WAIT }), SET, "and the Ad set's");
    await page.getByTestId('ads-editor-tree-campaign-open').click({ timeout: WAIT });
    expect.equal(await page.getByTestId('ads-editor-campaign-notes').inputValue({ timeout: WAIT }), NOTES, "and the Ad campaign's notes");
    expect.equal(await page.getByTestId('ads-editor-unsaved').count(), 0, 'with nothing unsaved');
  },

  'marketing.ads.editor.ac2': async ({ h, expect }) => {
    const { account } = await adAccount(h, expect);
    const b = await built(h, expect, account.id, { name: 'Gutter cleaning, autumn', sets: 2 });
    expect.equal((await savedCampaign(h, expect, b.campaign.id)).budgetAt ?? 'campaign', 'campaign', 'the budget sits on the Ad campaign');
    const page = await editorOf(h, SAM, b.campaign.id);
    await page.getByTestId('ads-editor-budget-at-set').click({ timeout: WAIT });
    await page.getByTestId('ads-editor-share-budget').click({ timeout: WAIT });
    expect.ok(await save(page), `Save leaves nothing unsaved (${(await page.locator('[data-testid="ads-editor-refusal"], [role="alert"]').first().textContent().catch(() => null)) ?? ''})`);
    const saved = await savedCampaign(h, expect, b.campaign.id);
    expect.equal([saved.budgetAt ?? null, saved.shareBudget ?? null], ['ad-set', true], 'the Ad campaign reads back through REST with its budget on its Ad sets, shared');
    await page.getByTestId('ads-editor-review-open').click({ timeout: WAIT });
    const review = page.getByTestId('ads-editor-review-campaign');
    await review.waitFor({ state: 'visible', timeout: WAIT });
    const said = (await review.textContent()) ?? '';
    expect.ok(said.includes('Each Ad set keeps its own budget, and up to 20% can move between them to the ones doing best'), `review's budget says so ("${said}")`);
    const publish = await page.getByTestId('ads-editor-publish').waitFor({ state: 'visible', timeout: WAIT }).then(() => true, () => false);
    expect.ok(publish, 'review offers to publish, to a User who may');
  },

  'marketing.ads.editor.ac3': async ({ h, expect }) => {
    const { campaign } = await spentOn(h, expect, [[nyDate(h, -2), { spend: 40, impressions: 2_000, clicks: 50, results: 4 }]], 'Window cleaning, winter');
    const read = await campaignOf(h, expect, campaign.id);
    expect.equal(read.figures.cpmMicros, micros(20), 'the Ad campaign reads a CPM of 20 through REST');
    const { page: list } = await adManager(h, SAM);
    const row = list.locator(`[data-testid="ads-campaign-row"][data-id="${campaign.id}"]`);
    await row.waitFor({ state: 'visible', timeout: WAIT });
    await row.getByTestId('ads-campaign-expand').click({ timeout: WAIT });
    const listed = await stripOf(list.getByTestId('ads-campaign-figures').first());
    const page = await editorOf(h, SAM, campaign.id);
    const strip = await stripOf(page.getByTestId('ads-editor-figures-campaign'));
    const names = new Set(listed.map((c) => c.label));
    const unlike = strip.filter((c) => !names.has(c.label));
    expect.equal(unlike.map((c) => c.label), [], `each figure is named as the 'Campaigns' list names it (editor ${JSON.stringify(strip.map((c) => c.label))}, list ${JSON.stringify(listed.map((c) => c.label))})`);
    const cpm = strip.find((c) => c.label === 'CPM');
    expect.ok(cpm !== undefined, `CPM is among them (${JSON.stringify(strip)})`);
    expect.equal(shownNumber(cpm?.value ?? ''), 20, `and shows a CPM of 20 ("${cpm?.value ?? ''}")`);
  },

  'marketing.ads.editor.ac4': async ({ h, expect }) => {
    const { account } = await adAccount(h, expect);
    const b = await built(h, expect, account.id, { name: 'Roof repair, summer' });
    const set = b.sets[0]?.set;
    const ad = b.ads[0];
    if (!set || !ad) throw new Error('the Ad campaign holds no Ad set or ad');
    await withRole(h, SAM, VIEW_ONLY, async () => {
      refused(expect, await call(rest(h, SAM), A.AdCampaignUpdate, { id: b.campaign.id, name: 'Roof repair, renamed' }), 'forbidden', 'a change sent to the server');
      expect.equal((await campaignOf(h, expect, b.campaign.id)).name, 'Roof repair, summer', 'nothing changed');
      const page = await editorOf(h, SAM, b.campaign.id);
      expect.ok(await readOnlyForm(page), 'every field is read only');
      expect.ok(await page.getByTestId('ads-editor-campaign-notes').isDisabled(), "the Ad campaign's notes cannot be typed in");
      const offered: string[] = [];
      for (const [id, what] of [
        ['ads-editor-save', 'save'],
        ['ads-editor-rename', 'rename'],
        ['ads-editor-new-set', 'new Ad set'],
        [`ads-editor-set-menu-${set.id}`, "the Ad set's menu"],
        [`ads-editor-ad-menu-${ad.id}`, "the ad's menu"],
        ['ads-editor-pause', 'pause'],
        ['ads-editor-resume', 'resume'],
      ] as const) {
        if ((await page.getByTestId(id).count()) > 0) offered.push(what);
      }
      await page.getByTestId('ads-editor-review-open').click({ timeout: WAIT });
      await page.getByTestId('ads-editor-review').waitFor({ state: 'visible', timeout: WAIT });
      if ((await page.getByTestId('ads-editor-publish').count()) > 0) offered.push('publish');
      expect.equal(offered, [], 'a Role with only view in Marketing is offered no change');
    });
  },

  'marketing.ads.editor.ac5': async ({ h, expect }) => {
    const { campaign, ref } = await spentOn(h, expect, [[nyDate(h, -2), { spend: 10, impressions: 500, clicks: 5 }]], 'Carpet cleaning, spring');
    expect.equal(campaign.delivery, 'active', 'the Ad campaign runs at its network');
    await withRole(h, SAM, lacking('marketing', ['create', 'edit', 'delete', 'export', 'send', 'manage-settings']), async () => {
      const page = await editorOf(h, SAM, campaign.id);
      expect.ok(await readOnlyForm(page), 'every field is read only');
      expect.equal(await page.getByTestId('ads-editor-save').count(), 0, 'no save is offered');
      await page.getByTestId('ads-editor-pause').click({ timeout: WAIT });
      const paused = await poll(async () => ((await campaignOf(h, expect, campaign.id)).delivery === 'paused' ? true : null), 'the Ad campaign to be paused', WAIT).then(() => true, () => false);
      expect.ok(paused, `pausing from the editor pauses the Ad campaign (${(await campaignOf(h, expect, campaign.id)).delivery})`);
      expect.equal(netCampaign(h, ref, campaign.id)?.status ?? null, 'paused', 'at its network too');
      const resume = await page.getByTestId('ads-editor-resume').waitFor({ state: 'visible', timeout: WAIT }).then(() => true, () => false);
      expect.ok(resume, 'the editor then offers to resume it');
      expect.ok(await readOnlyForm(page), 'and every field stays read only');
    });
  },

  'marketing.ads.editor.ac6': async ({ h, expect }) => {
    const { account } = await adAccount(h, expect);
    const b = await built(h, expect, account.id, { name: 'Lawn care, spring', budget: 20 });
    const page = await editorOf(h, SAM, b.campaign.id);
    const amount = page.locator('#ads-editor-campaign-amount');
    await amount.fill('0.50', { timeout: WAIT });
    await page.getByTestId('ads-editor-save').click({ timeout: WAIT });
    const field = page.getByTestId('ads-editor-campaign-budget');
    const alert = field.locator('[role="alert"]').first();
    const said = await alert.waitFor({ state: 'visible', timeout: WAIT }).then(async () => (await alert.textContent()) ?? '', () => '');
    expect.ok(said !== '', `the refusal shows at the budget ("${said}"; elsewhere: ${(await page.getByTestId('ads-editor-refusal').textContent().catch(() => null)) ?? 'none'})`);
    expect.equal(await page.getByTestId('ads-editor-unsaved').count(), 1, 'the change stays unsaved');
    const saved = await savedCampaign(h, expect, b.campaign.id);
    expect.equal(saved.budget?.amountMicros ?? null, micros(20), 'the Ad campaign still reads 20 a day through REST');
  },
} satisfies Bindings;

export default bound;
