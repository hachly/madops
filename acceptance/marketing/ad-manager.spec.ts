// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { Harness } from '../../tests/src/boot.ts';
import type { BrowserPage } from '../../tests/src/browser.ts';
import type { BindingFile, Bindings, Expect } from '../../tests/src/acceptance/types.ts';
import { funded } from '../_support/email.ts';
import { mark, script, sent } from '../_support/ai-gateway.ts';
import { A, ADS, CLOSED_ADS, CREATIVES, adAccount, fakeAds, micros, people, tagList, type AdAccountT } from './ads-support.ts';
import { built, campaignOf, counting, levelsOfAccount, setOf } from './ad-levels-support.ts';
import type { In } from '../contracts/shared.ts';
import { ADMIN, BIRCH_ADMIN, MINUTE, SAM, call, done, lacking, now, pass, poll, refused, rest, withRole } from './helpers.ts';
import { WAIT, adManager, choose } from './ad-manager-support.ts';

const LEVELS = ['ad-accounts.connect', 'ad-campaigns.get', 'ad-sets.list', 'ads.list'] as const;
const RULES = ['ad-accounts.connect', 'ad-rules.list'] as const;

export const uses: BindingFile['uses'] = {
  'marketing.ads.manager.ac1': ['ad-accounts.connect', 'ad-accounts.list'],
  'marketing.ads.manager.ac2': ['ad-accounts.connect', 'ad-accounts.get', 'ads.sync', 'ad-sets.list', 'ads.list'],
  'marketing.ads.manager.ac3': ['ad-accounts.connect', 'ad-accounts.get'],
  'marketing.ads.manager.ac4': ['ad-accounts.connect', 'ad-accounts.get', 'ad-accounts.datasets'],
  'marketing.ads.manager.ac5': ['ad-accounts.connect', 'ad-audiences.list', 'ad-accounts.datasets', 'ad-leads.forms.list', 'contacts.create', 'records.smart-lists.save', 'records.smart-lists.list'],
  'marketing.ads.manager.ac6': [...RULES],
  'marketing.ads.manager.ac7': [...RULES],
  'marketing.ads.manager.ac8': [...RULES],
  'marketing.ads.manager.ac9': [...LEVELS],
  'marketing.ads.manager.ac10': [...LEVELS, 'ad-templates.create', 'ad-templates.list'],
  'marketing.ads.manager.ac11': [...LEVELS, 'ai.text.draft', 'wallet.topups.create', 'wallet.usage.list'],
  'marketing.ads.manager.ac12': [...LEVELS, 'ad-sets.get', 'ad-campaigns.update', 'ad-sets.update', 'ads.sync'],
  'marketing.ads.manager.ac13': ['ad-accounts.connect', 'ad-accounts.get', 'ad-rules.list', 'session.get'],
  'marketing.ads.manager.ac14': ['ad-accounts.list'],
  'marketing.ads.manager.ac15': ['ad-accounts.list'],
  'marketing.ads.manager.ac16': ['ad-accounts.list'],
};

const settings = (h: Harness, who: string, part: string, network = ADS) => adManager(h, who, `?tab=settings&part=${encodeURIComponent(`${network}/${part}`)}`);

async function openTab(page: BrowserPage): Promise<string> {
  const selected = page.locator('[data-testid^="ads-tab-"][aria-selected="true"]').first();
  await selected.waitFor({ state: 'visible', timeout: WAIT });
  return ((await selected.getAttribute('data-testid')) ?? '').replace('ads-tab-', '');
}

const tabOf = (page: BrowserPage): string | null => new URL(page.url()).searchParams.get('tab');

async function attributeBecomes(locator: ReturnType<BrowserPage['getByTestId']>, attribute: string, value: string): Promise<string | null> {
  let last: string | null = null;
  const until = Date.now() + WAIT;
  while (Date.now() < until) {
    last = await locator.getAttribute(attribute).catch(() => null);
    if (last === value) return last;
    await new Promise((resolve) => setTimeout(resolve, 100));
  }
  return last;
}

async function startOn(page: BrowserPage, account: AdAccountT, start: 'scratch' | 'template' | 'ai'): Promise<void> {
  await page.getByTestId('ads-create').click({ timeout: WAIT });
  await page.getByTestId('ads-create-platform').waitFor({ state: 'visible', timeout: WAIT });
  await page.getByTestId(`ads-create-network-${account.network}`).getByTestId(`ads-create-account-${account.name}`).click({ timeout: WAIT });
  await page.getByTestId('ads-create-next').click({ timeout: WAIT });
  await page.getByTestId('ads-create-start').waitFor({ state: 'visible', timeout: WAIT });
  await page.getByTestId(`ads-create-start-${start}`).click({ timeout: WAIT });
  await page.getByTestId('ads-create-go').click({ timeout: WAIT });
}

async function editorOpened(page: BrowserPage): Promise<string> {
  const at = /\/marketing\/ad-campaigns\/([0-9a-f-]{36})/;
  await page.waitForURL(at, { timeout: WAIT });
  const id = at.exec(page.url())?.[1];
  if (!id) throw new Error(`the editor's address names no Ad campaign: ${page.url()}`);
  return id;
}

const accountOf = (h: Harness, expect: Expect, id: string) => done(expect, rest(h, ADMIN), A.AdAccountGet, { id }, 'reading the ad account');

async function treeOf(h: Harness, expect: Expect, adCampaignId: string, adAccountId: string) {
  const campaign = await campaignOf(h, expect, adCampaignId);
  const sets = (await done(expect, rest(h, SAM), A.AdSetList, { adCampaignId, limit: 200 }, "listing the Ad campaign's Ad sets")).adSets;
  const ads = (await done(expect, rest(h, SAM), A.AdList, { adAccountId, limit: 200 }, "listing the ad account's ads")).ads;
  return { campaign, sets: sets.map((set) => ({ set, ads: ads.filter((a) => a.adSetId === set.id) })) };
}

