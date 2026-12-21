// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { boot, type Harness } from '../../tests/src/boot.ts';
import type { BrowserPage } from '../../tests/src/browser.ts';
import type { Expect, StepBinding } from '../../tests/src/acceptance/types.ts';
import * as C from '../contracts/contacts.ts';
import { ADMIN, M, call, done, ident, number, onlyNewSites, rest } from './helpers.ts';
import { LayoutSet, PLAIN_CHANNEL, overview, requestSettings, requestSettingsNow, reviewList } from './support-a.ts';
import { CollectorDelete, CollectorList } from './support-b.ts';

const WAIT = 20_000;
const SHORT = 8_000;

const CEDAR = 'Cedar';
const CEDAR_ADMIN = 'Cedar Admin';

type Locator = ReturnType<BrowserPage['getByTestId']>;

async function words(page: BrowserPage, max = 700): Promise<string> {
  const said = await page.locator('body').innerText({ timeout: 3_000 }).catch(() => '');
  return said.replace(/\s+/g, ' ').trim().slice(0, max);
}

async function saidBy(part: Locator): Promise<string> {
  const said = await part.first().innerText({ timeout: 3_000 }).catch(() => '');
  return said.replace(/\s+/g, ' ').trim();
}

const shows = (part: Locator, ms = WAIT): Promise<boolean> => part.first().waitFor({ state: 'visible', timeout: ms }).then(() => true, () => false);

async function opened(h: Harness, who: string, place: string, path: string): Promise<BrowserPage> {
  const browser = await h.browser();
  const page = await browser.page({ as: who, subAccount: place });
  await page.setViewportSize({ width: 1440, height: 900 });
  await page.goto(browser.path(place, path));
  return page;
}

const close = (page: BrowserPage) => page.context().close().catch(() => undefined);

const pathOf = async (h: Harness, place: string, path: string) => (await h.browser()).path(place, path);

function at(url: string, path: string, search?: [string, string]): boolean {
  const u = new URL(url);
  return u.pathname.replace(/\/+$/, '').endsWith(`/${path}`) && (search === undefined || u.searchParams.get(search[0]) === search[1]);
}

const reaches = (page: BrowserPage, path: string, search?: [string, string], ms = 10_000) => page.waitForURL((u) => at(u.toString(), path, search), { timeout: ms }).then(() => true, () => false);

type ReviewPage = Awaited<ReturnType<typeof pageOf>>;

const pageOf = (h: Harness, expect: Expect, who: string, place: string) => done(expect, rest(h, who, place), M.PageGet, {}, `reading ${place}'s review page`);

async function publishedPage(h: Harness, expect: Expect, who: string, place: string): Promise<ReviewPage> {
  const page = await pageOf(h, expect, who, place);
  if (page.status === 'published') return page;
  await done(expect, rest(h, who, place), M.PagePublish, {}, `publishing ${place}'s review page`);
  return pageOf(h, expect, who, place);
}

async function draftPage(h: Harness, expect: Expect, who: string, place: string): Promise<{ page: ReviewPage; restore: () => Promise<void> }> {
  const before = await pageOf(h, expect, who, place);
  if (before.status !== 'published') return { page: before, restore: async () => undefined };
  await done(expect, rest(h, who, place), M.PageUnpublish, {}, `unpublishing ${place}'s review page`);
  const page = await pageOf(h, expect, who, place);
  expect.equal(page.status, 'draft', `${place}'s review page reads draft once unpublished`);
  return { page, restore: async () => void (await call(rest(h, who, place), M.PagePublish, {})) };
}

async function visited(h: Harness, url: string): Promise<BrowserPage> {
  const browser = await h.browser();
  const page = await browser.page({ host: new URL(url).host });
  await page.goto(url);
  return page;
}

async function askDialog(h: Harness, expect: Expect, who: string, place: string): Promise<{ page: BrowserPage; dialog: Locator }> {
  const page = await opened(h, who, place, 'reputation/requests');
  const open = page.locator('[data-testid="review-ask"], [data-testid="requests-empty-ask"]').first();
  await open.click({ timeout: WAIT });
  const dialog = page.getByTestId('review-ask-dialog');
  expect.ok(await shows(dialog), `the Send review request dialog opens; the page says: ${await words(page)}`);
  return { page, dialog };
}

