// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { AttackChecks } from '../../tests/src/acceptance/attacks.ts';
import type { Expect } from '../../tests/src/acceptance/types.ts';
import type { BrowserPage } from '../../tests/src/browser.ts';
import type { Harness } from '../../tests/src/boot.ts';
import { A, adAccount, draftAd, fakeAds, leadAd, type AdT } from '../marketing/ads-support.ts';
import { ADMIN, BIRCH_ADMIN, SAM, call, done, lacking, poll, refused, rest, withRole } from '../marketing/helpers.ts';
import { CollectorMake, CollectorRead, CollectorSet, type Collector } from '../reputation/support-b.ts';

const WAIT = 20_000;

interface El {
  getAttribute(name: string): string | null;
  querySelector(selector: string): { textContent: string | null } | null;
  textContent: string | null;
  innerText?: string;
}

interface Row {
  key: string;
  name: string;
  problem: string;
}

function rowsOf(page: BrowserPage, list: string): Promise<Row[]> {
  return page
    .getByTestId(list)
    .locator(':scope > li')
    .evaluateAll((items) =>
      items.map((item) => {
        const li = item as unknown as El;
        return {
          key: li.getAttribute('data-field-key') ?? '',
          name: (li.querySelector('[data-testid="field-toggle"] span.truncate')?.textContent ?? '').trim(),
          problem: (li.querySelector('p.text-danger')?.textContent ?? '').trim(),
        };
      }),
    );
}

async function shownText(page: BrowserPage, testId: string): Promise<string> {
  const el = page.getByTestId(testId);
  await el.waitFor({ state: 'visible', timeout: WAIT });
  return el.evaluate((e) => (e as unknown as El).innerText ?? '');
}

const words = async (page: BrowserPage): Promise<string> => ((await page.locator('body').textContent()) ?? '').replace(/\s+/g, ' ').slice(0, 900);

const shows = (locator: ReturnType<BrowserPage['getByTestId']>, ms = WAIT): Promise<boolean> => locator.waitFor({ state: 'visible', timeout: ms }).then(
  () => true,
  () => false,
);

const USUAL = ['full_name', 'email', 'phone_number', 'first_name', 'last_name', 'city', 'company_name'] as const;
const USUAL_WORDS: Record<string, string> = { full_name: 'Full name', email: 'Email', phone_number: 'Phone number', first_name: 'First name', last_name: 'Last name', city: 'City', company_name: 'Company name' };
const said = (q: string): string => USUAL_WORDS[q] ?? q;
const isUsual = (q: string): boolean => (USUAL as readonly string[]).includes(q);
const DEFAULT = ['full_name', 'email', 'phone_number'];

interface LeadDraft {
  ad: AdT;
  campaignId: string;
}

let drafts = 0;

async function leadDraft(h: Harness, expect: Expect, questions: readonly string[] = DEFAULT): Promise<LeadDraft> {
  const { account } = await adAccount(h, expect);
  const ad = await draftAd(h, expect, account.id, { objective: 'leads', leadForm: { name: `Kitchen fitting enquiries ${++drafts}`, questions: [...questions] } });
  if (!ad.adCampaignId) throw new Error('the lead form ad sits in no Ad campaign');
  return { ad, campaignId: ad.adCampaignId };
}

async function savedAd(h: Harness, expect: Expect, id: string, who = SAM, subAccount = 'Acme') {
  return expect.done<{
    leadFormRef?: string | null;
    leadForm: {
      name: string;
      questions: string[];
      consentWording: string | null;
      formType?: string;
      greeting?: { headline: string; description: string } | null;
      privacyPolicy?: { url: string; linkText?: string | null } | null;
      thankYou?: { headline: string; description: string; callToAction: string; buttonText: string; link?: string | null } | null;
    } | null;
  }>(await rest(h, who, subAccount).call(A.AdGet.name, { id }), 'reading the ad');
}

async function adInEditor(h: Harness, d: LeadDraft, who = SAM): Promise<BrowserPage> {
  const browser = await h.browser();
  const page = await browser.page({ as: who, subAccount: 'Acme' });
  await page.goto(browser.path('Acme', `marketing/ad-campaigns/${d.campaignId}`));
  await openAdLevel(page, d.ad.id);
  return page;
}

async function openAdLevel(page: BrowserPage, adId: string): Promise<void> {
  await page.getByTestId('ads-editor').waitFor({ state: 'visible', timeout: WAIT });
  await page.getByTestId(`ads-editor-tree-ad-${adId}-open`).click({ timeout: WAIT });
  await page.getByTestId('ads-editor-ad').waitFor({ state: 'visible', timeout: WAIT });
}

async function openQuestions(page: BrowserPage): Promise<void> {
  await page.getByTestId('ads-editor-lead-form-edit').click({ timeout: WAIT });
  await page.getByTestId('ads-editor-form-builder').waitFor({ state: 'visible', timeout: WAIT });
  await page.getByTestId('ads-editor-form-part-questions-toggle').click({ timeout: WAIT });
  await page.getByTestId('ads-editor-form-questions').waitFor({ state: 'attached', timeout: WAIT });
}

const leadRows = (page: BrowserPage) => rowsOf(page, 'ads-editor-form-questions');

async function addMenu(page: BrowserPage): Promise<Record<string, boolean>> {
  await page.getByTestId('ads-editor-form-add-question').click({ timeout: WAIT });
  await page.getByTestId('ads-editor-form-q-own').waitFor({ state: 'visible', timeout: WAIT });
  const out: Record<string, boolean> = {};
  for (const id of [...USUAL, 'own']) {
    const item = page.getByTestId(`ads-editor-form-q-${id}`);
    out[id] = (await item.count()) === 1 && (await item.getAttribute('aria-disabled')) !== 'true' && (await item.getAttribute('data-disabled')) === null;
  }
  await page.keyboard.press('Escape');
  await page.getByTestId('ads-editor-form-q-own').waitFor({ state: 'detached', timeout: WAIT });
  return out;
}

async function addQuestion(page: BrowserPage, id: string): Promise<void> {
  await page.getByTestId('ads-editor-form-add-question').click({ timeout: WAIT });
  await page.getByTestId(`ads-editor-form-q-${id}`).click({ timeout: WAIT });
}

async function addOwn(page: BrowserPage, text: string): Promise<void> {
  const at = (await leadRows(page)).length;
  await addQuestion(page, 'own');
  await page.getByTestId(`ads-editor-form-question-label-${at}`).fill(text, { timeout: WAIT });
}