async function rulesNamed(h: Harness, expect: Expect, name: string, adAccountId?: string) {
  const { rules } = await done(expect, rest(h, SAM), A.AdRuleList, adAccountId === undefined ? {} : { adAccountId }, 'listing the ad rules');
  return rules.filter((r) => r.name === name);
}

const COSTLY = { name: 'Pause costly leads', level: 'ad' as const, metric: 'cost-per-lead' as const, op: 'above' as const, value: micros(25), days: 3, action: 'pause' as const };

async function costlyRule(h: Harness, expect: Expect) {
  const [kept] = await rulesNamed(h, expect, COSTLY.name);
  if (kept) return kept;
  const { account } = await adAccount(h, expect);
  return done(expect, rest(h, SAM), A.AdRuleCreate, { adAccountId: account.id, ...COSTLY }, `setting the rule '${COSTLY.name}'`);
}

type Network = ReturnType<typeof fakeAds>['network'];

async function withSecondPage<T>(h: Harness, name: string, fn: () => Promise<T>): Promise<T> {
  const net: Network = fakeAds(h).network;
  const real = net.connect;
  net.connect = async (code, context) => {
    const answer = await real.call(net, code, context);
    if (!answer.ok) return answer;
    return { ...answer, pages: [...answer.pages, { ref: `${answer.pages[0]?.ref ?? 'page'}-second`, name }] };
  };
  try {
    return await fn();
  } finally {
    net.connect = real;
  }
}

async function withSecondDataset<T>(h: Harness, ref: string, name: string, fn: (datasetRef: string) => Promise<T>): Promise<T> {
  const net: Network = fakeAds(h).network;
  const real = net.datasets;
  if (!real) throw new Error('the fake ad network lists no datasets');
  const datasetRef = `${ref}-online-shop`;
  net.datasets = async (token, accountRef) => {
    const answer = await real.call(net, token, accountRef);
    if (!answer.ok || accountRef !== ref) return answer;
    return { ...answer, datasets: [...answer.datasets, { ref: datasetRef, name, kind: 'pixel' }] };
  };
  try {
    return await fn(datasetRef);
  } finally {
    net.datasets = real;
  }
}

const NO_NETWORK = 'No ad network is set up on this platform yet';

const networksRead = (url: URL) => url.pathname.endsWith('/ad-accounts/networks');

async function withNoNetwork<T>(page: BrowserPage, fn: () => Promise<T>): Promise<T> {
  await page.route(networksRead, async (route) => {
    const response = await route.fetch();
    const body = (await response.json()) as Record<string, unknown>;
    const data = body['data'];
    const emptied = 'networks' in body ? { ...body, networks: [] } : typeof data === 'object' && data !== null && 'networks' in data ? { ...body, data: { ...data, networks: [] } } : body;
    await route.fulfill({ response, json: emptied });
  });
  try {
    return await fn();
  } finally {
    await page.unroute(networksRead);
  }
}

const WRITTEN = {
  feed: { headline: '20% off boiler servicing', text: 'Book your boiler service before 31 March and get 20% off.' },
  stories: { headline: 'Boiler servicing, 20% off', text: 'Save 20% on boiler servicing until 31 March.' },
};
const words = () => ({ text: JSON.stringify({ name: 'Boiler servicing offer', picture: 'A heating engineer servicing a boiler in a bright kitchen', creatives: WRITTEN }) });

let stamps = 0;
const stamp = (h: Harness) => `${now(h).toString(36).slice(-5)}${++stamps}`;