async function pick(page: BrowserPage, expect: Expect, name: string, email: string): Promise<void> {
  await page.locator('#ask-contact').click({ timeout: WAIT });
  await page.getByRole('combobox').last().fill(name, { timeout: WAIT });
  await page.getByRole('option').filter({ hasText: email }).first().click({ timeout: WAIT });
  const filled = await page
    .waitForFunction((want) => (globalThis as unknown as { document: { querySelector(s: string): { value?: string } | null } }).document.querySelector('[data-testid="ask-email"]')?.value === want, email, { timeout: WAIT })
    .then(() => true, () => false);
  expect.ok(filled, `the dialog shows ${name}'s email (${email}); the page says: ${await words(page)}`);
}

async function channelControls(dialog: Locator, label: string): Promise<number> {
  let n = 0;
  for (const role of ['checkbox', 'radio', 'tab', 'switch', 'button'] as const) n += await dialog.getByRole(role, { name: label, exact: true }).count();
  return n;
}

async function emailOnly(h: Harness, expect: Expect, who: string, place: string, firstName: string, lastName: string): Promise<{ name: string; email: string }> {
  const email = ident(h, `${firstName}.${lastName}@example.com`.toLowerCase());
  const made = await done(expect, rest(h, who, place), C.ContactCreate, { firstName, lastName, email }, `adding ${firstName} ${lastName}, a Contact with an email and no phone`);
  expect.ok(!made.phone, `${firstName} ${lastName} has no phone (${JSON.stringify(made.phone)})`);
  return { name: `${firstName} ${lastName}`, email };
}

export const reviewSitesNoneOffered: StepBinding = async ({ expect }) => {
  const h = await boot({ engine: true, reviewSites: 'none' });
  try {
    const offered = expect.done<{ sites: unknown[] }>(await rest(h, CEDAR_ADMIN, CEDAR).call('review-sources.sites', {}), 'listing the review sites this install can connect');
    expect.equal(offered.sites.length, 0, 'this install can connect no review site');
    const browser = await h.browser();
    const page = await browser.page({ as: CEDAR_ADMIN, subAccount: CEDAR });
    await page.goto(`${browser.path(CEDAR, 'reputation/settings')}?section=integrations`);
    const section = page.getByTestId('reputation-integrations');
    expect.ok(await shows(section), `Settings › Review sites opens; the page says: ${await words(page)}`);
    const search = page.getByTestId('integrations-search');
    const none = page.getByTestId('integrations-none-offered');
    const told = await shows(none, SHORT);
    const said = await saidBy(section);
    expect.equal(await search.inputValue().catch(() => ''), '', 'nothing is typed in the search');
    expect.ok(!/no site matches/i.test(said), `with nothing typed the section never says a search found nothing; it says: ${said}`);
    expect.ok(told, `it says no review site can be connected yet; it says: ${said}`);
    const notice = await saidBy(none);
    expect.ok(/review site/i.test(notice) && /connect/i.test(notice), `in plain words (${JSON.stringify(notice)})`);
    expect.ok(await shows(page.getByTestId('integration-custom-link'), SHORT), `the Custom link card still shows; the section says: ${said}`);
    if (await search.isVisible()) {
      await search.fill('Google');
      const missed = await shows(section.getByText(/no site matches/i), SHORT);
      expect.ok(missed, `once something is typed, a search that finds nothing says so; the section says: ${await saidBy(section)}`);
    }
    for (const [tab, name] of [['reputation', 'Overview'], ['reputation/reviews', 'Reviews'], ['reputation/listings', 'Listings']] as const) {
      await page.goto(browser.path(CEDAR, tab));
      const connect = page.locator('a, button').filter({ hasText: /^\s*Connect a (review )?site\s*$/ }).first();
      expect.ok(await shows(connect), `${name} offers to connect a review site; the page says: ${await words(page)}`);
      await connect.click();
      expect.ok(await reaches(page, 'reputation/settings', ['section', 'integrations']), `${name}'s button lands on Settings › Review sites, got ${page.url()}`);
      expect.ok(await shows(page.getByTestId('integrations-none-offered'), SHORT), `which says no review site can be connected yet; it says: ${await saidBy(page.getByTestId('reputation-integrations'))}`);
    }
  } finally {
    await h.close();
  }
};