async function openCard(page: BrowserPage, list: string, index: number, label: string): Promise<void> {
  if ((await page.getByTestId(label).count()) > 0) return;
  await page.getByTestId(list).locator(':scope > li').nth(index).getByTestId('field-toggle').click({ timeout: WAIT });
  await page.getByTestId(label).waitFor({ state: 'visible', timeout: WAIT });
}

const openLead = (page: BrowserPage, index: number) => openCard(page, 'ads-editor-form-questions', index, `ads-editor-form-question-label-${index}`);

async function move(page: BrowserPage, list: string, index: number, way: 'up' | 'down'): Promise<void> {
  await page
    .getByTestId(list)
    .locator(':scope > li')
    .nth(index)
    .getByRole('button', { name: way === 'up' ? /^Move .* up$/ : /^Move .* down$/ })
    .click({ timeout: WAIT });
}

function phoneQuestions(page: BrowserPage): Promise<string[]> {
  return page
    .getByTestId('ads-editor-form-phone')
    .locator('span.text-caption')
    .evaluateAll((items) => items.map((i) => ((i as unknown as El).textContent ?? '').trim()));
}

async function keep(page: BrowserPage, expect: Expect): Promise<void> {
  const button = page.getByTestId('ads-editor-form-keep');
  expect.ok(await button.isEnabled({ timeout: WAIT }), `Use this form can be pressed (cards: ${JSON.stringify(await leadRows(page))})`);
  await button.click({ timeout: WAIT });
  await page.getByTestId('ads-editor-form-builder').waitFor({ state: 'detached', timeout: WAIT });
}

async function saveEditor(page: BrowserPage): Promise<boolean> {
  await page.getByTestId('ads-editor-save').click({ timeout: WAIT });
  return page.getByTestId('ads-editor-unsaved').waitFor({ state: 'detached', timeout: WAIT }).then(
    () => true,
    () => false,
  );
}

async function refusalShown(page: BrowserPage): Promise<string> {
  return ((await page.locator('[data-testid="ads-editor-refusal"], [data-testid="ads-editor-lead-form"] [role="alert"]').first().textContent().catch(() => null)) ?? '').trim();
}

const summary = async (page: BrowserPage): Promise<string> => ((await page.getByTestId('ads-editor-lead-form-built').locator('span.text-small').first().textContent({ timeout: WAIT })) ?? '').replace(/\s+/g, ' ').trim();

const OWN_DAY = 'Which day suits you for the survey?';
const OWN_ROOMS = 'How many rooms need new cupboards?';

const THIRTEEN = [
  'What is your postcode?',
  'When would you like the work to start?',
  'Is the kitchen on the ground floor?',
  'Do you need the old units taken away?',
  'Which worktop do you prefer?',
  'Do you need new appliances fitted?',
  'Is there parking outside?',
  'Roughly how big is the room?',
  'Have you a budget in mind?',
  'Do you want a design visit first?',
  'How did you hear about us?',
  'Is there anything we should know about access?',
  'What is the best time to call you?',
];

const LONG_201 = `Could you tell us about the layout of your kitchen today, which walls the units sit on, where the sink and the cooker are, and anything you would like us to move or keep when we fit the new kitchen for you?`.padEnd(201, '!').slice(0, 201);
const LONG_200 = LONG_201.slice(0, 200);

let collectors = 0;

const collectorOf = (h: Harness, expect: Expect, id: string): Promise<Collector> => done(expect, rest(h, SAM), CollectorRead, { id }, 'reading the Video collector');

async function collectorBuilder(h: Harness, id: string, options: { who?: string; subAccount?: string; dark?: boolean } = {}): Promise<BrowserPage> {
  const browser = await h.browser();
  const subAccount = options.subAccount ?? 'Acme';
  const page = await browser.page({ as: options.who ?? SAM, subAccount });
  if (options.dark) await page.addInitScript(() => (globalThis as unknown as { localStorage: { setItem(k: string, v: string): void } }).localStorage.setItem('madops.preferences', JSON.stringify({ theme: 'dark' })));
  await page.goto(browser.path(subAccount, `reputation/video-testimonials/collectors/${id}`));
  await page.getByTestId('collector-builder').waitFor({ state: 'visible', timeout: WAIT });
  return page;
}

async function toPrompts(page: BrowserPage): Promise<void> {
  await page.getByTestId('collector-nav-questions').click({ timeout: WAIT });
  await page.getByTestId('vc-questions').waitFor({ state: 'attached', timeout: WAIT });
}

const promptRows = (page: BrowserPage) => rowsOf(page, 'vc-questions');
const openPrompt = (page: BrowserPage, index: number) => openCard(page, 'vc-questions', index, `vc-question-${index}`);

async function promptBoxes(page: BrowserPage): Promise<string[]> {
  const out: string[] = [];
  const n = (await promptRows(page)).length;
  for (let i = 0; i < n; i++) {
    await openPrompt(page, i);
    out.push(await page.getByTestId(`vc-question-${i}`).inputValue({ timeout: WAIT }));
  }
  return out;
}

async function saveCollector(page: BrowserPage): Promise<boolean> {
  await page.getByTestId('collector-save').click({ timeout: WAIT });
  return page.getByTestId('collector-unsaved').waitFor({ state: 'detached', timeout: WAIT }).then(
    () => true,
    () => false,
  );
}

const refusedNotice = async (page: BrowserPage): Promise<string> => ((await page.getByTestId('collector-refused').textContent({ timeout: 2_000 }).catch(() => null)) ?? '').trim();

const WHY = 'Why did you choose us?\nWhat nearly put you off?';
const JOB = 'What was the job?\nWho came to do it?';
const AGAIN = 'Would you have us back?';