const bound = {
  'marketing.ads.manager.ac1': async ({ h, expect }) => {
    await adAccount(h, expect);
    const { page, base } = await adManager(h, SAM);
    expect.equal([await openTab(page), tabOf(page)], ['campaigns', null], "'Ad Manager' opens on 'Campaigns', its address naming no tab");
    for (const tab of ['statistics', 'rules', 'settings']) {
      await page.getByTestId(`ads-tab-${tab}`).click({ timeout: WAIT });
      await page.waitForURL((url) => url.searchParams.get('tab') === tab, { timeout: WAIT }).catch(() => undefined);
      expect.equal([await openTab(page), tabOf(page)], [tab, tab], `'${tab}' shows at ?tab=${tab} (${page.url()})`);
    }
    await page.getByTestId('ads-tab-campaigns').click({ timeout: WAIT });
    await page.waitForURL((url) => !url.searchParams.has('tab'), { timeout: WAIT }).catch(() => undefined);
    expect.equal([await openTab(page), tabOf(page)], ['campaigns', null], `back on 'Campaigns', the address names no tab (${page.url()})`);
    await page.getByTestId('ads-tab-rules').click({ timeout: WAIT });
    await page.waitForURL((url) => url.searchParams.get('tab') === 'rules', { timeout: WAIT }).catch(() => undefined);
    await page.reload();
    await page.getByTestId('ads-rules').waitFor({ state: 'visible', timeout: WAIT });
    expect.equal([await openTab(page), tabOf(page)], ['rules', 'rules'], `the reload keeps 'Rules' open (${page.url()})`);
    await page.goto(`${base}?tab=settings`);
    await page.getByTestId('ads-settings').waitFor({ state: 'visible', timeout: WAIT });
    expect.equal(await openTab(page), 'settings', "the address '?tab=settings' opens 'Settings'");
  },

  'marketing.ads.manager.ac2': async ({ h, expect }) => {
    const { account, ref } = await adAccount(h, expect);
    expect.equal(account.syncCampaigns, true, 'the ad account brings in what is made in the network');
    const { page } = await settings(h, ADMIN, 'accounts');
    const toggle = page.getByTestId(`ads-settings-sync-${account.name}`);
    await toggle.waitFor({ state: 'visible', timeout: WAIT });
    expect.equal(await toggle.getAttribute('aria-checked'), 'true', "'Sync campaigns' shows on");
    await toggle.click({ timeout: WAIT });
    await poll(async () => ((await accountOf(h, expect, account.id)).syncCampaigns ? null : true), 'the ad account to stop bringing them in', WAIT).catch(() => undefined);
    expect.equal((await accountOf(h, expect, account.id)).syncCampaigns, false, 'switched off, the ad account no longer brings them in');
    expect.equal(await attributeBecomes(toggle, 'aria-checked', 'false'), 'false', 'and the switch shows off');
    const name = `Autumn sale ${stamp(h)}`;
    fakeAds(h).makeAd(ref, { name, budgetMicros: micros(15) });
    await done(expect, rest(h, SAM), A.AdSync, { adAccountId: account.id }, 'a sync while it is off');
    expect.equal((await levelsOfAccount(h, expect, account.id)).campaigns.filter((c) => c.name === name).length, 0, `the sync leaves out '${name}', made in the network's own ad manager`);
    await toggle.click({ timeout: WAIT });
    await poll(async () => ((await accountOf(h, expect, account.id)).syncCampaigns ? true : null), 'the ad account to bring them in again', WAIT).catch(() => undefined);
    expect.equal((await accountOf(h, expect, account.id)).syncCampaigns, true, 'switched on, the ad account brings them in again');
    expect.equal(await attributeBecomes(toggle, 'aria-checked', 'true'), 'true', 'and the switch shows on');
    await done(expect, rest(h, SAM), A.AdSync, { adAccountId: account.id }, 'the next sync');
    const brought = (await levelsOfAccount(h, expect, account.id)).campaigns.filter((c) => c.name === name);
    expect.equal(brought.map((c) => c.outside), [true], `the next sync brings in '${name}', marked as made in the network (${JSON.stringify(brought.map((c) => c.name))})`);
  },

  'marketing.ads.manager.ac3': async ({ h, expect }) => {
    const DENTAL = 'Acme Dental';
    const { account } = await withSecondPage(h, DENTAL, () => adAccount(h, expect));
    const first = account.pages.find((p) => p.name === 'Acme Page');
    const second = account.pages.find((p) => p.name === DENTAL);
    if (!first || !second) throw new Error(`the sign-in did not offer both pages: ${JSON.stringify(account.pages)}`);
    expect.equal(account.defaultPageRef, first.ref, "'Acme Page' is the ad account's default page");
    const { page } = await settings(h, ADMIN, 'pages');
    const dental = page.getByTestId(`ads-settings-page-${DENTAL}`);
    await dental.waitFor({ state: 'visible', timeout: WAIT });
    await page.getByTestId(`ads-settings-page-make-default-${DENTAL}`).click({ timeout: WAIT });
    await poll(async () => ((await accountOf(h, expect, account.id)).defaultPageRef === second.ref ? true : null), 'the default page to change', WAIT).catch(() => undefined);
    expect.equal((await accountOf(h, expect, account.id)).defaultPageRef, second.ref, `the ad account's default page is '${DENTAL}'`);
    const shown = await dental.getByTestId('ads-settings-page-default').waitFor({ state: 'visible', timeout: WAIT }).then(() => true, () => false);
    expect.ok(shown, `'${DENTAL}' is shown as the default (${(await dental.textContent()) ?? ''})`);
    const own = page.getByTestId('ads-settings-page-Acme Page').filter({ has: page.getByRole('cell', { name: account.name, exact: true }) });
    const again = await own.getByTestId('ads-settings-page-make-default-Acme Page').waitFor({ state: 'visible', timeout: WAIT }).then(() => true, () => false);
    expect.ok(again, "'Acme Page' can be made the default again");
  },

  'marketing.ads.manager.ac4': async ({ h, expect }) => {
    const SHOP = 'Online shop';
    const { account, ref } = await adAccount(h, expect);
    await withSecondDataset(h, ref, SHOP, async (shopRef) => {
      const { datasets } = await done(expect, rest(h, SAM), A.AdAccountDatasets, { id: account.id }, "listing the ad account's datasets");
      expect.equal(datasets.map((d) => d.name), ['Website visits', SHOP], 'the network holds two datasets for it');
      expect.equal(account.datasetRef, null, "its conversions go to the network's first, 'Website visits'");
      const { page } = await settings(h, ADMIN, 'datasets');
      await page.getByTestId('ads-settings-datasets').waitFor({ state: 'visible', timeout: WAIT });
      if ((await page.getByTestId('ads-settings-datasets-account').count()) > 0) await choose(page, 'ads-settings-datasets-account', account.name);
      const visits = page.getByTestId('ads-settings-dataset-Website visits');
      await visits.getByTestId('ads-settings-dataset-current').waitFor({ state: 'visible', timeout: WAIT });
      await page.getByTestId(`ads-settings-dataset-choose-${SHOP}`).click({ timeout: WAIT });
      await poll(async () => ((await accountOf(h, expect, account.id)).datasetRef === shopRef ? true : null), 'the dataset to change', WAIT).catch(() => undefined);
      expect.equal((await accountOf(h, expect, account.id)).datasetRef, shopRef, `the ad account's conversions go to '${SHOP}'`);
      const shown = await page.getByTestId(`ads-settings-dataset-${SHOP}`).getByTestId('ads-settings-dataset-current').waitFor({ state: 'visible', timeout: WAIT }).then(() => true, () => false);
      expect.ok(shown, `'${SHOP}' is shown as where conversions go`);
    });
  },

  'marketing.ads.manager.ac5': async ({ h, expect }) => {
    const { account, ref } = await adAccount(h, expect);
    const pageRef = account.defaultPageRef;
    if (!pageRef) throw new Error('the ad account has no page');
    const set = await people(h, expect, 120);
    const listId = await tagList(h, expect, set.tag);
    const listName = `Audience ${set.tag} ${SAM}`;
    const run = stamp(h);
    const names = { website: `Visited the website ${run}`, page: `Engaged with the page ${run}`, 'lead-form': `Opened the form ${run}`, 'smart-list': `Past customers ${run}` };
    const { page } = await settings(h, SAM, 'audiences');
    await page.getByTestId('ads-settings-audiences').waitFor({ state: 'visible', timeout: WAIT });
    const make = async (source: keyof typeof names, fill: () => Promise<void>) => {
      await page.getByTestId('ads-settings-audience-new').click({ timeout: WAIT });
      await page.getByTestId('ads-audience-dialog').waitFor({ state: 'visible', timeout: WAIT });
      await page.getByTestId(`ads-audience-source-${source}`).click({ timeout: WAIT });
      await page.getByTestId('ads-audience-continue').click({ timeout: WAIT });
      if ((await page.getByTestId('ads-audience-account').count()) > 0) await choose(page, 'ads-audience-account', account.name);
      await page.getByTestId('ads-audience-name').fill(names[source], { timeout: WAIT });
      await fill();
      await page.getByTestId('ads-audience-make').click({ timeout: WAIT });
      const closed = await page.getByTestId('ads-audience-dialog').waitFor({ state: 'hidden', timeout: WAIT }).then(() => true, () => false);
      const refusal = closed ? '' : ((await page.getByTestId('ads-audience-error').textContent().catch(() => null)) ?? 'the dialog stayed open');
      expect.ok(closed, `the ${source} audience is made (${refusal})`);
    };
    const days = (n: number) => page.getByTestId('ads-audience-days').fill(String(n), { timeout: WAIT });
    await make('website', async () => {
      await choose(page, 'ads-audience-dataset', 'Website visits');
      await days(30);
    });
    await make('page', async () => {
      await choose(page, 'ads-audience-page', 'Acme Page');
      await days(90);
    });
    await make('lead-form', async () => {
      await choose(page, 'ads-audience-page', 'Acme Page');
      await choose(page, 'ads-audience-form', 'Contact us');
      await days(60);
    });
    await make('smart-list', () => choose(page, 'ads-audience-list', listName));
    const { audiences } = await done(expect, rest(h, SAM), A.AdAudienceList, { adAccountId: account.id }, "listing the ad account's audiences");
    const by = (name: string) => audiences.find((a) => a.name === name);
    expect.equal(by(names.website)?.source ?? null, { kind: 'website', ref: `${ref}-pixel`, days: 30 }, "one is the website's visitors by 'Website visits' over 30 days");
    expect.equal(by(names.page)?.source ?? null, { kind: 'page', ref: pageRef, days: 90 }, "one is the people who engaged with 'Acme Page' over 90 days");
    expect.equal(by(names['lead-form'])?.source ?? null, { kind: 'lead-form', ref: `${pageRef}-form-made-there`, days: 60 }, "one is the people who opened 'Contact us' over 60 days");
    const fromList = by(names['smart-list']);
    expect.equal(fromList ? [fromList.smartListId, fromList.source, fromList.size] : null, [listId, null, 120], 'one is the smart list, with 120 people sent');
    const atNetwork = fakeAds(h).audiences(ref).find((a) => a.name === names['smart-list']);
    expect.equal(atNetwork?.people.length ?? 0, 120, 'the network holds the 120 people of the smart list');
    for (const name of Object.values(names)) {
      const row = await page.getByTestId(`ads-settings-audience-${name}`).waitFor({ state: 'visible', timeout: WAIT }).then(() => true, () => false);
      expect.ok(row, `the table lists '${name}'`);
    }
  },

  'marketing.ads.manager.ac6': async ({ h, expect }) => {
    const { account } = await adAccount(h, expect);
    const { page } = await adManager(h, SAM, '?tab=rules');
    await page.getByTestId('ads-rules').waitFor({ state: 'visible', timeout: WAIT });
    await page.getByTestId('ads-rules-new').click({ timeout: WAIT });
    await page.getByTestId('ads-rule-dialog').waitFor({ state: 'visible', timeout: WAIT });
    await page.getByTestId('ads-rule-name').fill(COSTLY.name, { timeout: WAIT });
    await choose(page, 'ads-rule-account', `${account.name} · ${account.networkLabel}`);
    await page.getByTestId('ads-rule-value').locator('input').fill('25', { timeout: WAIT });
    await page.getByTestId('ads-rule-days').fill('3', { timeout: WAIT });
    await page.getByTestId('ads-rule-action-pause').check({ timeout: WAIT });
    await page.getByTestId('ads-rule-save').click({ timeout: WAIT });
    const closed = await page.getByTestId('ads-rule-dialog').waitFor({ state: 'hidden', timeout: WAIT }).then(() => true, () => false);
    expect.ok(closed, `the rule is added (${closed ? '' : ((await page.getByTestId('ads-rule-error').textContent().catch(() => null)) ?? 'the dialog stayed open')})`);
    const row = page.getByTestId(`ads-rule-${COSTLY.name}`);
    await row.waitFor({ state: 'visible', timeout: WAIT });
    const text = (await row.textContent()) ?? '';
    expect.ok(/cost per lead above \$25\.00, last 3 days/i.test(text) && /pause/i.test(text), `the table shows its condition and action (${text})`);
    expect.equal(await row.getByTestId(`ads-rule-active-${COSTLY.name}`).getAttribute('aria-checked'), 'true', 'and shows it on');
    const held = await rulesNamed(h, expect, COSTLY.name, account.id);
    expect.equal(
      held.map((r) => [r.level, r.targetIds, r.metric, r.op, r.value, r.days, r.action, r.active]),
      [['ad', [], 'cost-per-lead', 'above', micros(25), 3, 'pause', true]],
      "the ad account's rules hold it on, over every ad, cost per lead above 25 over 3 days, pausing",
    );
  },

  'marketing.ads.manager.ac7': async ({ h, expect }) => {
    const rule = await costlyRule(h, expect);
    const { page } = await adManager(h, SAM, '?tab=rules');
    await page.getByTestId(`ads-rule-open-${rule.name}`).click({ timeout: WAIT });
    await page.getByTestId('ads-rule-dialog').waitFor({ state: 'visible', timeout: WAIT });
    await page.getByTestId('ads-rule-value').locator('input').fill('30', { timeout: WAIT });
    await page.getByTestId('ads-rule-action-notify').check({ timeout: WAIT });
    await page.getByTestId('ads-rule-save').click({ timeout: WAIT });
    const closed = await page.getByTestId('ads-rule-dialog').waitFor({ state: 'hidden', timeout: WAIT }).then(() => true, () => false);
    expect.ok(closed, `the change is saved (${closed ? '' : ((await page.getByTestId('ads-rule-error').textContent().catch(() => null)) ?? 'the dialog stayed open')})`);
    const row = page.getByTestId(`ads-rule-${rule.name}`);
    const shows = await poll(async () => {
      const text = (await row.textContent().catch(() => null)) ?? '';
      return /\$30\.00/.test(text) && /notify/i.test(text) ? text : null;
    }, 'the table to show the change', WAIT).catch(async () => (await row.textContent().catch(() => null)) ?? '');
    expect.ok(/\$30\.00/.test(shows) && /notify/i.test(shows), `the table shows it at 30, telling only (${shows})`);
    const [held] = (await rulesNamed(h, expect, rule.name, rule.adAccountId)).filter((r) => r.id === rule.id);
    expect.equal([held?.value, held?.action, held?.metric, held?.op, held?.days], [micros(30), 'notify', 'cost-per-lead', 'above', rule.days], "the ad account's rules hold it at 30, telling only");
  },

  'marketing.ads.manager.ac8': async ({ h, expect }) => {
    const rule = await costlyRule(h, expect);
    const { page } = await adManager(h, SAM, '?tab=rules');
    const row = page.getByTestId(`ads-rule-${rule.name}`);
    await row.waitFor({ state: 'visible', timeout: WAIT });
    await page.getByTestId(`ads-rule-menu-${rule.name}`).click({ timeout: WAIT });
    await page.getByTestId(`ads-rule-delete-${rule.name}`).click({ timeout: WAIT });
    const gone = await row.waitFor({ state: 'detached', timeout: WAIT }).then(() => true, () => false);
    expect.ok(gone, 'it leaves the table');
    expect.equal((await rulesNamed(h, expect, rule.name, rule.adAccountId)).filter((r) => r.id === rule.id).length, 0, "and the ad account's rules");
  },

  'marketing.ads.manager.ac9': async ({ h, expect }) => {
    const { account, ref } = await adAccount(h, expect);
    const { page } = await adManager(h, SAM);
    const { result: id, reached } = await counting(h, ref, async () => {
      await startOn(page, account, 'scratch');
      return editorOpened(page);
    });
    const tree = await treeOf(h, expect, id, account.id);
    expect.equal([tree.campaign.adAccountId, tree.campaign.delivery], [account.id, 'draft'], 'a draft Ad campaign is made on the ad account');
    expect.equal(
      tree.sets.map((s) => [s.set.name, s.set.delivery, s.ads.map((a) => [a.name, a.delivery])]),
      [['Ad set 1', 'draft', [['Ad 1', 'draft']]]],
      `it holds one Ad set 'Ad set 1' holding one ad 'Ad 1' (${JSON.stringify(tree.sets.map((s) => [s.set.name, s.ads.map((a) => a.name)]))})`,
    );
    expect.equal(reached, [], 'nothing reached the network');
    expect.equal(fakeAds(h).campaigns(ref).length, 0, 'the network holds no campaign');
  },

  'marketing.ads.manager.ac10': async ({ h, expect }) => {
    const NAME = 'Boiler service offer';
    const { account: source } = await adAccount(h, expect);
    const b = await built(h, expect, source.id, { name: NAME });
    const template = await done(expect, rest(h, SAM), A.AdTemplateCreate, { adCampaignId: b.campaign.id, name: NAME }, `keeping it as the ad template '${NAME}'`);
    const usesOf = async () => (await done(expect, rest(h, SAM), A.AdTemplateList, {}, 'listing the ad templates')).templates.find((t) => t.id === template.id)?.uses ?? null;
    const before = await usesOf();
    const { account, ref } = await adAccount(h, expect);
    const { page } = await adManager(h, SAM);
    const { result: id, reached } = await counting(h, ref, async () => {
      await startOn(page, account, 'template');
      await page.getByTestId('ads-templates').waitFor({ state: 'visible', timeout: WAIT });
      await page.getByTestId(`ads-template-use-${NAME}`).click({ timeout: WAIT });
      return editorOpened(page);
    });
    const tree = await treeOf(h, expect, id, account.id);
    expect.equal([tree.campaign.adAccountId, tree.campaign.delivery], [account.id, 'draft'], 'a draft Ad campaign is made on the ad account chosen');
    expect.equal(tree.sets.map((s) => s.ads.length), [1], 'it holds the template\'s Ad set with its ad');
    const ad = tree.sets[0]?.ads[0];
    const wordsOf = (c: Record<string, { headline: string; text: string }> | undefined) => Object.fromEntries(Object.entries(c ?? {}).map(([k, v]) => [k, { headline: v.headline, text: v.text }]));
    expect.equal(wordsOf(ad?.creatives), CREATIVES, "the ad holds the template's words");
    expect.equal(await usesOf(), (before ?? 0) + 1, `the template's use count goes up by one (from ${before})`);
    expect.equal(reached, [], 'nothing reached the network');
  },

  'marketing.ads.manager.ac11': async ({ h, expect }) => {
    await funded(h, expect);
    const { account, ref } = await adAccount(h, expect);
    const { page } = await adManager(h, SAM);
    const { result: id, reached } = await counting(h, ref, async () => {
      await startOn(page, account, 'ai');
      await page.getByTestId('ads-draft-dialog').waitFor({ state: 'visible', timeout: WAIT });
      const charge = (await page.getByTestId('ads-draft-charge').textContent()) ?? '';
      expect.ok(/charged to your Wallet/i.test(charge), `the dialog says first that AI is charged to the Wallet (${charge})`);
      await page.getByTestId('ads-draft-picture').click({ timeout: WAIT });
      const wordsOnly = (await page.getByTestId('ads-draft-charge').textContent()) ?? '';
      expect.ok(/charged to your Wallet/i.test(wordsOnly) && !/picture/i.test(wordsOnly), `with no picture it says the words are charged (${wordsOnly})`);
      await page.getByTestId('ads-draft-offer').fill('20% off boiler servicing until 31 March', { timeout: WAIT });
      await page.getByTestId('ads-draft-link').fill('https://acme.example/boiler-service', { timeout: WAIT });
      await page.getByTestId('ads-draft-amount').locator('input').fill('20', { timeout: WAIT });
      const m = mark(h);
      script(h, [words()]);
      await page.getByTestId('ads-draft-send').click({ timeout: WAIT });
      const opened = await editorOpened(page).catch(async (error: unknown) => {
        if (h.fakes.ai.pending() > 0) h.fakes.ai.reset();
        const refusal = await page.locator('[data-testid="ads-draft-refused"], [data-testid="ads-draft-wallet"], [data-testid="ads-draft-forbidden"]').first().textContent().catch(() => null);
        throw new Error(`the draft did not open the editor (${refusal ?? String(error)})`);
      });
      expect.equal(sent(h, m).map((c) => c.kind), ['text'], 'only the words are asked of the model');
      return opened;
    });
    const tree = await treeOf(h, expect, id, account.id);
    expect.equal([tree.campaign.adAccountId, tree.campaign.delivery, tree.campaign.objective, tree.campaign.budget.amountMicros], [account.id, 'draft', 'traffic', micros(20)], 'a draft Ad campaign is made for traffic at 20 a day');
    const ad = tree.sets[0]?.ads[0];
    expect.equal(tree.sets.map((s) => s.ads.length), [1], 'its one Ad set holds the ad');
    const written = Object.fromEntries(Object.entries(ad?.creatives ?? {}).map(([k, v]) => [k, { headline: v.headline, text: v.text }]));
    expect.equal(written, WRITTEN, 'the ad holds the words the model wrote for each placement');
    expect.equal(reached, [], 'nothing reached the network');
  },

  'marketing.ads.manager.ac12': async ({ h, expect }) => {
    const run = stamp(h);
    const open = await adAccount(h, expect);
    const closed = await adAccount(h, expect, { network: CLOSED_ADS });
    const here = (await built(h, expect, open.account.id, { name: `Spring offer ${run}` })).campaign;
    const there = (await built(h, expect, closed.account.id, { name: `Garden centre ${run}` })).campaign;
    const madeOutside = `Made at the network ${run}`;
    fakeAds(h).makeAd(open.ref, { name: madeOutside, budgetMicros: micros(15) });
    await done(expect, rest(h, SAM), A.AdSync, { adAccountId: open.account.id }, 'reading the network');
    const outside = (await levelsOfAccount(h, expect, open.account.id)).campaigns.find((c) => c.name === madeOutside);
    if (!outside) throw new Error(`the sync brought in no '${madeOutside}'`);
    const mine = [here.id, there.id, outside.id];
    const listed = async (input: In<typeof A.AdCampaignList>, what: string) => (await done(expect, rest(h, SAM), A.AdCampaignList, { ...input, limit: 200 }, what)).adCampaigns;
    const ids = (list: { id: string }[]) => mine.filter((id) => list.some((c) => c.id === id));
    const which = { [here.id]: 'made here', [there.id]: 'on the closed network', [outside.id]: 'made in the network' };
    const named = (list: { id: string }[]) => ids(list).map((id) => which[id]);

    const oneNetwork = await listed({ networks: [CLOSED_ADS] }, `listing the Ad campaigns of ${CLOSED_ADS}`);
    expect.equal(named(oneNetwork), [which[there.id]], `by ${CLOSED_ADS} alone: only its Ad campaign of ours`);
    expect.ok(oneNetwork.every((c) => c.network === CLOSED_ADS), `and no other network's (${JSON.stringify([...new Set(oneNetwork.map((c) => c.network))])})`);
    const ads = await listed({ networks: [ADS] }, `listing the Ad campaigns of ${ADS}`);
    expect.equal(named(ads), [which[here.id], which[outside.id]], `by ${ADS} alone: its two of ours`);
    expect.ok(ads.every((c) => c.network === ADS), 'and no other network\'s');
    const both = await listed({ networks: [ADS, CLOSED_ADS] }, 'listing the Ad campaigns of both networks');
    expect.equal(named(both), mine.map((id) => which[id]), 'by both networks: all three');

    const outsideOnes = await listed({ outside: true }, "listing the Ad campaigns made in the network's own ad manager");
    expect.equal(named(outsideOnes), [which[outside.id]], "made in the network's own ad manager: only that one of ours");
    expect.ok(outsideOnes.every((c) => c.outside), 'each of them made there');
    const hereOnes = await listed({ outside: false }, 'listing the Ad campaigns made here');
    expect.equal(named(hereOnes), [which[here.id], which[there.id]], 'made here: the other two');
    expect.ok(hereOnes.every((c) => !c.outside), 'none made in the network');

    const byWords = await listed({ q: `garden CENTRE ${run}` }, 'listing the Ad campaigns by words in the name');
    expect.equal(byWords.map((c) => c.id), [there.id], `by words in the name, in any case: only '${there.name}'`);

    const withoutTime = [...both.filter((c) => mine.includes(c.id)).filter((c) => typeof c.updatedAt !== 'string').map((c) => c.name)];
    expect.equal(withoutTime, [], 'each Ad campaign listed answers when it was last changed');
    const { sets } = await levelsOfAccount(h, expect, open.account.id);
    expect.ok(sets.length > 0 && sets.every((s) => typeof s.updatedAt === 'string'), `each Ad set listed answers when it was last changed (${JSON.stringify(sets.map((s) => [s.name, s.updatedAt ?? null]))})`);

    const setId = (await levelsOfAccount(h, expect, open.account.id)).sets.find((s) => s.adCampaignId === here.id)?.id;
    if (!setId) throw new Error('the Ad campaign made here has no Ad set');
    const [campaignBefore, setBefore] = [await campaignOf(h, expect, here.id), await setOf(h, expect, setId)];
    await pass(h, MINUTE);
    await done(expect, rest(h, SAM), A.AdCampaignUpdate, { id: here.id, name: `Spring offer, renamed ${run}` }, 'renaming the Ad campaign');
    await done(expect, rest(h, SAM), A.AdSetUpdate, { id: setId, name: `New York, renamed ${run}` }, 'renaming the Ad set');
    const [campaignAfter, setAfter] = [await campaignOf(h, expect, here.id), await setOf(h, expect, setId)];
    const later = (a: string | undefined, b: string | undefined) => typeof a === 'string' && typeof b === 'string' && Date.parse(b) > Date.parse(a);
    expect.ok(later(campaignBefore.updatedAt, campaignAfter.updatedAt), `the Ad campaign answers a later time after its rename (${campaignBefore.updatedAt ?? 'none'} then ${campaignAfter.updatedAt ?? 'none'})`);
    expect.ok(later(setBefore.updatedAt, setAfter.updatedAt), `the Ad set answers a later time after its rename (${setBefore.updatedAt ?? 'none'} then ${setAfter.updatedAt ?? 'none'})`);
  },

  'marketing.ads.manager.ac13': async ({ h, expect }) => {
    const { account } = await adAccount(h, expect);
    const rule = await costlyRule(h, expect);
    await withRole(h, SAM, lacking('marketing', ['create', 'edit', 'delete', 'export', 'send', 'publish', 'manage-settings']), async () => {
      refused(expect, await call(rest(h, SAM), A.AdAccountUpdate, { id: account.id, syncCampaigns: false }), 'forbidden', "a change of 'Sync campaigns' sent to the server");
      expect.equal((await accountOf(h, expect, account.id)).syncCampaigns, true, 'the ad account is unchanged after the refused change');
      const { page, base } = await settings(h, SAM, 'accounts');
      const toggle = page.getByTestId(`ads-settings-sync-${account.name}`);
      await toggle.waitFor({ state: 'visible', timeout: WAIT }).catch(() => undefined);
      if ((await toggle.count()) > 0 && !(await toggle.isDisabled())) {
        await toggle.click({ timeout: WAIT });
        const notice = page.getByTestId('settings-read-only');
        const said = await notice.waitFor({ state: 'visible', timeout: WAIT }).then(async () => (await notice.textContent()) ?? '', () => '');
        expect.ok(/permission|not allowed|may not|role/i.test(said), `switching 'Sync campaigns' is refused with the permission error (${said})`);
      }
      expect.equal((await accountOf(h, expect, account.id)).syncCampaigns, true, 'the ad account is unchanged');
      const offered: string[] = [];
      if ((await page.getByTestId('ads-create').count()) > 0) offered.push("'Create campaign'");
      if ((await toggle.count()) > 0 && !(await toggle.isDisabled())) offered.push("the 'Sync campaigns' switch");
      if ((await page.getByTestId('ads-settings-connect').count()) > 0) offered.push('connecting an ad account');
      await page.goto(`${base}?tab=settings&part=${encodeURIComponent(`${ADS}/audiences`)}`);
      await page.getByTestId('ads-settings-audiences').waitFor({ state: 'visible', timeout: WAIT });
      if ((await page.getByTestId('ads-settings-audience-new').count()) > 0) offered.push('making an audience');
      await page.getByTestId('ads-tab-rules').click({ timeout: WAIT });
      await page.getByTestId(`ads-rule-${rule.name}`).waitFor({ state: 'visible', timeout: WAIT });
      if ((await page.getByTestId('ads-rules-new').count()) > 0) offered.push("'New rule'");
      const active = page.getByTestId(`ads-rule-active-${rule.name}`);
      if ((await active.count()) > 0 && !(await active.isDisabled())) offered.push("the rule's on switch");
      if ((await page.getByTestId(`ads-rule-menu-${rule.name}`).count()) > 0) offered.push("the rule's edit and delete menu");
      expect.equal(offered, [], 'a Role with only view in Marketing is offered no create or change');
    });
  },

  'marketing.ads.manager.ac14': async ({ h, expect }) => {
    const birch = rest(h, BIRCH_ADMIN, 'Birch');
    const connected = (await done(expect, birch, A.AdAccountList, {}, "listing Birch's ad accounts")).adAccounts.filter((a) => a.status !== 'disconnected');
    expect.equal(connected.length, 0, 'Birch has no ad account connected');
    const before = (await done(expect, birch, A.AdCampaignList, { limit: 200 }, "listing Birch's Ad campaigns")).adCampaigns.length;
    const { page } = await adManager(h, BIRCH_ADMIN, '', 'Birch');
    await page.getByTestId('ads-create').click({ timeout: WAIT });
    await page.getByTestId('ads-create-platform').waitFor({ state: 'visible', timeout: WAIT });
    for (const network of [ADS, CLOSED_ADS]) {
      const row = page.getByTestId(`ads-create-network-${network}`);
      await row.waitFor({ state: 'visible', timeout: WAIT });
      const text = (await row.textContent()) ?? '';
      expect.ok(/no ad account connected/i.test(text), `${network} says no ad account is connected (${text})`);
      expect.equal(await row.getByTestId(`ads-create-connect-${network}`).count(), 1, `with 'Connect' for ${network}`);
    }
    expect.ok(await page.getByTestId('ads-create-next').isDisabled(), "'Next' cannot be pressed");
    await page.getByTestId(`ads-create-connect-${ADS}`).click({ timeout: WAIT });
    await page.waitForURL((url) => url.searchParams.get('tab') === 'settings', { timeout: WAIT }).catch(() => undefined);
    const url = new URL(page.url());
    expect.equal([url.searchParams.get('tab'), url.searchParams.get('part')], ['settings', `${ADS}/accounts`], `'Connect' opens ${ADS}'s ad accounts in 'Settings' (${page.url()})`);
    const part = await page.getByTestId('ads-settings-accounts').waitFor({ state: 'visible', timeout: WAIT }).then(() => true, () => false);
    expect.ok(part, 'showing its ad accounts, with a way to connect one');
    const after = (await done(expect, birch, A.AdCampaignList, { limit: 200 }, "listing Birch's Ad campaigns again")).adCampaigns.length;
    expect.equal(after, before, 'no Ad campaign is made');
  },

  'marketing.ads.manager.ac15': async ({ h, expect }) => {
    const birch = rest(h, BIRCH_ADMIN, 'Birch');
    expect.equal((await done(expect, birch, A.AdAccountList, {}, "listing Birch's ad accounts")).adAccounts.length, 0, 'Birch has no ad account');
    const { page } = await adManager(h, BIRCH_ADMIN, '?tab=settings', 'Birch');
    await withNoNetwork(page, async () => {
      await page.reload();
      const says = async (where: string) => {
        const shown = await page.getByText(NO_NETWORK).first().waitFor({ state: 'visible', timeout: WAIT }).then(() => true, () => false);
        const text = (await page.locator('body').textContent()) ?? '';
        expect.ok(shown && /whoever runs this platform to set up/i.test(text), `${where} says no ad network is set up on this platform yet, and who sets it up`);
      };
      await page.getByTestId('ads-settings-empty').waitFor({ state: 'visible', timeout: WAIT });
      await says("'Settings'");
      await page.getByTestId('ads-settings-connect-first').click({ timeout: WAIT });
      await page.getByTestId('ads-connect-dialog').getByTestId('ads-no-network').waitFor({ state: 'visible', timeout: WAIT });
      expect.equal(await page.getByTestId('ads-connect-dialog').getByTestId('ads-connect-sign-in').count(), 0, 'the connect dialog offers no sign-in');
      await says('the connect dialog');
      await page.keyboard.press('Escape');
      await page.getByTestId('ads-create').click({ timeout: WAIT });
      await page.getByTestId('ads-create-platform').getByTestId('ads-no-network').waitFor({ state: 'visible', timeout: WAIT });
      await says("the create flow's first step");
      expect.ok(await page.getByTestId('ads-create-next').isDisabled(), "and its 'Next' cannot be pressed");
    });
  },

  'marketing.ads.manager.ac16': async ({ h, expect }) => {
    const { page } = await adManager(h, BIRCH_ADMIN, '?tab=settings', 'Birch');
    await page.getByTestId('ads-settings-connect-first').click({ timeout: WAIT });
    const button = page.getByTestId('ads-connect-dialog').getByTestId('ads-connect-sign-in');
    await button.waitFor({ state: 'visible', timeout: WAIT });
    expect.equal([((await button.textContent()) ?? '').trim(), await button.isDisabled()], ['Sign in', true], "the button reads 'Sign in', and cannot be pressed, until a network is chosen");
    await choose(page, 'ads-connect-network', 'Fake Ads');
    expect.equal(((await button.textContent()) ?? '').trim(), 'Sign in with Fake Ads', "then it reads 'Sign in with Fake Ads'");
    expect.equal(await button.isDisabled(), false, 'and can be pressed');
  },
} satisfies Bindings;

export default bound;