async function noReviews(h: Harness, expect: Expect): Promise<void> {
  expect.equal((await reviewList(h, expect, {}, CEDAR_ADMIN, CEDAR)).length, 0, 'Cedar has no reviews');
}

export const widgetPreviewSampleMark: StepBinding = async ({ h, expect }) => {
  await noReviews(h, expect);
  const page = await opened(h, CEDAR_ADMIN, CEDAR, 'reputation/widgets');
  try {
    expect.ok(await shows(page.getByTestId('widget-preview-frame')), `Review widgets opens on a template's preview; the page says: ${await words(page)}`);
    const marked = await shows(page.getByText(/sample reviews/i), SHORT);
    expect.ok(marked, `the preview, which has no review of Cedar's to draw, is marked "Sample reviews" outside the frame; the page says: ${await words(page)}`);
    const mark = page.getByTestId('widget-preview-sample');
    expect.ok(await shows(mark, SHORT), 'the mark is the preview\'s own (widget-preview-sample)');
    expect.ok(/sample reviews/i.test(await saidBy(mark)), `and reads "Sample reviews" (${JSON.stringify(await saidBy(mark))})`);
  } finally {
    await close(page);
  }
};

export const widgetHandOnlyNotice: StepBinding = async ({ h, expect }) => {
  await noReviews(h, expect);
  const { sources } = await done(expect, rest(h, CEDAR_ADMIN, CEDAR), M.SourceList, {}, "listing Cedar's review sites");
  expect.equal(sources.filter((s) => s.status !== 'disconnected').length, 0, 'Cedar has no review site');
  const page = await opened(h, CEDAR_ADMIN, CEDAR, 'reputation/widgets');
  try {
    expect.ok(await shows(page.getByTestId('widget-preview-frame')), `Review widgets opens; the page says: ${await words(page)}`);
    await page.getByTestId('widget-edit').click({ timeout: WAIT });
    const notice = page.getByTestId('widget-hand-only');
    expect.ok(await shows(notice), `the editor says the widget shows only reviews added by hand; the page says: ${await words(page)}`);
    const said = await saidBy(notice);
    expect.ok(!/can be published as it is/i.test(said), `with no review added by hand, it does not say the widget can be published as it is (${JSON.stringify(said)})`);
    expect.ok(/no reviews?/i.test(said), `it says the widget will show no reviews until one is added (${JSON.stringify(said)})`);
  } finally {
    await close(page);
  }
};

async function nothingSetUp(h: Harness, expect: Expect) {
  const { sources } = await done(expect, rest(h, CEDAR_ADMIN, CEDAR), M.SourceList, { status: 'connected' }, "listing Cedar's connected review sites");
  expect.equal(sources.length, 0, 'Cedar has no connected review site');
  const now = await requestSettingsNow(h, expect, CEDAR_ADMIN, CEDAR);
  const settings = now.customLink === null ? now : await requestSettings(h, expect, { customLink: null }, CEDAR_ADMIN, CEDAR);
  expect.equal(settings.customLink, null, 'Cedar has no custom link');
  return settings;
}

export const reviewLinkStartsOnPage: StepBinding = async ({ h, expect }) => {
  await nothingSetUp(h, expect);
  const page = await opened(h, CEDAR_ADMIN, CEDAR, 'reputation/settings?section=review-link');
  try {
    const custom = page.getByTestId('review-link-custom');
    expect.ok(await shows(custom), `Settings › Review link opens with its choices; the page says: ${await words(page)}`);
    const own = page.getByRole('radio', { name: /your review page/i });
    expect.ok(await shows(own, SHORT), `the first choice is "Your review page"; the section says: ${await saidBy(page.getByTestId('reputation-review-link'))}`);
    expect.equal(await own.first().getAttribute('aria-checked'), 'true', '"Your review page" is the selected choice');
    expect.equal(await custom.getAttribute('aria-checked'), 'false', '"Custom link" is not selected');
    expect.equal(await page.getByTestId('review-link-custom-url').isVisible(), false, 'the custom address box is hidden until "Custom link" is picked');
    expect.equal(await page.getByTestId('review-link-page').getAttribute('aria-checked'), 'true', 'the choice is the section\'s own (review-link-page)');
    const cards = await page.getByRole('radiogroup').first().getByRole('radio').evaluateAll((els) => els.map((el) => (el as unknown as { getAttribute(n: string): string | null }).getAttribute('data-testid')));
    expect.equal(cards[0], 'review-link-page', `it is the first card (${JSON.stringify(cards)})`);
    await custom.click();
    await page.getByTestId('review-link-page').click();
    const save = page.getByTestId('review-link-save');
    if (await save.isEnabled()) {
      const answered = page.waitForResponse((r) => r.url().includes('/api/review-requests/settings/update') && r.request().method() !== 'GET', { timeout: WAIT }).then(() => true, () => false);
      await save.click();
      expect.ok(await answered, `saving sends the review link settings; the page says: ${await words(page)}`);
    }
    expect.equal((await requestSettingsNow(h, expect, CEDAR_ADMIN, CEDAR)).customLink, null, 'saved with "Your review page" picked, Cedar still has no custom link');
  } finally {
    await close(page);
  }
};