function luminance(rgb: string): number {
  const m = /rgba?\(\s*([\d.]+)[,\s]+([\d.]+)[,\s]+([\d.]+)/.exec(rgb);
  if (!m) return Number.NaN;
  const [r, g, b] = [m[1], m[2], m[3]].map((v) => {
    const c = Number(v) / 255;
    return c <= 0.03928 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4;
  }) as [number, number, number];
  return 0.2126 * r + 0.7152 * g + 0.0722 * b;
}

const contrast = (a: number, b: number): number => (Math.max(a, b) + 0.05) / (Math.min(a, b) + 0.05);

function coloursOf(page: BrowserPage, testId: string): Promise<{ colour: string; background: string }> {
  return page.getByTestId(testId).evaluate((start) => {
    type Node = { parentElement: Node | null };
    const win = globalThis as unknown as { getComputedStyle(e: unknown): { color: string; backgroundColor: string } };
    const doc = (globalThis as unknown as { document: { createElement(t: string): { width: number; height: number; getContext(k: string): { fillStyle: string; fillRect(x: number, y: number, w: number, h: number): void; getImageData(x: number, y: number, w: number, h: number): { data: number[] } } } } }).document;
    const canvas = doc.createElement('canvas');
    canvas.width = 1;
    canvas.height = 1;
    const ctx = canvas.getContext('2d');
    const toRgb = (c: string) => {
      ctx.fillStyle = '#000';
      ctx.fillStyle = c;
      ctx.fillRect(0, 0, 1, 1);
      const [r, g, b, a] = ctx.getImageData(0, 0, 1, 1).data;
      return { rgb: `rgb(${r}, ${g}, ${b})`, a: a ?? 0 };
    };
    const colour = toRgb(win.getComputedStyle(start).color).rgb;
    let node: Node | null = start as unknown as Node;
    let background = 'rgb(255, 255, 255)';
    while (node) {
      const bg = win.getComputedStyle(node).backgroundColor;
      if (bg && !/rgba\(.*,\s*0\)$/.test(bg) && bg !== 'transparent') {
        const seen = toRgb(bg);
        if (seen.a > 200) {
          background = seen.rgb;
          break;
        }
      }
      node = node.parentElement;
    }
    return { colour, background };
  });
}

const checks: AttackChecks = {
  async 'every usual question saves as its name and your own as its words, in the order set, and a reload shows the same list'({ h, expect }) {
    const d = await leadDraft(h, expect);
    const page = await adInEditor(h, d);
    try {
      await openQuestions(page);
      expect.equal(await leadRows(page), DEFAULT.map((q) => ({ key: q, name: said(q), problem: '' })), 'the builder opens on the form\'s three usual questions, each by its usual words');
      const first = await addMenu(page);
      expect.equal(first, { full_name: false, email: false, phone_number: false, first_name: true, last_name: true, city: true, company_name: true, own: true }, 'the Add menu offers each usual question not yet asked, and one of your own; those asked are turned off');
      for (const q of ['first_name', 'last_name', 'city', 'company_name']) await addQuestion(page, q);
      expect.equal(await addMenu(page), { full_name: false, email: false, phone_number: false, first_name: false, last_name: false, city: false, company_name: false, own: true }, 'with every usual question asked, the Add menu offers only one of your own: none is offered twice');
      await addOwn(page, OWN_DAY);
      await addOwn(page, OWN_ROOMS);
      await move(page, 'ads-editor-form-questions', 8, 'up');
      await move(page, 'ads-editor-form-questions', 7, 'up');
      await move(page, 'ads-editor-form-questions', 1, 'down');
      const want = ['full_name', 'phone_number', 'email', 'first_name', 'last_name', 'city', OWN_ROOMS, 'company_name', OWN_DAY];
      const rows = await leadRows(page);
      expect.equal(rows.map((r) => r.name), want.map(said), 'the cards show the questions in the order set');
      expect.equal(rows.map((r) => (isUsual(r.key) ? r.key : 'own')), want.map((q) => (isUsual(q) ? q : 'own')), 'each usual question keyed by its name, each of your own not');
      expect.equal(await phoneQuestions(page), want.map(said), "the phone preview's questions screen asks the same questions in the same order");
      await keep(page, expect);
      expect.ok((await summary(page)).endsWith(want.map(said).join(', ')), `the built form's line lists them in order ("${await summary(page)}")`);
      expect.ok(await saveEditor(page), `Save leaves nothing unsaved (${await refusalShown(page)})`);
      expect.equal((await savedAd(h, expect, d.ad.id)).leadForm?.questions ?? null, want, 'ads.get keeps each usual question by its exact network name and each of your own by its exact words, in the order set');
      await page.reload();
      await openAdLevel(page, d.ad.id);
      expect.ok((await summary(page)).endsWith(want.map(said).join(', ')), `after a reload the built form's line is the same ("${await summary(page)}")`);
      await openQuestions(page);
      const again = await leadRows(page);
      expect.equal(again.map((r) => [isUsual(r.key) ? r.key : 'own', r.name]), want.map((q) => [isUsual(q) ? q : 'own', said(q)]), 'and the builder shows the same cards, keyed the same way, in the same order');
    } finally {
      await page.context().close();
    }
  },

  async "the form's type, greeting, privacy policy, consent and thank-you screen save, and the phone preview shows each screen"({ h, expect }) {
    const d = await leadDraft(h, expect);
    const page = await adInEditor(h, d);
    const phone = page.getByTestId('ads-editor-form-phone');
    const form = {
      name: 'Bathroom refit enquiries',
      greeting: 'Plan your new bathroom',
      greetingText: 'Tell us a little about the room.\nWe call back within a day.',
      privacyUrl: 'https://lindenbathrooms.example/privacy',
      privacyText: 'How we use your details',
      consent: 'Yes, Linden Bathrooms may email me offers.',
      thanks: 'Thanks, we will be in touch',
      thanksText: 'A designer calls you within a working day.',
      button: 'Call us now',
      link: '+12025550143',
    };
    try {
      await page.getByTestId('ads-editor-lead-form-edit').click({ timeout: WAIT });
      await page.getByTestId('ads-editor-form-builder').waitFor({ state: 'visible', timeout: WAIT });
      await page.getByTestId('ads-editor-form-name').fill(form.name, { timeout: WAIT });
      await page.getByTestId('ads-editor-form-higher').click({ timeout: WAIT });
      await page.getByTestId('ads-editor-form-part-greeting-toggle').click({ timeout: WAIT });
      await page.getByTestId('ads-editor-form-greeting').fill(form.greeting, { timeout: WAIT });
      await page.getByTestId('ads-editor-form-greeting-text').fill(form.greetingText, { timeout: WAIT });
      expect.equal(await phone.getAttribute('data-step'), 'greeting', 'opening the greeting shows its screen on the phone');
      expect.ok(((await phone.textContent()) ?? '').includes(form.greeting), `which shows the greeting's headline ("${(await phone.textContent()) ?? ''}")`);
      await page.getByTestId('ads-editor-form-part-privacy-toggle').click({ timeout: WAIT });
      await page.getByTestId('ads-editor-form-privacy-url').fill(form.privacyUrl, { timeout: WAIT });
      await page.getByTestId('ads-editor-form-privacy-text').fill(form.privacyText, { timeout: WAIT });
      await page.getByTestId('ads-editor-form-consent').fill(form.consent, { timeout: WAIT });
      const privacy = (await phone.textContent()) ?? '';
      expect.ok((await phone.getAttribute('data-step')) === 'privacy' && privacy.includes(form.privacyText) && privacy.includes(form.consent), `the privacy screen shows the link's words and the consent box's words ("${privacy}")`);
      await page.getByTestId('ads-editor-form-part-thanks-toggle').click({ timeout: WAIT });
      await page.getByTestId('ads-editor-form-thanks').fill(form.thanks, { timeout: WAIT });
      await page.getByTestId('ads-editor-form-thanks-text').fill(form.thanksText, { timeout: WAIT });
      await page.getByTestId('ads-editor-form-action-call-business').check({ timeout: WAIT });
      await page.getByTestId('ads-editor-form-button').fill(form.button, { timeout: WAIT });
      await page.getByTestId('ads-editor-form-link').fill(form.link, { timeout: WAIT });
      const thanks = (await phone.textContent()) ?? '';
      expect.ok((await phone.getAttribute('data-step')) === 'thanks' && thanks.includes(form.thanks) && thanks.includes(form.button), `the thank-you screen shows its headline and button ("${thanks}")`);
      await page.getByTestId('ads-editor-form-previous').click({ timeout: WAIT });
      expect.equal(await phone.getAttribute('data-step'), 'review', 'a higher intent form has a review screen before the thank-you');
      await page.getByTestId('ads-editor-form-previous').click({ timeout: WAIT });
      await page.getByTestId('ads-editor-form-previous').click({ timeout: WAIT });
      expect.equal(await phone.getAttribute('data-step'), 'questions', 'and its questions screen before the privacy one');
      expect.equal(await phoneQuestions(page), DEFAULT.map(said), 'which asks the form\'s questions');
      await keep(page, expect);
      const built = ((await page.getByTestId('ads-editor-lead-form-built').textContent()) ?? '').trim();
      expect.ok(built.includes(form.name) && (await summary(page)).startsWith('Higher intent'), `the built form names the form and its type ("${built}")`);
      expect.ok(await saveEditor(page), `Save leaves nothing unsaved (${await refusalShown(page)})`);
      const kept = (await savedAd(h, expect, d.ad.id)).leadForm;
      expect.equal(
        kept && {
          name: kept.name,
          questions: kept.questions,
          formType: kept.formType,
          greeting: kept.greeting,
          privacyPolicy: kept.privacyPolicy,
          consentWording: kept.consentWording,
          thankYou: kept.thankYou,
        },
        {
          name: form.name,
          questions: DEFAULT,
          formType: 'higher-intent',
          greeting: { headline: form.greeting, description: form.greetingText },
          privacyPolicy: { url: form.privacyUrl, linkText: form.privacyText },
          consentWording: form.consent,
          thankYou: { headline: form.thanks, description: form.thanksText, callToAction: 'call-business', buttonText: form.button, link: form.link },
        },
        'ads.get keeps every part of the form as typed',
      );
      await page.reload();
      await openAdLevel(page, d.ad.id);
      await page.getByTestId('ads-editor-lead-form-edit').click({ timeout: WAIT });
      await page.getByTestId('ads-editor-form-builder').waitFor({ state: 'visible', timeout: WAIT });
      await page.getByTestId('ads-editor-form-part-greeting-toggle').click({ timeout: WAIT });
      const greetingText = await page.getByTestId('ads-editor-form-greeting-text').inputValue({ timeout: WAIT });
      await page.getByTestId('ads-editor-form-part-privacy-toggle').click({ timeout: WAIT });
      const consent = await page.getByTestId('ads-editor-form-consent').inputValue({ timeout: WAIT });
      await page.getByTestId('ads-editor-form-part-thanks-toggle').click({ timeout: WAIT });
      const button = await page.getByTestId('ads-editor-form-button').inputValue({ timeout: WAIT });
      const called = await page.getByTestId('ads-editor-form-action-call-business').isChecked();
      expect.equal({ greetingText, consent, button, called }, { greetingText: form.greetingText, consent: form.consent, button: form.button, called: true }, 'after a reload the builder shows them again');
    } finally {
      await page.context().close();
    }
  },

  async "changing a usual question's words makes it your own; Use the usual words puts back its name"({ h, expect }) {
    const d = await leadDraft(h, expect);
    const page = await adInEditor(h, d);
    const EMAIL_WORDS = 'Best email for your quote';
    try {
      await openQuestions(page);
      await openLead(page, 0);
      await page.getByTestId('ads-editor-form-question-label-0').fill('Your full name, please', { timeout: WAIT });
      const edited = ((await page.getByTestId('ads-editor-form-question-answer-0').textContent()) ?? '').trim();
      expect.ok(/they type their answer/i.test(edited), `the card says people now type their answer ("${edited}")`);
      await page.getByTestId('ads-editor-form-question-usual-0').click({ timeout: WAIT });
      expect.equal(await page.getByTestId('ads-editor-form-question-label-0').inputValue({ timeout: WAIT }), 'Full name', 'Use the usual words puts back "Full name"');
      expect.equal(await page.getByTestId('ads-editor-form-question-usual-0').count(), 0, 'and is offered no more');
      await openLead(page, 1);
      await page.getByTestId('ads-editor-form-question-label-1').fill(EMAIL_WORDS, { timeout: WAIT });
      await keep(page, expect);
      expect.ok(await saveEditor(page), `Save leaves nothing unsaved (${await refusalShown(page)})`);
      const first = ['full_name', EMAIL_WORDS, 'phone_number'];
      expect.equal((await savedAd(h, expect, d.ad.id)).leadForm?.questions ?? null, first, 'the undone edit saves as full_name, the edited one as its words, in place');
      await page.reload();
      await openAdLevel(page, d.ad.id);
      await openQuestions(page);
      const rows = await leadRows(page);
      expect.equal(rows.map((r) => [isUsual(r.key) ? r.key : 'own', r.name]), [['full_name', 'Full name'], ['own', EMAIL_WORDS], ['phone_number', 'Phone number']], 'after a reload the edited question is one of your own, in its place');
      expect.ok((await addMenu(page))['email'] === true, 'and the usual Email question can be added again');
      await addQuestion(page, 'email');
      await keep(page, expect);
      expect.ok(await saveEditor(page), `Save leaves nothing unsaved (${await refusalShown(page)})`);
      expect.equal((await savedAd(h, expect, d.ad.id)).leadForm?.questions ?? null, [...first, 'email'], 'the usual Email added after it saves as email');
    } finally {
      await page.context().close();
    }
  },

  async 'a blank question or one over 200 characters is named on its card and holds Use this form; none is dropped'({ h, expect }) {
    const d = await leadDraft(h, expect);
    const page = await adInEditor(h, d);
    const keepButton = page.getByTestId('ads-editor-form-keep');
    try {
      await openQuestions(page);
      await addQuestion(page, 'own');
      await page.getByTestId('ads-editor-form-question-label-3').waitFor({ state: 'visible', timeout: WAIT });
      let rows = await leadRows(page);
      expect.ok(/write the question/i.test(rows[3]?.problem ?? ''), `a new question of your own left blank is named on its card (${JSON.stringify(rows[3] ?? null)})`);
      expect.equal(await keepButton.isEnabled(), false, 'and Use this form cannot be pressed');
      await openLead(page, 0);
      await page.getByTestId('ads-editor-form-question-label-0').fill('', { timeout: WAIT });
      rows = await leadRows(page);
      expect.ok(/write the question/i.test(rows[0]?.problem ?? ''), `a usual question whose words are taken away is named too (${JSON.stringify(rows[0] ?? null)})`);
      await page.getByTestId('ads-editor-form-question-usual-0').click({ timeout: WAIT });
      await openLead(page, 3);
      await page.getByTestId('ads-editor-form-question-label-3').fill(LONG_201, { timeout: WAIT });
      rows = await leadRows(page);
      expect.ok(/at most 200/i.test(rows[3]?.problem ?? ''), `201 characters are named on the card (${JSON.stringify(rows[3] ?? null)})`);
      expect.equal(rows[0]?.problem, '', 'the restored usual question carries no problem');
      expect.equal(await keepButton.isEnabled(), false, 'and Use this form still cannot be pressed');
      await page.getByTestId('ads-editor-form-question-label-3').fill(LONG_200, { timeout: WAIT });
      rows = await leadRows(page);
      expect.equal(rows.map((r) => r.problem), ['', '', '', ''], '200 characters are taken');
      await keep(page, expect);
      expect.ok(await saveEditor(page), `Save leaves nothing unsaved (${await refusalShown(page)})`);
      expect.equal((await savedAd(h, expect, d.ad.id)).leadForm?.questions ?? null, [...DEFAULT, LONG_200], 'ads.get keeps all four, the long one whole');
    } finally {
      await page.context().close();
    }
  },

  async "a question of your own worded as a usual question's name stays your own and is not kept twice"({ h, expect }) {
    const d = await leadDraft(h, expect);
    const page = await adInEditor(h, d);
    try {
      await openQuestions(page);
      await addOwn(page, 'email');
      const before = await leadRows(page);
      expect.equal(before.map((r) => (isUsual(r.key) ? r.key : 'own')), [...DEFAULT, 'own'], 'the builder holds the three usual questions and one of your own worded "email"');
      if (before[3]?.problem && !(await page.getByTestId('ads-editor-form-keep').isEnabled())) return;
      await keep(page, expect);
      expect.ok(await saveEditor(page), `Save leaves nothing unsaved (${await refusalShown(page)})`);
      const kept = (await savedAd(h, expect, d.ad.id)).leadForm?.questions ?? [];
      expect.equal(kept.length, new Set(kept).size, `no question is kept twice (${JSON.stringify(kept)})`);
      await page.reload();
      await openAdLevel(page, d.ad.id);
      await openQuestions(page);
      const after = await leadRows(page);
      expect.equal(after.map((r) => [isUsual(r.key) ? r.key : 'own', r.name]), [...before.map((r) => [isUsual(r.key) ? r.key : 'own', r.name])], `after a reload the question of your own is still your own, worded as typed (${JSON.stringify(after)})`);
    } finally {
      await page.context().close();
    }
  },

  async 'a lead form takes 20 questions at most: Add turns off at 20, and all 20 save in order'({ h, expect }) {
    const d = await leadDraft(h, expect);
    const page = await adInEditor(h, d);
    try {
      await openQuestions(page);
      for (const q of ['first_name', 'last_name', 'city', 'company_name']) await addQuestion(page, q);
      for (const q of THIRTEEN.slice(0, 12)) await addOwn(page, q);
      expect.equal(await page.getByTestId('ads-editor-form-add-question').isEnabled(), true, 'with 19 questions Add can still be pressed');
      const last = THIRTEEN[12] ?? '';
      await addOwn(page, last);
      expect.equal((await leadRows(page)).length, 20, 'the form holds 20 questions');
      expect.equal(await page.getByTestId('ads-editor-form-add-question').isEnabled(), false, 'and Add turns off');
      await keep(page, expect);
      expect.ok(await saveEditor(page), `Save leaves nothing unsaved (${await refusalShown(page)})`);
      expect.equal((await savedAd(h, expect, d.ad.id)).leadForm?.questions ?? null, [...USUAL, ...THIRTEEN], 'ads.get keeps all 20, in order');
    } finally {
      await page.context().close();
    }
  },

  async "picking one of the page's own forms keeps its ref in place of the built form"({ h, expect }) {
    const d = await leadDraft(h, expect);
    const page = await adInEditor(h, d);
    try {
      await page.getByTestId('ads-editor-lead-form-remove').click({ timeout: WAIT });
      const pick = page.getByTestId('ads-editor-lead-form-pick');
      await pick.getByRole('combobox').first().click({ timeout: WAIT });
      await page.getByRole('option', { name: /Contact us/ }).click({ timeout: WAIT });
      expect.ok(await saveEditor(page), `Save leaves nothing unsaved (${await refusalShown(page)})`);
      const kept = await savedAd(h, expect, d.ad.id);
      expect.ok(typeof kept.leadFormRef === 'string' && kept.leadFormRef.endsWith('-form-made-there'), `ads.get names the page's form (${JSON.stringify(kept.leadFormRef ?? null)})`);
      expect.equal(kept.leadForm, null, 'and keeps no built form');
      await page.reload();
      await openAdLevel(page, d.ad.id);
      const chosen = ((await pick.textContent({ timeout: WAIT })) ?? '').trim();
      expect.ok(chosen.includes('Contact us'), `after a reload the picker shows the page's form ("${chosen}")`);
    } finally {
      await page.context().close();
    }
  },

  async 'a running lead form ad shows which question fills which field, saves a change to it, and lists answers not added'({ h, expect }) {
    const lead = await leadAd(h, expect);
    if (!lead.ad.adCampaignId) throw new Error('the running lead form ad sits in no Ad campaign');
    fakeAds(h).answer(lead.ref, lead.adRef, { full_name: 'Marta Kowalczyk' });
    await done(expect, rest(h, ADMIN), A.LeadSync, { adAccountId: lead.accountId }, 'reading the lead form answers');
    const rejected = await poll(async () => {
      const r = await done(expect, rest(h, SAM), A.LeadRejectedList, { adId: lead.ad.id }, 'reading the answers not added');
      return r.rejected.length > 0 ? r.rejected : null;
    }, 'the answer with no email or phone among those not added', 30_000);
    const page = await adInEditor(h, { ad: lead.ad, campaignId: lead.ad.adCampaignId }, ADMIN);
    try {
      expect.ok((await summary(page)).endsWith('Full name, Email, Phone number'), `the built form's line lists its questions by their words ("${await summary(page)}")`);
      expect.equal(await page.getByTestId('ads-editor-lead-form-edit').count(), 0, 'and, at the network, offers no edit');
      const mapping = page.getByTestId('ads-editor-lead-mapping');
      expect.ok(await shows(mapping), `the mapping shows (${await words(page)})`);
      const shown: Record<string, string> = {};
      for (const q of DEFAULT) shown[q] = ((await page.getByTestId(`ads-editor-mapping-${q}`).textContent({ timeout: WAIT })) ?? '').trim();
      expect.equal(shown, { full_name: 'Full name', email: 'Email', phone_number: 'Phone' }, 'each question names the Contact field it fills');
      await page.getByTestId('ads-editor-mapping-full_name').click({ timeout: WAIT });
      await page.getByRole('option', { name: 'First name', exact: true }).click({ timeout: WAIT });
      await page.getByTestId('ads-editor-mapping-save').click({ timeout: WAIT });
      const saved = await poll(async () => {
        const r = await done(expect, rest(h, SAM), A.LeadRejectedList, { adId: lead.ad.id }, "reading the form's mapping");
        return r.form?.mapping['full_name'] === 'firstName' ? r.form.mapping : null;
      }, 'the mapping change to be kept', WAIT).catch(() => null);
      expect.ok(saved !== null, `Save mapping keeps Full name filling the first name (${await words(page)})`);
      const text = ((await mapping.textContent()) ?? '').replace(/\s+/g, ' ');
      expect.ok(text.includes('Answers not added as Contacts') && text.includes(rejected[0]?.reason ?? '\u0000'), `the answer not added shows with why ("${text}")`);
    } finally {
      await page.context().close();
    }
  },

  async "a User without manage settings in Marketing is offered no change to a running ad's mapping"({ h, expect }) {
    const lead = await leadAd(h, expect);
    if (!lead.ad.adCampaignId) throw new Error('the running lead form ad sits in no Ad campaign');
    refused(expect, await call(rest(h, SAM), A.LeadMappingUpdate, { adId: lead.ad.id, mapping: { full_name: 'firstName' } }), 'forbidden', 'Sam, a User, changing the mapping through REST');
    const page = await adInEditor(h, { ad: lead.ad, campaignId: lead.ad.adCampaignId });
    try {
      const mapping = page.getByTestId('ads-editor-lead-mapping');
      expect.ok(await shows(mapping), `Sam reads the mapping (${await words(page)})`);
      const offered: string[] = [];
      for (const q of DEFAULT) if (await page.getByTestId(`ads-editor-mapping-${q}`).isEnabled()) offered.push(`the ${q} field choice`);
      if ((await page.getByTestId('ads-editor-mapping-save').count()) > 0) offered.push('Save mapping');
      expect.equal(offered, [], 'and is offered no change to it that the server refuses him');
    } finally {
      await page.context().close();
    }
  },

  async "another Sub-account's lead form ad is not found in the editor or through the tools"({ h, expect }) {
    const d = await leadDraft(h, expect);
    const browser = await h.browser();
    const page = await browser.page({ as: BIRCH_ADMIN, subAccount: 'Birch' });
    try {
      await page.goto(browser.path('Birch', `marketing/ad-campaigns/${d.campaignId}`));
      const error = page.getByTestId('ads-editor-error');
      expect.ok(await shows(error), `Birch's Admin opening Acme's Ad campaign gets a not-found notice (${await words(page)})`);
      expect.ok(((await error.textContent()) ?? '').includes('no longer exists'), `that says so ("${(await error.textContent()) ?? ''}")`);
      expect.equal(await page.getByTestId('ads-editor-ad').count(), 0, 'and no ad of it');
    } finally {
      await page.context().close();
    }
    const birch = rest(h, BIRCH_ADMIN, 'Birch');
    refused(expect, await call(birch, A.AdGet, { id: d.ad.id }), 'not_found', "Birch's Admin reading Acme's ad");
    refused(expect, await birch.call(A.AdUpdate.name, { id: d.ad.id, leadForm: { name: 'Birch was here', questions: ['email'] } }), 'not_found', "Birch's Admin changing Acme's lead form");
    expect.equal((await savedAd(h, expect, d.ad.id)).leadForm?.questions ?? null, DEFAULT, "Acme's form is unchanged");
  },

  async 'without edit in Marketing, Save of a lead form change is refused, the change kept unsaved and nothing changed'({ h, expect }) {
    const d = await leadDraft(h, expect);
    const page = await adInEditor(h, d);
    try {
      await openQuestions(page);
      await addOwn(page, OWN_DAY);
      await keep(page, expect);
      await withRole(h, SAM, lacking('marketing', ['edit']), async () => {
        await page.getByTestId('ads-editor-save').click({ timeout: WAIT });
        const notice = page.locator('[data-testid="ads-editor-refusal"], [data-testid="ads-editor-lead-form"] [role="alert"], [role="alert"]').first();
        const shown = await notice.waitFor({ state: 'visible', timeout: WAIT }).then(async () => ((await notice.textContent()) ?? '').trim(), () => '');
        expect.ok(/permission|allow|right/i.test(shown), `the permission refusal shows ("${shown}"; the page: ${await words(page)})`);
        expect.equal(await page.getByTestId('ads-editor-unsaved').count(), 1, 'the change stays unsaved');
        refused(expect, await rest(h, SAM).call(A.AdUpdate.name, { id: d.ad.id, leadForm: { name: 'Kitchen', questions: ['email'] } }), 'forbidden', 'the same change through REST');
      });
      expect.equal((await savedAd(h, expect, d.ad.id)).leadForm?.questions ?? null, DEFAULT, 'the form is unchanged');
    } finally {
      await page.context().close();
    }
  },

  async 'one to three prompts save and reload with their line breaks, in the order set'({ h, expect }) {
    const c = await done(expect, rest(h, SAM), CollectorMake, { name: `Kitchen fitting stories ${++collectors}` }, 'creating a Video collector');
    expect.equal(c.questions.items.length, 3, 'a new Video collector asks three prompts');
    const page = await collectorBuilder(h, c.id);
    try {
      await toPrompts(page);
      expect.equal((await promptRows(page)).map((r) => r.name), c.questions.items, 'the Questions page shows its three prompts');
      expect.equal(await page.getByTestId('vc-question-add').isEnabled(), false, 'with three, Add cannot be pressed');
      await page.getByTestId('vc-question-remove-2').click({ timeout: WAIT });
      await page.getByTestId('vc-question-remove-1').click({ timeout: WAIT });
      expect.equal((await promptRows(page)).length, 1, 'two removed leave one');
      expect.equal(await page.getByTestId('vc-question-remove-0').isEnabled(), false, 'and the last one cannot be removed');
      await page.getByTestId('vc-question-add').click({ timeout: WAIT });
      await page.getByTestId('vc-question-1').fill(JOB, { timeout: WAIT });
      await page.getByTestId('vc-question-add').click({ timeout: WAIT });
      await page.getByTestId('vc-question-2').fill(AGAIN, { timeout: WAIT });
      await openPrompt(page, 0);
      await page.getByTestId('vc-question-0').fill(WHY, { timeout: WAIT });
      await move(page, 'vc-questions', 2, 'up');
      const want = [WHY, AGAIN, JOB];
      expect.equal(await page.getByTestId('vc-question-add').isEnabled(), false, 'three again, Add turns off');
      const preview = (await page.getByTestId('collector-preview').textContent()) ?? '';
      const flat = (s: string) => s.replace(/\s+/g, ' ');
      expect.ok(want.every((p) => flat(preview).includes(flat(p))), `the live preview shows the three prompts ("${flat(preview)}")`);
      expect.ok(flat(preview).indexOf(flat(AGAIN)) < flat(preview).indexOf(flat(JOB)), 'in the order set');
      expect.ok(await saveCollector(page), `Save leaves nothing unsaved (${await refusedNotice(page)})`);
      expect.equal((await collectorOf(h, expect, c.id)).questions.items, want, 'testimonials.collectors.get keeps the three prompts as typed, line breaks and order included');
      await page.reload();
      await page.getByTestId('collector-builder').waitFor({ state: 'visible', timeout: WAIT });
      await toPrompts(page);
      expect.equal(await promptBoxes(page), want, "after a reload each card's box holds its prompt with its line breaks, in order");
      await openPrompt(page, 2);
      await page.getByTestId('vc-question-remove-2').click({ timeout: WAIT });
      await page.getByTestId('vc-question-remove-1').click({ timeout: WAIT });
      expect.ok(await saveCollector(page), `Save of one prompt leaves nothing unsaved (${await refusedNotice(page)})`);
      expect.equal((await collectorOf(h, expect, c.id)).questions.items, [WHY], 'a single prompt saves alone');
    } finally {
      await page.context().close();
    }
  },

  async "a prompt's line breaks show in the builder's preview as they do in its box"({ h, expect }) {
    const c = await done(expect, rest(h, SAM), CollectorMake, { name: `Bathroom stories ${++collectors}`, questions: { items: [WHY, JOB] } }, 'creating a Video collector with two prompts of two lines');
    const page = await collectorBuilder(h, c.id);
    try {
      await toPrompts(page);
      const preview = await shownText(page, 'collector-questions');
      expect.ok(preview.includes(WHY) && preview.includes(JOB), `the preview shows each prompt on its two lines (${JSON.stringify(preview)})`);
    } finally {
      await page.context().close();
    }
  },

  async 'the record and upload switches keep one button shown, save, and the preview follows'({ h, expect }) {
    const c = await done(expect, rest(h, SAM), CollectorMake, { name: `Patio stories ${++collectors}` }, 'creating a Video collector');
    const page = await collectorBuilder(h, c.id);
    const record = page.getByTestId('vc-hide-record');
    const upload = page.getByTestId('vc-hide-upload');
    try {
      await toPrompts(page);
      await record.click({ timeout: WAIT });
      expect.equal(await upload.isDisabled(), true, 'with the record button hidden, the upload button cannot be hidden too');
      expect.equal([await page.getByTestId('collector-record').count(), await page.getByTestId('collector-upload').count()], [0, 1], 'the preview shows the upload button alone');
      expect.ok(await saveCollector(page), `Save leaves nothing unsaved (${await refusedNotice(page)})`);
      let kept = (await collectorOf(h, expect, c.id)).questions;
      expect.equal([kept.hideRecord, kept.hideUpload], [true, false], 'testimonials.collectors.get keeps the record button hidden');
      await record.click({ timeout: WAIT });
      await upload.click({ timeout: WAIT });
      expect.equal(await record.isDisabled(), true, 'and the other way round');
      expect.equal([await page.getByTestId('collector-record').count(), await page.getByTestId('collector-upload').count()], [1, 0], 'the preview shows the record button alone');
      expect.ok(await saveCollector(page), `Save leaves nothing unsaved (${await refusedNotice(page)})`);
      kept = (await collectorOf(h, expect, c.id)).questions;
      expect.equal([kept.hideRecord, kept.hideUpload, kept.items], [false, true, c.questions.items], 'the upload button hidden, the prompts untouched');
    } finally {
      await page.context().close();
    }
  },

  async "a refusal at questions.items.N shows on card N alone, and the collector is unchanged"({ h, expect }) {
    const c = await done(expect, rest(h, SAM), CollectorMake, { name: `Roof stories ${++collectors}` }, 'creating a Video collector');
    const page = await collectorBuilder(h, c.id);
    const tooLong = 'Tell us about the roof before we came, what we found when we got up there, how long the work took, what the weather did while we were on it, and how the house has kept dry since we finished the job for you. '.repeat(3).slice(0, 501);
    try {
      await toPrompts(page);
      await openPrompt(page, 2);
      await page.getByTestId('vc-question-2').fill(tooLong, { timeout: WAIT });
      await page.getByTestId('collector-save').click({ timeout: WAIT });
      const notice = page.getByTestId('collector-refused');
      expect.ok(await shows(notice), `Save of a 501-character prompt is refused (${await words(page)})`);
      let rows = await promptRows(page);
      expect.ok(rows[2]?.problem !== '' && rows[0]?.problem === '' && rows[1]?.problem === '', `the refusal shows on the third card alone (${JSON.stringify(rows.map((r) => r.problem))})`);
      expect.equal(await page.getByTestId('collector-unsaved').count(), 1, 'the change stays unsaved');
      await page.getByTestId('vc-question-2').fill(AGAIN, { timeout: WAIT });
      await openPrompt(page, 1);
      await page.getByTestId('vc-question-1').fill('   ', { timeout: WAIT });
      await page.getByTestId('collector-save').click({ timeout: WAIT });
      rows = await poll(async () => {
        const now = await promptRows(page);
        return now[1]?.problem ? now : null;
      }, 'the second refusal to show', WAIT).catch(async () => promptRows(page));
      expect.ok(rows[1]?.problem !== '' && rows[0]?.problem === '' && rows[2]?.problem === '', `a prompt of spaces alone is refused on the second card alone (${JSON.stringify(rows.map((r) => r.problem))}; notice "${await refusedNotice(page)}")`);
      const after = await collectorOf(h, expect, c.id);
      expect.equal([after.questions.items, after.updatedAt], [c.questions.items, c.updatedAt], 'the collector is unchanged');
    } finally {
      await page.context().close();
    }
  },

  async 'a refusal on a card does not move to another prompt when an earlier card is removed'({ h, expect }) {
    const c = await done(expect, rest(h, SAM), CollectorMake, { name: `Driveway stories ${++collectors}` }, 'creating a Video collector');
    const page = await collectorBuilder(h, c.id);
    try {
      await toPrompts(page);
      await openPrompt(page, 1);
      await page.getByTestId('vc-question-1').fill('   ', { timeout: WAIT });
      await page.getByTestId('collector-save').click({ timeout: WAIT });
      expect.ok(await shows(page.getByTestId('collector-refused')), 'Save of a blank second prompt is refused');
      expect.ok(((await promptRows(page))[1]?.problem ?? '') !== '', 'on the second card');
      await page.getByTestId('vc-question-remove-0').click({ timeout: WAIT });
      const rows = await promptRows(page);
      const third = c.questions.items[2] ?? '';
      const wrong = rows.find((r) => r.name === third && r.problem !== '');
      expect.ok(wrong === undefined, `with the first card removed, the refusal is not said on "${third}", which was never refused (${JSON.stringify(rows)})`);
    } finally {
      await page.context().close();
    }
  },

  async "the builder's Questions page renders in the dark theme, its cards and prompt box readable"({ h, expect }) {
    const c = await done(expect, rest(h, SAM), CollectorMake, { name: `Hallway stories ${++collectors}` }, 'creating a Video collector');
    const page = await collectorBuilder(h, c.id, { dark: true });
    try {
      const dark = ((await page.locator('html').getAttribute('class')) ?? '').split(/\s+/).includes('dark');
      expect.ok(dark, `the app shows the User's dark theme (html class "${(await page.locator('html').getAttribute('class')) ?? ''}")`);
      await toPrompts(page);
      await openPrompt(page, 0);
      const pane = await coloursOf(page, 'collector-pane-questions');
      const box = await coloursOf(page, 'vc-question-0');
      const name = await coloursOf(page, 'vc-question-row-1');
      expect.ok(luminance(pane.background) < 0.2, `the Questions page is dark (${pane.background})`);
      expect.ok(luminance(box.background) < 0.2, `the prompt's box is dark (${box.background})`);
      expect.ok(contrast(luminance(box.colour), luminance(box.background)) >= 4.5, `and its words readable (${box.colour} on ${box.background})`);
      expect.ok(contrast(luminance(name.colour), luminance(name.background)) >= 4.5, `a closed card's words are readable (${name.colour} on ${name.background})`);
      expect.equal(await page.getByTestId('vc-question-0').inputValue(), c.questions.items[0], 'the box holds the prompt');
    } finally {
      await page.context().close();
    }
  },

  async "another Sub-account's Video collector is not found in the builder or through the tools"({ h, expect }) {
    const c = await done(expect, rest(h, SAM), CollectorMake, { name: `Garden stories ${++collectors}` }, 'creating a Video collector');
    const page = await collectorBuilder(h, c.id, { who: BIRCH_ADMIN, subAccount: 'Birch' });
    try {
      const notice = page.getByText('This Video collector does not exist here');
      expect.ok(await shows(notice), `Birch's Admin opening Acme's Video collector is told it does not exist there (${await words(page)})`);
      expect.equal(await page.getByTestId('vc-questions').count() + (await page.getByTestId('collector-save').count()), 0, 'with no prompts and no Save');
    } finally {
      await page.context().close();
    }
    const birch = rest(h, BIRCH_ADMIN, 'Birch');
    refused(expect, await call(birch, CollectorRead, { id: c.id }), 'not_found', "Birch's Admin reading Acme's Video collector");
    refused(expect, await call(birch, CollectorSet, { id: c.id, questions: { items: ['Birch was here'] } }), 'not_found', "Birch's Admin changing its prompts");
    expect.equal((await collectorOf(h, expect, c.id)).questions.items, c.questions.items, 'its prompts are unchanged');
  },

  async 'without edit in Reputation, Save of a prompt change is refused, the change kept unsaved and nothing changed'({ h, expect }) {
    const c = await done(expect, rest(h, SAM), CollectorMake, { name: `Window stories ${++collectors}` }, 'creating a Video collector');
    const page = await collectorBuilder(h, c.id);
    try {
      await toPrompts(page);
      await openPrompt(page, 0);
      await page.getByTestId('vc-question-0').fill(WHY, { timeout: WAIT });
      await withRole(h, SAM, lacking('reputation', ['edit']), async () => {
        await page.getByTestId('collector-save').click({ timeout: WAIT });
        expect.ok(await shows(page.getByTestId('collector-refused')), `the refusal shows (${await words(page)})`);
        expect.ok(/permission|allow|right/i.test(await refusedNotice(page)), `as the permission refusal ("${await refusedNotice(page)}")`);
        expect.equal(await page.getByTestId('collector-unsaved').count(), 1, 'the change stays unsaved');
        expect.equal(await page.getByTestId('vc-question-0').inputValue(), WHY, 'and on screen');
        refused(expect, await call(rest(h, SAM), CollectorSet, { id: c.id, questions: { items: [WHY] } }), 'forbidden', 'the same change through REST');
      });
      expect.equal((await collectorOf(h, expect, c.id)).questions.items, c.questions.items, 'the prompts are unchanged');
    } finally {
      await page.context().close();
    }
  },
};

export default checks;
