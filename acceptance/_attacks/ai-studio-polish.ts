// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { AttackChecks } from '../../tests/src/acceptance/attacks.ts';
import type { Expect } from '../../tests/src/acceptance/types.ts';
import type { BrowserPage } from '../../tests/src/browser.ts';
import type { Harness } from '../../tests/src/boot.ts';
import { FakeAiError, type ModelAnswer, type ModelKind } from '../../tests/src/fakes-ai.ts';
import type { Out } from '../contracts/shared.ts';
import { aiReservationIds, aiUsage, charged, mark, newSince, script, sent, settleUsage } from '../_support/ai-gateway.ts';
import { K, calendar } from '../_support/calendars.ts';
import { funded } from '../_support/email.ts';
import { OWNER, accountScope } from '../_support/money.ts';
import { reservation } from '../_support/wallet-tools.ts';
import { ADMIN, BIRCH_ADMIN, PL, S, USER, call, done, files, getProject, pageFile, poll, refused, rest, type Project } from '../sites/helpers.ts';
import { appPage, askAi, panelText, shows, statusOf, until, words } from '../sites/editor-browser.spec.ts';

type Generation = Out<typeof S.GenerationGet>;
type Planned = { path: string; title: string; kind: string };
type Section = { block: string } & Record<string, unknown>;
type Frame = ReturnType<BrowserPage['frameLocator']>;

const WAIT = 30_000;
const IMAGE = 'ai.image';

const json = (value: unknown): ModelAnswer => ({ text: JSON.stringify(value) });
const outline = (pages: readonly Planned[], name?: unknown, business = 'Bayside Dental'): ModelAnswer => json({ ...(name === undefined ? {} : { name }), business, pages });
const pageAnswer = (title: string, sections: readonly Section[]): ModelAnswer => json({ title, description: `${title} at Bayside Dental, a family dentist in Leeds.`, sections });
const plain = (headline: string): Section[] => [
  { block: 'hero', headline, subheadline: 'Gentle check-ups, hygiene and whitening for the whole family in Leeds.', buttonText: 'Ask for an appointment', layout: 'centered' },
  { block: 'features', title: 'What we do', items: [{ title: 'Check-ups', text: 'A calm look at your teeth and gums.' }, { title: 'Hygiene', text: 'A clean that leaves your smile fresh.' }, { title: 'Whitening', text: 'A brighter smile, done safely.' }] },
  { block: 'cta', title: 'Ready for your visit?', buttonText: 'Ask for an appointment' },
];
const HOME: Planned = { path: '/', title: 'Home', kind: 'home' };
const CONTACT: Planned = { path: '/contact', title: 'Contact', kind: 'contact' };
const SITE: readonly Planned[] = [HOME, CONTACT];
const ONE: readonly Planned[] = [HOME];
const draftOf = (p: Planned) => pageAnswer(p.title, plain(`${p.title}: first draft`));
const reviewOf = (p: Planned) => pageAnswer(p.title, plain(`${p.title}: smiles you can count on`));
const pagesOf = (pages: readonly Planned[]): ModelAnswer[] => pages.flatMap((p) => [draftOf(p), reviewOf(p)]);
const SITE_PROMPT = 'Bayside Dental, a family dentist in Leeds: check-ups, hygiene and whitening, with a contact form. Warm, plain words.';

function gate(): { wait: Promise<void>; open: () => void } {
  let open = () => {};
  const wait = new Promise<void>((resolve) => {
    open = resolve;
  });
  return { wait, open };
}

const textCalls = (h: Harness, since: number) => sent(h, since).filter((c) => c.kind === 'text');
const isOutline = (prompt: string) => /Plan a \d+-page /.test(prompt);

function drain(h: Harness): void {
  if (h.fakes.ai.pending() > 0) h.fakes.ai.reset();
}

const read = (h: Harness, expect: Expect, id: string, who = USER) => done(expect, rest(h, who), S.GenerationGet, { id }, 'reading the draft');

async function ended(h: Harness, expect: Expect, id: string, what: string): Promise<Generation> {
  for (let minute = 0; minute < 12; minute++) {
    const g = await read(h, expect, id);
    if (g.status !== 'running') return g;
    await h.clock.advance(60_000);
  }
  throw new Error(`${what}: still being written after 12 minutes`);
}

async function turnCalls(h: Harness, id: string): Promise<{ attempt: string; open: boolean; waived: boolean; cost: number }[]> {
  const { rows } = await h.pools.migrator.query<{ turn_id: string; turn_open: boolean; waived: boolean; cost: string | null }>(
    "SELECT turn_id, turn_open, waived, cost_micros::text AS cost FROM ai_calls WHERE turn_id LIKE 'sites.generation:' || $1 || ':%' ORDER BY at",
    [id],
  );
  return rows.map((r) => ({ attempt: r.turn_id.split(':').at(-1) ?? '', open: r.turn_open, waived: r.waived, cost: Number(r.cost ?? 0) }));
}

async function textCharges(h: Harness, expect: Expect, before: Awaited<ReturnType<typeof aiUsage>>): Promise<number[]> {
  return charged(newSince(await aiUsage(h, expect), before))
    .filter((u) => u.item !== IMAGE)
    .map((u) => u.charge?.amountMicros ?? 0);
}

async function stillHeld(h: Harness, expect: Expect, holds: readonly string[]): Promise<string[]> {
  const fresh = (await aiReservationIds(h)).filter((id) => !holds.includes(id));
  const states = await Promise.all(fresh.map(async (id) => ({ id, state: (await reservation(h, expect, id)).state })));
  return states.filter((r) => r.state === 'held').map((r) => r.id);
}