export const reviewLinkBalancingNeedsTwo: StepBinding = async ({ h, expect }) => {
  const before = await nothingSetUp(h, expect);
  const page = await opened(h, CEDAR_ADMIN, CEDAR, 'reputation/settings?section=review-link');
  try {
    const block = page.getByTestId('review-link-balancing-block');
    expect.ok(await shows(block), `Settings › Review link shows Review balancing; the page says: ${await words(page)}`);
    const toggle = page.getByTestId('review-link-balancing');
    expect.ok(await toggle.isDisabled(), `with fewer than two connected review sites, the Review balancing switch cannot be turned; the block says: ${await saidBy(block)}`);
    expect.equal(await block.getAttribute('data-active'), 'no', 'the block shows as not in use (data-active)');
    const said = await saidBy(block);
    expect.ok(/two/i.test(said) && /review sites?/i.test(said), `one line says it starts once two review sites are connected (${JSON.stringify(said)})`);
    expect.equal((await requestSettingsNow(h, expect, CEDAR_ADMIN, CEDAR)).balancing, before.balancing, 'the saved Review balancing choice is unchanged');
  } finally {
    await close(page);
  }
};

const BUSINESS_NAME = 'general.business-name';

export const reviewPageNamesBusiness: StepBinding = async ({ h, expect }) => {
  const name = 'Linden Street Dental';
  const admin = rest(h, ADMIN);
  const was = expect.done<{ value?: unknown }>(await admin.call('settings.get', { key: BUSINESS_NAME }), "reading Acme's business name").value;
  expect.done(await admin.call('settings.general.set', { key: BUSINESS_NAME, value: name }), `naming Acme's business ${name}`);
  let page: BrowserPage | null = null;
  try {
    const published = await publishedPage(h, expect, ADMIN, 'Acme');
    const acme = h.world.subAccount('Acme');
    const brand = h.world.brands.find((b) => b.id === acme.brandId)?.name ?? '';
    expect.ok(brand !== '' && !name.includes(brand), `Acme's Brand has a name of its own (${brand})`);
    page = await visited(h, published.url);
    expect.ok(await shows(page.getByRole('heading', { name: published.title })), `signed out, the review page opens with its title; the page says: ${await words(page)}`);
    const said = await words(page);
    expect.ok(said.includes(name), `the page names the business (${name}); it says: ${said}`);
    await page.waitForFunction((n) => (globalThis as unknown as { document: { title: string } }).document.title.includes(n), name, { timeout: SHORT }).catch(() => undefined);
    const title = await page.title();
    expect.ok(title.includes(name), `the browser tab's title is the business's name, got ${JSON.stringify(title)}`);
    expect.ok(!title.includes(brand), `and never the Brand's (${brand}), got ${JSON.stringify(title)}`);
    expect.ok(!said.includes(brand), `nor does the page show the Brand's name (${brand}); it says: ${said}`);
    expect.ok((await saidBy(page.getByTestId('review-page-business'))).includes(name), 'the name is the page\'s own part (review-page-business)');
  } finally {
    if (page) await close(page);
    await admin.call('settings.general.set', { key: BUSINESS_NAME, value: typeof was === 'string' ? was : '' });
  }
};

export const reviewPageNoSiteWording: StepBinding = async ({ h, expect }) => {
  const published = await publishedPage(h, expect, ADMIN, 'Acme');
  await done(expect, rest(h, ADMIN), M.PageUpdate, { feedback: true }, 'offering the private feedback form');
  await onlyNewSites(h, expect);
  const now = await pageOf(h, expect, ADMIN, 'Acme');
  expect.equal([now.status, now.sites.length], ['published', 0], "Acme's review page is published with no connected review site");
  const page = await visited(h, published.url);
  try {
    expect.ok(await shows(page.getByRole('heading', { name: now.title })), `signed out, the review page opens with its title; the page says: ${await words(page)}`);
    expect.ok(await shows(page.getByTestId('review-page-feedback')), `it offers the private feedback form; the page says: ${await words(page)}`);
    const said = await words(page);
    expect.ok(!/no review site is connected/i.test(said) && !/\bconnected\b/i.test(said), `it says nothing about a review site being connected; it says: ${said}`);
    expect.ok(!/leave your review on/i.test(said), `and has no "Leave your review on" part with no site to offer; it says: ${said}`);
    expect.equal(await page.getByTestId('review-page-sites').count(), 0, 'the sites part is not drawn (review-page-sites)');
  } finally {
    await close(page);
  }
};

export const reviewPagePublishedFromStart: StepBinding = async ({ h, expect }) => {
  const page = await pageOf(h, expect, CEDAR_ADMIN, CEDAR);
  expect.equal(page.status, 'published', "Cedar's review page, which nobody published or unpublished, reads published");
};

export const reviewPageDraftNotFound: StepBinding = async ({ h, expect }) => {
  const draft = await draftPage(h, expect, CEDAR_ADMIN, CEDAR);
  let page: BrowserPage | null = null;
  try {
    expect.equal(draft.page.status, 'draft', "Cedar's review page is a draft");
    page = await visited(h, draft.page.url);
    const title = page.getByRole('heading', { name: draft.page.title });
    const gone = page.getByText(/not available|not found/i);
    await Promise.race([shows(title), shows(gone)]);
    expect.ok(!(await title.first().isVisible()), `signed out, a draft review page does not open; the page says: ${await words(page)}`);
    expect.ok(await shows(gone, SHORT), `it says the page is not available; the page says: ${await words(page)}`);
    expect.equal(await page.getByTestId('review-page-feedback').count(), 0, 'and offers no feedback form');
  } finally {
    if (page) await close(page);
    await draft.restore();
  }
};

const SETUP_ROWS = [
  { id: 'businessProfile', path: 'reputation/google-profile' },
  { id: 'reviewLink', path: 'reputation/settings', search: ['section', 'review-link'] },
  { id: 'reviewsAi', path: 'reputation/settings', search: ['section', 'reviews-ai'] },
  { id: 'reviewWidget', path: 'reputation/widgets' },
  { id: 'firstRequest', dialog: 'review-ask-dialog' },
  { id: 'morePlatforms', path: 'reputation/settings', search: ['section', 'integrations'] },
] as const satisfies readonly { id: string; path?: string; search?: readonly [string, string]; dialog?: string }[];

const controlOf = (row: Locator, testId: string) => row.locator(`[data-testid="${testId}"], a, button`).first();

export const overviewSetupRowsOpen: StepBinding = async ({ h, expect }) => {
  const o = await overview(h, expect, CEDAR_ADMIN, CEDAR);
  expect.equal([o.done, o.total], [0, 6], "none of Cedar's six setup steps is done");
  await done(expect, rest(h, CEDAR_ADMIN, CEDAR), LayoutSet, { getStartedSkipped: false }, 'showing the setup card');
  const home = await pathOf(h, CEDAR, 'reputation');
  const page = await opened(h, CEDAR_ADMIN, CEDAR, 'reputation');
  try {
    const wrong: string[] = [];
    for (const step of SETUP_ROWS) {
      await page.goto(home);
      const row = page.getByTestId(`overview-step-${step.id}`);
      expect.ok(await shows(row), `the setup card lists "${step.id}"; the page says: ${await words(page)}`);
      const label = await saidBy(row);
      const control = controlOf(row, 'overview-step-go');
      if ((await control.count()) === 0) {
        wrong.push(`"${label}" has nothing to press`);
        continue;
      }
      if ((await row.getByTestId('overview-step-go').count()) === 0) wrong.push(`"${label}"'s control is not its Go (overview-step-go)`);
      await control.click();
      if ('dialog' in step) {
        if (!(await shows(page.getByTestId(step.dialog), SHORT))) wrong.push(`"${label}" did not open the Send review request dialog`);
      } else if (!(await reaches(page, step.path, 'search' in step ? [step.search[0], step.search[1]] : undefined))) {
        wrong.push(`"${label}" went to ${new URL(page.url()).pathname}${new URL(page.url()).search}, not ${step.path}${'search' in step ? `?${step.search[0]}=${step.search[1]}` : ''}`);
      }
    }
    expect.equal(wrong, [], 'every row of the setup list opens its step when pressed');
  } finally {
    await close(page);
  }
};