async function pageWords(h: Harness, expect: Expect, project: Project): Promise<string> {
  const got = await files(h, expect, project);
  return project.pages.map((p) => JSON.stringify(pageFile(got, p.id).json)).join(' ');
}

const PROVIDER_SAID = 'Resource exhausted (RESOURCE_EXHAUSTED): quota exceeded for aiplatform.googleapis.com/generate_content_requests_per_minute_per_project_per_base_model. See https://cloud.google.com/vertex-ai/generative-ai/docs/error-code-429 for more.';
const PROVIDER_WORDS = [/resource.exhausted/i, /googleapis/i, /https?:\/\//i, /quota exceeded/i, /error-code/i, /per_minute/i, /\binternal\b/i, /\bundefined\b/i, /\bstack\b/i];
const leaked = (said: string): string[] => PROVIDER_WORDS.filter((p) => p.test(said)).map(String);

function providerFails(h: Harness, kinds: readonly ModelKind[], code: 'unavailable' | 'rejected'): () => void {
  const port = h.fakes.ai.provider;
  const real = port.generate;
  port.generate = (request) => (kinds.includes(request.kind ?? 'text') ? Promise.reject(new FakeAiError(code, PROVIDER_SAID)) : real.call(port, request));
  return () => {
    port.generate = real;
  };
}

async function namedBy(h: Harness, expect: Expect, name: unknown, what: string): Promise<{ project: string; generation: string }> {
  script(h, [outline(ONE, name), ...pagesOf(ONE)]);
  try {
    const made = await done(expect, rest(h, USER), S.ProjectGenerate, { type: 'website', prompt: SITE_PROMPT, pages: 1, confirm: true }, what);
    if (!made.project || !made.generation) throw new Error(`${what}: the draft was not delivered in the request: ${JSON.stringify(made.generation)}`);
    return { project: made.project.name, generation: made.generation.name };
  } finally {
    drain(h);
  }
}

async function consultation(h: Harness, expect: Expect): Promise<{ id: string; name: string }> {
  const name = 'Bayside whitening consultation';
  const listed = (await done(expect, rest(h, USER), K.CalendarList, {}, 'listing the Calendars')).calendars;
  const found = listed.find((c) => c.name === name);
  if (found) return { id: found.id, name };
  const made = await calendar(h, expect, name, { durationMinutes: 60, slotIntervalMinutes: 60 });
  return { id: made.id, name };
}

const FUNNEL: readonly Planned[] = [
  { path: '/', title: 'Book your consultation', kind: 'booking' },
  { path: '/thank-you', title: 'You are booked', kind: 'thank-you' },
];

async function bookedFunnel(h: Harness, expect: Expect, prompt: string, hero: { headline: string; subheadline: string }, step: string, what: string): Promise<{ words: string; notes: string[]; brief: string }> {
  await funded(h, expect);
  const cal = await consultation(h, expect);
  const booking: Section[] = [
    { block: 'hero', ...hero, layout: 'split' },
    { block: 'steps', title: 'What to expect', items: [{ title: 'Pick a time', text: step }, { title: 'Meet your dentist', text: 'We look at your smile and talk through whitening.' }], buttonText: 'Book my visit' },
    { block: 'cta', title: 'Ready to come in?', buttonText: 'Book my visit' },
  ];
  const thanks: Section[] = [
    { block: 'hero', headline: 'You are booked', subheadline: 'We look forward to seeing you at Bayside Dental.', layout: 'centered' },
    { block: 'steps', title: 'Before your visit', items: [{ title: 'Note the time', text: 'Put it in your diary.' }, { title: 'Bring your questions', text: 'We are happy to answer them.' }] },
  ];
  const b = pageAnswer('Book your consultation', booking);
  const t = pageAnswer('You are booked', thanks);
  const since = mark(h);
  script(h, [outline(FUNNEL, 'Whitening consultation funnel'), b, b, t, t]);
  try {
    const made = await done(expect, rest(h, USER), S.ProjectGenerate, { type: 'funnel', prompt, pages: 2, calendarId: cal.id, confirm: true }, what);
    if (!made.project || !made.generation) throw new Error(`${what}: no draft was delivered: ${JSON.stringify(made.generation)}`);
    const brief = textCalls(h, since).find((c) => /Write the booking page/.test(c.prompt))?.prompt ?? '';
    return { words: await pageWords(h, expect, made.project), notes: made.generation.notes, brief };
  } finally {
    drain(h);
  }
}

async function editorOn(expect: Expect, page: BrowserPage): Promise<Frame> {
  expect.ok(await shows(page.locator('[data-testid="editor-frame"]'), 60_000, 'attached'), `the editor opens (the page shows: ${await words(page)})`);
  const status = statusOf(page).filter({ hasText: /\S/ }).filter({ hasNotText: /^Loading/ });
  expect.ok(await shows(status, 120_000), `the editor reads its page (it shows: ${await words(page.frameLocator('[data-testid="editor-frame"]'))})`);
  const editor = page.frameLocator('[data-testid="editor-frame"]');
  expect.ok(await shows(askAi(editor), 30_000), `the 'Ask AI' panel shows (the editor shows: ${await words(editor)})`);
  return editor;
}

const draftCard = (editor: Frame) => askAi(editor).locator('.ed-draft').first();
const cardStatus = async (editor: Frame) => (await draftCard(editor).getAttribute('data-status', { timeout: 2_000 }).catch(() => null)) ?? '';

async function litTab(page: BrowserPage): Promise<string> {
  const direct = page.locator('[data-testid^="module-tab-"]:has(> a[aria-current="page"])');
  if ((await direct.count()) > 0) return ((await direct.first().getAttribute('data-testid')) ?? '').replace('module-tab-', '');
  const more = page.getByTestId('module-tab-more');
  if ((await more.count()) === 0) return '';
  await more.click();
  const item = page.locator('[data-testid^="module-page-"][aria-current="page"]');
  const id = (await item.first().getAttribute('data-testid', { timeout: 5_000 }).catch(() => null)) ?? '';
  await page.keyboard.press('Escape');
  return id.replace('module-page-', '');
}

async function newestRecent(h: Harness, page: BrowserPage): Promise<string> {
  const acme = h.world.subAccount('Acme').id;
  const kept = await page.evaluate(() => {
    const store = (globalThis as unknown as { localStorage: { length: number; key(i: number): string | null; getItem(k: string): string | null } }).localStorage;
    const out: Record<string, string> = {};
    for (let i = 0; i < store.length; i++) {
      const k = store.key(i);
      if (k && k.startsWith('madops.recent-pages.')) out[k] = store.getItem(k) ?? '';
    }
    return out;
  });
  const entry = Object.entries(kept).find(([k]) => k.endsWith(`.${acme}`)) ?? Object.entries(kept)[0];
  if (!entry) return '';
  const keys = JSON.parse(entry[1]) as unknown;
  return Array.isArray(keys) && typeof keys[0] === 'string' ? keys[0] : JSON.stringify(kept);
}

const typeIn = (page: BrowserPage) => new URL(page.url()).searchParams.get('type');

async function sharedForm(h: Harness, expect: Expect, formId: string, name: string, link: readonly string[]): Promise<Record<string, string>> {
  const out = await accountScope(h, OWNER).call('shared-items.create', { kind: 'form', name, from: { subAccountId: h.world.subAccount('Birch').id, objectId: formId }, link: link.map((s) => h.world.subAccount(s).id) });
  const item = expect.done<{ copies: { subAccountId: string; objectId: string; state: string }[] }>(out, `saving '${name}' as a template`);
  const copies: Record<string, string> = {};
  for (const s of link) {
    const copy = item.copies.find((c) => c.subAccountId === h.world.subAccount(s).id && c.state !== 'unlinked');
    if (!copy) throw new Error(`'${name}' has no copy in ${s}: ${JSON.stringify(item.copies)}`);
    copies[s] = copy.objectId;
  }
  return copies;
}

const FORM_KINDS = {
  form: {
    tool: 'sites.forms.create',
    template: 'Bayside new patient form template',
    keys: ['email', 'reason'],
    input: { name: 'Bayside new patient form', fields: [{ key: 'email', label: 'Your email', type: 'email', mapTo: 'contact.email', required: true }, { key: 'reason', label: 'What brings you in?', type: 'text' }] },
  },
  survey: {
    tool: 'sites.surveys.create',
    template: 'Bayside visit survey template',
    keys: ['rating', 'comments'],
    input: { name: 'Bayside visit survey', fields: [{ key: 'rating', label: 'How was your visit?', type: 'choice', required: true, options: ['Great', 'Fine', 'Poor'] }, { key: 'comments', label: 'Anything we could do better?', type: 'text' }] },
  },
  quiz: {
    tool: 'sites.quizzes.create',
    template: 'Bayside smile check template',
    keys: ['brush'],
    input: {
      name: 'Bayside smile check',
      fields: [{ key: 'brush', label: 'How often do you brush?', type: 'choice', required: true, options: ['Twice a day', 'Once a day', 'Rarely'], scoring: { 'Twice a day': 5, 'Once a day': 2, Rarely: 0 } }],
      scoring: { mode: 'points', ranges: [{ from: 0, to: 2, result: 'Book a cleaning soon.', title: 'Needs care', colour: '#dc2626' }, { from: 3, to: 5, result: 'Keep it up.', title: 'Healthy smile', colour: '#16a34a' }], categories: [], saveTo: null },
    },
  },
} as const;

const checks: AttackChecks = {
  async 'a draft asked in the background answers once its outline has made the project, named from the outline, and is charged once for what it delivered'({ h, expect }) {
    await funded(h, expect);
    await settleUsage();
    const before = await aiUsage(h, expect);
    const holds = await aiReservationIds(h);
    const since = mark(h);
    const writing = gate();
    script(h, [outline(SITE, 'Bayside Dental family website'), { ...draftOf(HOME), wait: writing.wait }, reviewOf(HOME), draftOf(CONTACT), reviewOf(CONTACT)]);
    let id = '';
    try {
      const asked = await done(expect, rest(h, USER), S.ProjectGenerate, { type: 'website', prompt: SITE_PROMPT, pages: 2, confirm: true, background: true }, 'Sam drafting in the background, as the Studio asks');
      const g = asked.generation;
      if (!g) throw new Error(`no generation came back: ${JSON.stringify(asked)}`);
      id = g.id;
      expect.equal([g.status, asked.project], ['running', null], 'the request answers the draft as running, with no project delivered yet');
      expect.ok(g.projectId !== null, `its project is already made (${JSON.stringify(g)})`);
      expect.equal(g.pages.map((p) => p.path), ['/', '/contact'], 'every planned page is listed');
      expect.ok(g.pages.every((p) => p.state === 'waiting' || p.state === 'writing'), `none written in the request (${JSON.stringify(g.pages.map((p) => p.state))})`);
      expect.equal(g.name, 'Bayside Dental family website', "the draft is named from the outline's name");
      const made = await getProject(h, expect, g.projectId ?? '');
      expect.equal([made.name, made.type, made.pages.map((p) => p.path)], ['Bayside Dental family website', 'website', ['/', '/contact']], 'and so is the project, with its pages');
      const first = textCalls(h, since)[0];
      expect.ok(first !== undefined && isOutline(first.prompt), `the first model call is the outline (${first?.prompt.slice(0, 80) ?? 'none'})`);
      expect.equal(first?.thinking ?? null, 'low', 'the outline asks the model to think briefly');
    } finally {
      writing.open();
    }
    try {
      const end = await ended(h, expect, id, 'the background draft');
      expect.equal([end.status, end.error], ['done', null], 'the background goes on and finishes it');
      const pagesAsked = textCalls(h, since).filter((c) => !isOutline(c.prompt));
      expect.equal(pagesAsked.map((c) => c.thinking), pagesAsked.map(() => null), "the pages' drafts and reviews keep the model's own thinking");
      const answered = textCalls(h, since).filter((c) => c.result === 'answered');
      expect.equal(answered.length, 5, `the AI answered 5 times, the outline and each page's draft and review, none asked twice (${answered.length})`);
      const site = await getProject(h, expect, end.projectId ?? '');
      const said = await pageWords(h, expect, site);
      expect.ok(said.includes('Bayside Dental') && !said.includes('Bayside Dental family website'), "the pages name the business, not the project's own name");
      await settleUsage();
      const charges = await textCharges(h, expect, before);
      const turns = await turnCalls(h, id);
      expect.equal(charges.length, 1, `the Wallet is charged once for its text (${JSON.stringify(charges)})`);
      const live = turns.filter((c) => !c.waived);
      expect.ok(live.length === 5 && turns.every((c) => !c.open), `5 answers charged, no turn left open (${JSON.stringify(turns)})`);
      const billed = charges.reduce((a, b) => a + b, 0);
      const used = live.reduce((a, c) => a + c.cost, 0);
      expect.ok(Math.abs(billed - used) <= live.length, `charged what its answers cost (${billed} charged, ${used} used)`);
      expect.equal(await stillHeld(h, expect, holds), [], 'no hold is left');
    } finally {
      drain(h);
    }
  },

  async 'a background draft discarded while a page is being written keeps its project, charges only the outline it delivered, and saves nothing that lands after'({ h, expect }) {
    await funded(h, expect);
    await settleUsage();
    const before = await aiUsage(h, expect);
    const holds = await aiReservationIds(h);
    const since = mark(h);
    const writing = gate();
    script(h, [outline(SITE, 'Bayside Dental smile website'), { ...draftOf(HOME), wait: writing.wait }, reviewOf(HOME), ...pagesOf([CONTACT])]);
    let id = '';
    try {
      const asked = await done(expect, rest(h, USER), S.ProjectGenerate, { type: 'website', prompt: SITE_PROMPT, pages: 2, confirm: true, background: true }, 'Sam drafting in the background');
      const g = asked.generation;
      if (!g || g.projectId === null) throw new Error(`the draft has no project after its outline: ${JSON.stringify(asked)}`);
      id = g.id;
      await poll(async () => (textCalls(h, since).length >= 2 ? true : null), "the background step asking for Home's draft", 60_000);
      const stopped = await done(expect, rest(h, USER), S.GenerationDiscard, { id }, 'Sam discarding the draft while Home is being written');
      expect.equal(stopped.status, 'discarded', 'the draft is discarded at once');
    } finally {
      writing.open();
    }
    try {
      await poll(async () => (textCalls(h, since).filter((c) => c.result === 'answered').length >= 2 ? true : null), "Home's held answer landing", 60_000);
      await h.clock.advance(1_000);
      const turns = await poll(async () => {
        const now = await turnCalls(h, id);
        return now.length >= 2 && now.every((c) => !c.open) ? now : null;
      }, 'both calls kept under the run and closed', 60_000);
      expect.equal(turns.map((c) => c.waived), [false, true], `the outline it delivered is charged, the late answer waived (${JSON.stringify(turns)})`);
      expect.equal(textCalls(h, since).length, 2, 'the model was asked nothing after the discard');
      const end = await read(h, expect, id);
      expect.equal(end.status, 'discarded', 'the draft stays discarded');
      const site = await getProject(h, expect, end.projectId ?? '');
      expect.equal([site.name, site.pages.map((p) => p.path)], ['Bayside Dental smile website', ['/', '/contact']], 'its project stays, named and with its planned pages');
      expect.ok(!(await pageWords(h, expect, site)).includes('Home: first draft'), 'and the late answer saved nothing into it');
      await settleUsage();
      const charges = await textCharges(h, expect, before);
      expect.equal(charges.length, 1, `the Wallet is charged once (${JSON.stringify(charges)})`);
      expect.ok(Math.abs((charges[0] ?? 0) - (turns[0]?.cost ?? 0)) <= 1, `for the outline alone (${JSON.stringify(charges)} charged, ${turns[0]?.cost ?? 0} its cost)`);
      expect.equal(await stillHeld(h, expect, holds), [], 'no hold is left');
    } finally {
      drain(h);
    }
  },

  async 'a background draft whose outline fails reads in plain words, charges nothing, Retry goes on from the outline, and another Sub-account cannot touch it'({ h, expect }) {
    await funded(h, expect);
    await settleUsage();
    const before = await aiUsage(h, expect);
    const holds = await aiReservationIds(h);
    const restore = providerFails(h, ['text'], 'unavailable');
    let end: Generation;
    try {
      const asked = await done(expect, rest(h, USER), S.ProjectGenerate, { type: 'website', prompt: SITE_PROMPT, pages: 2, confirm: true, background: true }, 'Sam drafting while the model is down');
      const g = asked.generation;
      if (!g) throw new Error(`no generation came back: ${JSON.stringify(asked)}`);
      expect.equal([g.status, g.projectId, g.pages.length], ['running', null, 0], 'the request answers the draft as running, with no project and no pages planned');
      refused(expect, await call(rest(h, BIRCH_ADMIN, 'Birch'), S.GenerationGet, { id: g.id }), 'not_found', "Birch's Admin reading Acme's draft");
      refused(expect, await call(rest(h, BIRCH_ADMIN, 'Birch'), S.GenerationRetry, { id: g.id }), 'not_found', "Birch's Admin retrying Acme's draft");
      refused(expect, await call(rest(h, BIRCH_ADMIN, 'Birch'), S.GenerationDiscard, { id: g.id }), 'not_found', "Birch's Admin discarding Acme's draft");
      end = await ended(h, expect, g.id, 'the draft whose outline keeps failing');
    } finally {
      restore();
    }
    expect.equal([end.status, end.projectId], ['failed', null], 'it stops after its tries, with no project');
    const shown = [end.name, end.doing, end.error ?? '', ...end.notes].join(' | ');
    expect.equal(leaked(shown), [], `what it says is in plain words, no provider internals (${shown})`);
    expect.ok(/\S/.test(end.error ?? ''), `and it says why it stopped (${end.error ?? ''})`);
    await settleUsage();
    expect.equal(await textCharges(h, expect, before), [], 'nothing is charged');
    expect.equal(await stillHeld(h, expect, holds), [], 'no hold is left');
    const told = await poll(async () => {
      const list = await done(expect, rest(h, USER), PL.NotificationList, {}, "reading Sam's Notifications");
      return list.notifications.find((n) => /stopped/i.test(n.title)) ?? null;
    }, 'a Notification that the draft stopped', 60_000);
    expect.equal(leaked(JSON.stringify(told)), [], `its Notification is in plain words (${JSON.stringify(told).slice(0, 400)})`);

    script(h, [outline(SITE, 'Bayside Dental family website'), ...pagesOf(SITE)]);
    const retried = mark(h);
    try {
      const again = await done(expect, rest(h, USER), S.GenerationRetry, { id: end.id }, 'Sam retrying the draft');
      expect.equal(again.status, 'running', 'Retry goes on');
      const finished = await ended(h, expect, end.id, 'the retried draft');
      expect.equal([finished.status, finished.name], ['done', 'Bayside Dental family website'], 'and finishes, named from its outline');
      const outlines = textCalls(h, retried).filter((c) => isOutline(c.prompt));
      expect.equal(outlines.map((c) => c.thinking), ['low'], "the outline asked in the background step thinks briefly too, as the request's does");
      const made = await getProject(h, expect, finished.projectId ?? '');
      expect.equal(made.name, 'Bayside Dental family website', 'as is its project');
      refused(expect, await call(rest(h, BIRCH_ADMIN, 'Birch'), S.ProjectGet, { id: made.id }), 'not_found', "Birch's Admin reading the project it made");
    } finally {
      drain(h);
    }
  },

  async "started in the Studio, a draft opens in the editor naming its type, and a stop's Retry and Discard work there"({ h, expect }) {
    await funded(h, expect);
    const { page, at } = await appPage(h, ADMIN);
    const writing = gate();
    try {
      script(h, [outline(SITE, 'Roundhay family dental website', 'Roundhay Dental'), { ...draftOf(HOME), wait: writing.wait }, reviewOf(HOME), { tooLong: true }]);
      await page.goto(at('sites/studio?type=website'));
      expect.ok(await shows(page.getByTestId('ai-studio'), WAIT), `the Studio opens (the page shows: ${await words(page)})`);
      await page.getByTestId('studio-prompt').fill('Roundhay Dental, a family dentist in Leeds: check-ups and hygiene, with a contact form.');
      const cost = page.getByTestId('studio-cost');
      expect.ok(await until(async () => /Costs at most/.test(await cost.innerText()), 20_000), `the cost shows (${await cost.innerText()})`);
      const answered = page.waitForResponse((r) => new URL(r.url()).pathname.endsWith('/api/sites/projects/generate') && /"confirm"\s*:\s*true/.test(r.request().postData() ?? ''), { timeout: 120_000 });
      await page.getByTestId('studio-start').click();
      const reply = await answered;
      expect.ok(/"background"\s*:\s*true/.test(reply.request().postData() ?? ''), `the Studio asks the draft in the background (${reply.request().postData() ?? ''})`);
      expect.ok(await until(async () => /\/sites\/[0-9a-f-]+\/editor$/.test(new URL(page.url()).pathname), 60_000), `the editor opens once the outline has made the project (at ${page.url()}; the page shows: ${await words(page)})`);
      const editor = await editorOn(expect, page);
      expect.ok(await until(async () => (await cardStatus(editor)) === 'running', 30_000), `Ask AI shows the draft being written (the panel shows: ${await panelText(editor)})`);
      expect.ok(/Building your website/.test(await draftCard(editor).innerText()), `the card names it a website (${await draftCard(editor).innerText()})`);
      writing.open();
      expect.ok(await until(async () => (await cardStatus(editor)) === 'failed', 120_000), `the draft stops on Contact (the panel shows: ${await panelText(editor)})`);
      const projectId = /\/sites\/([0-9a-f-]+)\/editor/.exec(new URL(page.url()).pathname)?.[1] ?? '';
      const list = await done(expect, rest(h, ADMIN), S.GenerationList, {}, 'listing the drafts');
      const g = list.generations.find((x) => x.projectId === projectId);
      if (!g) throw new Error(`no draft of the project ${projectId}: ${JSON.stringify(list.generations.map((x) => [x.name, x.projectId]))}`);
      expect.equal(g.name, 'Roundhay family dental website', 'the draft carries its outline name');
      script(h, [draftOf(CONTACT), { tooLong: true }]);
      await draftCard(editor).getByRole('button', { name: 'Retry', exact: true }).click();
      expect.ok(await until(async () => h.fakes.ai.pending() === 0, 60_000), `Retry goes on with the draft, asking the model again (${h.fakes.ai.pending()} answers left)`);
      expect.ok(await until(async () => (await read(h, expect, g.id, ADMIN)).status === 'failed', 120_000), 'until it stops again');
      expect.ok(await until(async () => (await cardStatus(editor)) === 'failed', 30_000), `the card says so (the panel shows: ${await panelText(editor)})`);
      const afterRetry = await read(h, expect, g.id, ADMIN);
      expect.equal(afterRetry.pages.map((p) => p.state), ['done', 'failed'], `Retry went on from Contact, Home kept (${JSON.stringify(afterRetry.pages)})`);
      await draftCard(editor).getByRole('button', { name: 'Discard', exact: true }).click();
      expect.ok(await until(async () => (await cardStatus(editor)) === 'discarded', 30_000), `Discard lets the draft go (the panel shows: ${await panelText(editor)})`);
      expect.equal((await read(h, expect, g.id, ADMIN)).status, 'discarded', 'the draft is discarded');
      const kept = await getProject(h, expect, projectId, ADMIN);
      expect.equal([kept.name, kept.pages.length], ['Roundhay family dental website', 2], 'the website stays, named and with its pages');
    } finally {
      writing.open();
      drain(h);
      await page.context().close();
    }
  },

  async 'a hostile name is kept as words, a long one cut at a word, and an empty, blank, missing or non-text one falls back to the business'({ h, expect }) {
    await funded(h, expect);
    const hostile = '<script>alert(1)</script> Bayside website';
    const kept = await namedBy(h, expect, hostile, 'an outline naming the draft with a script tag');
    expect.equal([kept.project, kept.generation], [hostile, hostile], 'a name holding markup is kept as plain words, the screens escaping it');
    const long = 'Bayside Dental family website for check-ups, hygiene, whitening and emergency appointments across Leeds and Bradford';
    const cut = await namedBy(h, expect, long, 'an outline giving a very long name');
    expect.ok(cut.project.length <= 48 && cut.project.length > 0 && long.startsWith(cut.project) && long.charAt(cut.project.length) === ' ', `a long name is cut at a word, at most 48 characters (${JSON.stringify(cut.project)})`);
    expect.equal(cut.generation, cut.project, 'the draft carries the same name');
    const spaced = await namedBy(h, expect, '  Bayside\nDental \t website  ', 'an outline name with new lines and tabs');
    expect.equal(spaced.project, 'Bayside Dental website', 'spaces, tabs and new lines become single spaces');
    const fallbacks: readonly [unknown, string][] = [[undefined, 'no name'], ['', 'an empty name'], ['    ', 'a blank name'], [42, 'a number'], [{ text: 'Bayside' }, 'an object']];
    for (const [name, what] of fallbacks) {
      const fell = await namedBy(h, expect, name, `an outline with ${what}`);
      expect.equal([fell.project, fell.generation], ['Bayside Dental', 'Bayside Dental'], `${what} names the draft after the business`);
    }
  },

  async 'a name of invisible characters only falls back to the business'({ h, expect }) {
    await funded(h, expect);
    const fell = await namedBy(h, expect, '\u200b\u200b\u2060', 'an outline whose name is zero-width characters');
    expect.equal([fell.project, fell.generation], ['Bayside Dental', 'Bayside Dental'], `a name that shows nothing names the draft after the business (got ${JSON.stringify(fell.project)})`);
  },

  async 'a name holding a NUL character still drafts, named without it'({ h, expect }) {
    await funded(h, expect);
    const fell = await namedBy(h, expect, 'Bayside Dental\u0000 website', 'an outline whose name holds a NUL character');
    expect.ok(!fell.project.includes('\u0000') && /Bayside Dental/.test(fell.project), `the draft is made, its name without the NUL (${JSON.stringify(fell.project)})`);
  },

  async "a project's ?type= tampered with comes back to its own type, lights its tab and Recents, and shows nothing of another Sub-account's"({ h, expect }) {
    const site = await done(expect, rest(h, ADMIN), S.ProjectCreate, { type: 'website', name: 'Bayside Dental website' }, 'making a website');
    const form = expect.done<{ id: string; projectId: string }>(await rest(h, ADMIN).call('sites.forms.create', { name: 'Bayside callback form', fields: [] }), 'making a form');
    const quiz = expect.done<{ id: string; projectId: string }>(await rest(h, BIRCH_ADMIN, 'Birch').call('sites.quizzes.create', { name: 'Birch orchard quiz', fields: [] }), "making Birch's quiz");
    const hostile = await done(expect, rest(h, ADMIN), S.ProjectCreate, { type: 'website', name: '<img src=x onerror=alert(1)> Bayside offers' }, 'a website whose name holds markup');
    const { page, at } = await appPage(h, ADMIN);
    const dialogs: string[] = [];
    page.on('dialog', (d) => {
      dialogs.push(d.message());
      void d.dismiss();
    });
    try {
      await page.goto(at(`sites/${site.id}?type=form`));
      expect.ok(await shows(page.getByTestId('project-page'), WAIT), `the website's page opens (the page shows: ${await words(page)})`);
      expect.ok(await until(async () => typeIn(page) === 'website', 10_000), `the address comes back to its own type (at ${page.url()})`);
      expect.ok(await until(async () => (await litTab(page)) === 'sites-website', 10_000), `the tab row lights Websites (lit: ${await litTab(page)})`);
      expect.equal(await newestRecent(h, page), 'p.sites-website', 'and Recents names it under Websites');
      await page.goto(at(`sites/${site.id}?type=%3Cscript%3Ealert(1)%3C%2Fscript%3E&view=nonsense`));
      expect.ok(await shows(page.getByTestId('project-page'), WAIT), `the website's page opens with garbage in its address (the page shows: ${await words(page)})`);
      expect.ok(await until(async () => typeIn(page) === 'website', 10_000), `the address comes back to its own type (at ${page.url()})`);
      await page.goto(at(`sites/${form.projectId}?type=website`));
      expect.ok(await shows(page.getByTestId('form-builder'), WAIT), `the form opens in its builder (the page shows: ${await words(page)})`);
      expect.ok(await until(async () => typeIn(page) === 'form', 10_000), `the address comes back to its own type (at ${page.url()})`);
      expect.ok(await until(async () => (await litTab(page)) === 'sites-form', 10_000), `the tab row lights Forms (lit: ${await litTab(page)})`);
      expect.equal(await newestRecent(h, page), 'p.sites-form', 'and Recents names it under Forms');
      await page.goto(at(`sites/${quiz.projectId}?type=website`));
      expect.ok(await shows(page.getByTestId('project-read-error'), WAIT), `another Sub-account's project reads as missing (the page shows: ${await words(page)})`);
      await page.waitForTimeout(2_000);
      expect.ok(typeIn(page) !== 'quiz', `the address never takes its type (at ${page.url()})`);
      expect.ok(!(await words(page, 4_000)).includes('Birch orchard quiz'), 'nor shows its name');
      await page.goto(at(`sites/${hostile.id}`));
      expect.ok(await shows(page.getByTestId('project-page'), WAIT), `the page opens (the page shows: ${await words(page)})`);
      expect.ok(await shows(page.getByText('<img src=x onerror=alert(1)> Bayside offers').first(), 10_000), `its name shows as words (the page shows: ${await words(page)})`);
      expect.equal(await page.locator('img[src="x"]').count(), 0, 'no picture is made of it');
      expect.equal(dialogs, [], 'and nothing in an address or a name ran');
    } finally {
      await page.context().close();
    }
  },

  async "the framed Calendar's length replaces the one the description gives, and no price, phone number or percentage changes"({ h, expect }) {
    const got = await bookedFunnel(
      h,
      expect,
      'Bayside Dental in Leeds: a 2-step funnel to book a free 20-minute whitening consultation. Whitening from £20, with 20% off this month. Call 0113 496 0020.',
      { headline: 'Book your free 20-minute whitening consultation', subheadline: 'Whitening from £20, with 20% off this month. Call 0113 496 0020.' },
      'A 20 min chat with a dentist, at a time that suits you.',
      'Sam drafting a funnel for a 20-minute consultation on a 60-minute Calendar',
    );
    expect.ok(got.brief.includes('books 60-minute visits'), `the booking page's brief says the Calendar's length (${got.brief.slice(0, 600)})`);
    for (const said of ['60-minute whitening consultation', '60 min chat']) expect.ok(got.words.includes(said), `the pages say "${said}" (${got.words.slice(0, 900)})`);
    expect.ok(!/\b20-minute|\b20 min chat/.test(got.words), "and no longer the description's 20 minutes");
    for (const kept of ['£20', '20% off', '0113 496 0020']) expect.ok(got.words.includes(kept), `"${kept}" is kept as it was (${got.words.slice(0, 900)})`);
    expect.ok(got.notes.some((n) => /20 minutes/.test(n) && /60-minute/.test(n)), `a note says the description's length differs from the Calendar's (${JSON.stringify(got.notes)})`);
  },

  async 'a travel time named before the visit length is never taken for it'({ h, expect }) {
    const got = await bookedFunnel(
      h,
      expect,
      'Bayside Dental, 10 minutes from Leeds station: a 2-step funnel to book a free 20-minute whitening consultation.',
      { headline: 'Book your free 20-minute whitening consultation', subheadline: 'Just 10 minutes from Leeds station, with parking outside.' },
      'Pick a time that suits you.',
      'Sam drafting a funnel whose description says how far the practice is before the visit length',
    );
    expect.ok(got.words.includes('10 minutes from Leeds station'), `the travel time stays 10 minutes (${got.words.slice(0, 900)})`);
    expect.ok(got.words.includes('60-minute whitening consultation'), "the visit says the Calendar's 60 minutes");
    expect.ok(got.notes.some((n) => /says 20 minutes/.test(n)), `the note names the description's visit length, 20 minutes (${JSON.stringify(got.notes)})`);
  },

  async 'another length of time with the same number as the visit is never rewritten'({ h, expect }) {
    const got = await bookedFunnel(
      h,
      expect,
      'Bayside Dental: a 2-step funnel to book a free 20-minute whitening consultation. Questions first? We answer every message within 20 minutes.',
      { headline: 'Book your free 20-minute whitening consultation', subheadline: 'Questions first? We answer every message within 20 minutes.' },
      'Pick a time that suits you.',
      'Sam drafting a funnel promising a reply within the same number of minutes as the visit',
    );
    expect.ok(got.words.includes('60-minute whitening consultation'), `the visit says the Calendar's 60 minutes (${got.words.slice(0, 900)})`);
    expect.ok(got.words.includes('within 20 minutes'), `the reply time stays 20 minutes (${got.words.slice(0, 900)})`);
  },

  async "the Template library's start opens a website and a funnel in the editor and a form, survey and quiz in their builder; another Sub-account's template is never offered"({ h, expect }) {
    for (const type of ['form', 'survey', 'quiz'] as const) {
      const kind = FORM_KINDS[type];
      const made = expect.done<{ id: string }>(await rest(h, BIRCH_ADMIN, 'Birch').call(kind.tool, kind.input), `Birch making its ${type}`);
      await sharedForm(h, expect, made.id, kind.template, ['Acme']);
    }
    const own = expect.done<{ id: string }>(await rest(h, BIRCH_ADMIN, 'Birch').call('sites.surveys.create', { name: 'Birch orchard survey', fields: [{ key: 'visit', label: 'How was the orchard?', type: 'text' }] }), 'Birch making a survey of its own');
    const birchOnly = (await sharedForm(h, expect, own.id, 'Birch orchard survey template', ['Birch']))['Birch'] ?? '';
    refused(expect, await rest(h, ADMIN).call('sites.projects.create', { type: 'survey', name: 'Bayside survey', start: { kind: 'shared-item', id: birchOnly } }), 'invalid_input', "Acme starting from Birch's own template by its id", 'start.id');
    const birchMade = expect.done<{ id: string; type: string }>(await rest(h, BIRCH_ADMIN, 'Birch').call('sites.projects.create', { type: 'survey', name: 'Birch orchard survey copy', start: { kind: 'shared-item', id: birchOnly } }), 'Birch starting from its own template by the same id');
    expect.equal(birchMade.type, 'survey', 'which Birch can');

    const { page, at } = await appPage(h, ADMIN);
    try {
      const studioOn = async (type: string) => {
        await page.goto(at(`sites/studio?type=${type}`));
        expect.ok(await shows(page.getByTestId('ai-studio'), WAIT), `the Studio opens on ${type}s`);
        await page.getByTestId('studio-template-tab').click();
      };
      for (const { type, template } of [
        { type: 'website', template: 'Local business' },
        { type: 'funnel', template: 'Lead magnet funnel' },
      ] as const) {
        await studioOn(type);
        const card = page.getByTestId(`studio-template-use-${template}`);
        expect.ok(await shows(card, WAIT), `the library offers '${template}' (the page shows: ${await words(page)})`);
        await card.click();
        expect.ok(await until(async () => /\/sites\/[0-9a-f-]+\/editor$/.test(new URL(page.url()).pathname), WAIT), `a ${type} opens in the editor (at ${page.url()})`);
        const made = await getProject(h, expect, /\/sites\/([0-9a-f-]+)\/editor/.exec(new URL(page.url()).pathname)?.[1] ?? '', ADMIN);
        expect.equal([made.type, made.name], [type, template], `the ${type} is made from '${template}'`);
      }
      for (const type of ['form', 'survey', 'quiz'] as const) {
        const kind = FORM_KINDS[type];
        await studioOn(type);
        const card = page.getByTestId(`studio-template-use-${kind.template}`);
        expect.ok(await shows(card, WAIT), `the library offers '${kind.template}' for a ${type} (the page shows: ${await words(page)})`);
        if (type === 'survey') expect.equal(await page.getByTestId('studio-template-use-Birch orchard survey template').count(), 0, "and never Birch's own");
        await card.click();
        expect.ok(await until(async () => /\/sites\/[0-9a-f-]+$/.test(new URL(page.url()).pathname), WAIT), `the ${type} opens on its own page, not the editor (at ${page.url()})`);
        expect.ok(await shows(page.getByTestId('form-builder'), WAIT), `in its builder (the page shows: ${await words(page)})`);
        expect.ok(await until(async () => typeIn(page) === type, 10_000), `its address names its type (at ${page.url()})`);
        const made = await getProject(h, expect, new URL(page.url()).pathname.split('/').at(-1) ?? '', ADMIN);
        expect.equal([made.type, made.name], [type, kind.template], `a ${type} is made from the template`);
        const formRead = await done(expect, rest(h, ADMIN), S.FormGet, { id: made.formId ?? '' }, `reading the new ${type}`);
        expect.equal(formRead.fields.map((f) => f.key), [...kind.keys], `with the template's questions, not blank (${type})`);
      }
    } finally {
      await page.context().close();
    }
  },
};

export default checks;