export const videoSetupRowsOpen: StepBinding = async ({ h, expect }) => {
  const cedar = rest(h, CEDAR_ADMIN, CEDAR);
  const collectors = async () => (await done(expect, cedar, CollectorList, {}, "listing Cedar's Video collectors")).collectors;
  expect.equal((await collectors()).length, 0, 'Cedar has no Video collector, so none of the four steps is done');
  expect.done(await cedar.call('reputation.layout.set', { videoGetStartedSkipped: false }), 'showing the get-started steps');
  const home = await pathOf(h, CEDAR, 'reputation/video-testimonials');
  const page = await opened(h, CEDAR_ADMIN, CEDAR, 'reputation/video-testimonials');
  try {
    const wrong: string[] = [];
    const rows = [
      { id: 'request', path: 'reputation/video-testimonials', search: ['view', 'collectors'] },
      { id: 'video', path: 'reputation/video-testimonials', search: ['view', 'collectors'] },
      { id: 'widget', path: 'reputation/widgets' },
      { id: 'collector' },
    ] as const;
    for (const step of rows) {
      await page.goto(home);
      const row = page.getByTestId(`video-step-${step.id}`);
      expect.ok(await shows(row), `Video testimonials lists the step "${step.id}"; the page says: ${await words(page)}`);
      const label = await saidBy(row);
      const control = controlOf(row, 'video-step-go');
      if ((await control.count()) === 0) {
        wrong.push(`"${label}" has nothing to press`);
        continue;
      }
      if ((await row.getByTestId('video-step-go').count()) === 0) wrong.push(`"${label}"'s control is not its Go (video-step-go)`);
      await control.click();
      if ('path' in step) {
        if (!(await reaches(page, step.path, 'search' in step ? [step.search[0], step.search[1]] : undefined))) wrong.push(`"${label}" went to ${new URL(page.url()).pathname}${new URL(page.url()).search}, not ${step.path}${'search' in step ? `?${step.search[0]}=${step.search[1]}` : ''}`);
      } else {
        const until = Date.now() + 10_000;
        let made = 0;
        while (made === 0 && Date.now() < until) {
          made = (await collectors()).length;
          if (made === 0) await new Promise((resolve) => setTimeout(resolve, 300));
        }
        if (made !== 1) wrong.push(`"${label}" created ${made} Video collectors, not one`);
      }
    }
    expect.equal(wrong, [], 'every row of the get-started list opens its step when pressed');
  } finally {
    await close(page);
    for (const c of await collectors()) await call(cedar, CollectorDelete, { id: c.id });
  }
};

const CHANNELS = [
  ['email', 'Email'],
  ['sms', 'Text message'],
  ['whatsapp', 'WhatsApp'],
] as const;

export const askDialogOneChannelChoice: StepBinding = async ({ h, expect }) => {
  const { page, dialog } = await askDialog(h, expect, ADMIN, 'Acme');
  try {
    const counts: Record<string, number> = {};
    for (const [, label] of CHANNELS) counts[label] = await channelControls(dialog, label);
    expect.equal(counts, { Email: 1, 'Text message': 1, WhatsApp: 1 }, `the dialog has one control per channel, not a second look-alike row; the dialog says: ${await saidBy(dialog)}`);
    for (const [id, label] of CHANNELS) {
      expect.equal(await dialog.getByTestId(`ask-channel-${id}`).count(), 1, `${label} is chosen by its tick (ask-channel-${id})`);
      expect.equal(await dialog.getByRole('checkbox', { name: label, exact: true }).count(), 1, `${label}'s one control is a tick`);
    }
    expect.equal(await dialog.getByRole('tablist').count(), 0, 'and there is no three-way switch');
  } finally {
    await close(page);
  }
};

export const askDialogNoPhoneNeverReady: StepBinding = async ({ h, expect }) => {
  await number(h, expect);
  const settings = await requestSettingsNow(h, expect);
  if (!settings.sms.enabled) await requestSettings(h, expect, { sms: PLAIN_CHANNEL });
  const elena = await emailOnly(h, expect, ADMIN, 'Acme', 'Elena', 'Brooks');
  const { page, dialog } = await askDialog(h, expect, ADMIN, 'Acme');
  try {
    await pick(page, expect, elena.name, elena.email);
    const tab = dialog.getByRole('tab', { name: 'Text message', exact: true });
    if ((await tab.count()) > 0) await tab.first().click();
    await shows(dialog.getByText(/no phone number/i), SHORT);
    const said = await saidBy(dialog);
    expect.ok(/no phone number/i.test(said), `the dialog says ${elena.name} has no phone number; it says: ${said}`);
    expect.ok(!/text requests are ready/i.test(said), `and never that text requests are ready; it says: ${said}`);
    const state = await saidBy(dialog.getByTestId('ask-channel-state-sms'));
    expect.ok(/no phone number/i.test(state) && !/ready/i.test(state), `the text channel's own line says so, with the word "ready" nowhere (ask-channel-state-sms: ${JSON.stringify(state)})`);
  } finally {
    await close(page);
  }
};

const DRAFT_WORDS = /\bdraft\b|unpublished|not published/i;

export const askDialogDraftWarning: StepBinding = async ({ h, expect }) => {
  const live = await publishedPage(h, expect, ADMIN, 'Acme');
  expect.equal(live.status, 'published', "Acme's review page is published");
  const acme = await requestSettingsNow(h, expect);
  if (acme.customLink !== null || !acme.email.enabled) await requestSettings(h, expect, { customLink: null, email: PLAIN_CHANNEL });
  const priya = await emailOnly(h, expect, ADMIN, 'Acme', 'Priya', 'Nair');
  const first = await askDialog(h, expect, ADMIN, 'Acme');
  try {
    await pick(first.page, expect, priya.name, priya.email);
    expect.equal(await first.dialog.getByTestId('ask-draft-warning').count(), 0, 'with a published review page, the dialog shows no draft warning');
    expect.ok(!DRAFT_WORDS.test(await saidBy(first.dialog)), `and says nothing of a draft; it says: ${await saidBy(first.dialog)}`);
  } finally {
    await close(first.page);
  }
  const before = await nothingSetUp(h, expect);
  if (!before.email.enabled) await requestSettings(h, expect, { email: PLAIN_CHANNEL }, CEDAR_ADMIN, CEDAR);
  const marcus = await emailOnly(h, expect, CEDAR_ADMIN, CEDAR, 'Marcus', 'Hale');
  const draft = await draftPage(h, expect, CEDAR_ADMIN, CEDAR);
  let page: BrowserPage | null = null;
  try {
    expect.equal(draft.page.status, 'draft', "Cedar's review page is a draft");
    const second = await askDialog(h, expect, CEDAR_ADMIN, CEDAR);
    page = second.page;
    await pick(page, expect, marcus.name, marcus.email);
    const warning = second.dialog.getByTestId('ask-draft-warning');
    await shows(warning, SHORT);
    const said = await saidBy(second.dialog);
    expect.ok(DRAFT_WORDS.test(said), `with the review page a draft, the dialog warns that the link goes to an unpublished page; it says: ${said}`);
    expect.ok(await warning.isVisible(), 'the warning is the dialog\'s own (ask-draft-warning)');
    expect.ok((await warning.locator('a[href*="section=review-link"]').count()) > 0, `with a link to Settings › Review link (${JSON.stringify(await saidBy(warning))})`);
    const email = second.dialog.getByTestId('ask-channel-email');
    if ((await email.getAttribute('aria-checked')) !== 'true') await email.click();
    expect.ok(await second.dialog.getByTestId('review-ask-send').isEnabled(), 'and Send stays enabled');
  } finally {
    if (page) await close(page);
    await draft.restore();
  }
};
