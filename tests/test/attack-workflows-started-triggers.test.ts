// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { afterAll, beforeAll, beforeEach, describe, expect, it } from 'vitest';
import { acceptanceTemplate } from '../src/acceptance/index.ts';
import { attackCheck } from '../src/acceptance/attacks.ts';
import type { BrowserPage } from '../src/browser.ts';
import { boot, type Harness } from '../src/index.ts';
import { acceptanceExpect } from './attack-acceptance.ts';
import { OWNER, ok, rest } from './attack-records.ts';
import { key } from './attack-workflows.ts';
import { SLOW, built, fileTag, lessonOf, listener, outcomeOf, pause, raisedBy, runs, tries, type Built, type Kit, type Member } from './attack-workflows-started.ts';

const TAG = fileTag();
const WAIT = 20_000;
const BIRCH_ADMIN = 'Birch Admin';

let h: Harness;
let Ms: Kit;
beforeAll(async () => {
  h = await boot({ template: await acceptanceTemplate(), engine: true });
  Ms = await attackCheck<Kit>('workflows-started.ts', 'the portal kit', { h, expect: acceptanceExpect });
  await Ms.openPortal();
}, 10 * 60_000);
afterAll(async () => {
  await h?.close();
});
let tests = 0;
beforeEach(() => {
  if (h) h.currentStep = `attack-workflows-started-triggers.${++tests}`;
});

const owner = () => rest(h, OWNER);
const course = (alias: string, outline: Parameters<typeof built>[3]) => built(h, TAG, alias, outline);
const start = async (m: Member, lessonId: string, what: string) => ok(await m.d.call('memberships.lessons.start', { lessonId }), what);

async function calm(): Promise<void> {
  await Ms.settle();
  await pause(1_500);
  await Ms.settle();
}

async function runsAfter(workflowId: string, contactId: string, kind: string, n: number, ms = 30_000): Promise<string[]> {
  const until = Date.now() + ms;
  while ((await runs(h, workflowId, contactId, kind)).length < n && Date.now() < until) {
    await h.engine?.settle();
    await pause(250);
  }
  await calm();
  await pause(1_000);
  await calm();
  return runs(h, workflowId, contactId, kind);
}

let anyMade: Promise<{ course: string; module: string; lesson: string }> | undefined;
const anyListeners = () =>
  (anyMade ??= (async () => ({
    course: await listener(h, TAG, 'Any course started', 'course.started'),
    module: await listener(h, TAG, 'Any module started', 'module.started'),
    lesson: await listener(h, TAG, 'Any lesson started', 'lesson.started'),
  }))());

describe('course.started, module.started and lesson.started', () => {
  it("each starts on the Member's Contact once per first start, handed the course's, module's and lesson's ids: opening lessons of two courses, completing one opened already and opening it again start no second run", async () => {
    const any = await anyListeners();
    const one = await course('wf1', { A: ['L1', 'L2'], B: ['L3'] });
    const two = await course('wf2', { A: ['K1'] });
    const ada = await Ms.member('Ada Lovelace', [one.offerId, two.offerId]);
    await start(ada, lessonOf(one, 'L1'), "Ada opening 'wf1' L1");
    await runsAfter(any.lesson, ada.contactId, 'lesson', 1);
    await start(ada, lessonOf(one, 'L2'), "Ada opening 'wf1' L2");
    await runsAfter(any.lesson, ada.contactId, 'lesson', 2);
    ok(await ada.d.call('memberships.progress.update', { lessonId: lessonOf(one, 'L1'), completed: true }), "Ada completing 'wf1' L1");
    await start(ada, lessonOf(one, 'L1'), "Ada opening 'wf1' L1 again");
    await start(ada, lessonOf(one, 'L3'), "Ada opening 'wf1' L3");
    await runsAfter(any.lesson, ada.contactId, 'lesson', 3);
    await start(ada, lessonOf(two, 'K1'), "Ada opening 'wf2' K1");
    const courses = await runsAfter(any.course, ada.contactId, 'course', 2);
    const modules = await runsAfter(any.module, ada.contactId, 'module', 3);
    const lessons = await runsAfter(any.lesson, ada.contactId, 'lesson', 4);
    const lessonTries = (await tries(h, any.lesson)).filter((t) => t !== 'matched');
    expect({ courses, modules, lessons, lessonTries }).toEqual({
      courses: ['course wf1', 'course wf2'],
      modules: ['module wf1.A', 'module wf1.B', 'module wf2.A'],
      lessons: ['lesson wf1.A.L1', 'lesson wf1.A.L2', 'lesson wf1.B.L3', 'lesson wf2.A.K1'],
      lessonTries: [],
    });
  }, SLOW);

  it('their courseId, moduleId and lessonId options take only their own course, module and lesson', async () => {
    const one = await course('wf3', { A: ['L1', 'L2'], B: ['L3'] });
    const two = await course('wf4', { A: ['K1', 'K2'] });
    const onCourse = await listener(h, TAG, "'wf3' started", 'course.started', { courseId: one.id });
    const onModule = await listener(h, TAG, "'wf3' module B started", 'module.started', { moduleId: one.modules['B'] });
    const onModuleOfCourse = await listener(h, TAG, "A module of 'wf4' started", 'module.started', { courseId: two.id });
    const onLesson = await listener(h, TAG, "'wf3' L2 started", 'lesson.started', { lessonId: lessonOf(one, 'L2') });
    const onLessonOfCourse = await listener(h, TAG, "A lesson of 'wf4' started", 'lesson.started', { courseId: two.id });
    const bob = await Ms.member('Bob', [one.offerId, two.offerId]);
    await start(bob, lessonOf(two, 'K1'), "Bob opening 'wf4' K1");
    await runsAfter(onLessonOfCourse, bob.contactId, 'lesson', 1);
    await start(bob, lessonOf(one, 'L1'), "Bob opening 'wf3' L1");
    await start(bob, lessonOf(one, 'L2'), "Bob opening 'wf3' L2");
    await start(bob, lessonOf(one, 'L3'), "Bob opening 'wf3' L3");
    await start(bob, lessonOf(two, 'K2'), "Bob opening 'wf4' K2");
    const seen = {
      onCourse: await runsAfter(onCourse, bob.contactId, 'course', 1),
      onModule: await runsAfter(onModule, bob.contactId, 'module', 1),
      onModuleOfCourse: await runsAfter(onModuleOfCourse, bob.contactId, 'module', 1),
      onLesson: await runsAfter(onLesson, bob.contactId, 'lesson', 1),
      onLessonOfCourse: await runsAfter(onLessonOfCourse, bob.contactId, 'lesson', 2),
    };
    const lessonTries = await tries(h, onLesson);
    expect({ ...seen, lessonTries: { matched: lessonTries.filter((t) => t === 'matched').length, options: lessonTries.filter((t) => t === 'not matched: options').length, other: lessonTries.filter((t) => t !== 'matched' && t !== 'not matched: options') } }).toEqual({
      onCourse: ['course wf3'],
      onModule: ['module wf3.B'],
      onModuleOfCourse: ['module wf4.A'],
      onLesson: ['lesson wf3.A.L2'],
      onLessonOfCourse: ['lesson wf4.A.K1', 'lesson wf4.A.K2'],
      lessonTries: { matched: 1, options: 4, other: [] },
    });
  }, SLOW);
});

describe('publish checks their course, module and lesson options', () => {
  it("Birch's course, module and lesson are refused as invalid_input naming the option, as are a lesson's id given as moduleId and a module's as lessonId, each making no version; Acme's own publish", async () => {
    const birch = await built(h, TAG, 'birch', { A: ['Z1'] }, { d: rest(h, BIRCH_ADMIN, 'Birch'), offer: false });
    const ours = await course('pub', { A: ['L1'] });
    const attempt = async (name: string, kind: string, options: Record<string, unknown>, option: string) => {
      const step = { id: key('tag'), kind: 'tags', action: 'add', tags: [`started ${TAG}`], next: null };
      const from = { format: 1, triggers: [{ id: key('t'), kind, options, filter: null, start: step.id }], steps: [step], settings: {} };
      const made = ok<{ id: string }>(await owner().call('workflows.create', { name: `${name} ${TAG}-${key('w')}`, type: 'marketing', from }), `drafting '${name}'`);
      const out = await owner().call('workflows.publish', { id: made.id });
      const now = ok<{ liveVersion: unknown }>(await owner().call('workflows.get', { id: made.id }), `reading '${name}'`);
      return { published: out.ok, code: out.ok ? null : out.error.code, namesOption: out.ok ? null : JSON.stringify(out.error).includes(option), version: now.liveVersion !== null, said: out.ok ? '' : `${name}: ${JSON.stringify(out.error).slice(0, 300)}` };
    };
    const refused = {
      course: await attempt("Birch's course", 'course.started', { courseId: birch.id }, 'courseId'),
      module: await attempt("Birch's module", 'module.started', { moduleId: birch.modules['A'] }, 'moduleId'),
      lesson: await attempt("Birch's lesson", 'lesson.started', { lessonId: lessonOf(birch, 'Z1') }, 'lessonId'),
      lessonAsModule: await attempt('A lesson as a module', 'module.started', { moduleId: lessonOf(ours, 'L1') }, 'moduleId'),
      moduleAsLesson: await attempt('A module as a lesson', 'lesson.started', { lessonId: ours.modules['A'] }, 'lessonId'),
    };
    const own = {
      course: await attempt("'pub' started", 'course.started', { courseId: ours.id }, 'courseId'),
      module: await attempt("'pub' module A started", 'module.started', { courseId: ours.id, moduleId: ours.modules['A'] }, 'moduleId'),
      lesson: await attempt("'pub' L1 started", 'lesson.started', { courseId: ours.id, lessonId: lessonOf(ours, 'L1') }, 'lessonId'),
    };
    const shown = (r: Awaited<ReturnType<typeof attempt>>) => ({ ...r, said: '' });
    const no = { published: false, code: 'invalid_input', namesOption: true, version: false, said: '' };
    const yes = { published: true, code: null, namesOption: null, version: true, said: '' };
    expect(
      { refused: Object.fromEntries(Object.entries(refused).map(([k, v]) => [k, shown(v)])), own: Object.fromEntries(Object.entries(own).map(([k, v]) => [k, shown(v)])) },
      [...Object.values(refused), ...Object.values(own)].map((r) => r.said).filter(Boolean).join(' | '),
    ).toEqual({ refused: { course: no, module: no, lesson: no, lessonAsModule: no, moduleAsLesson: no }, own: { course: yes, module: yes, lesson: yes } });
  }, SLOW);
});

describe("the portal's lesson page", () => {
  it('a Member opening a lesson in the portal starts it with no click: one start call per opening and no loop; another lesson starts its own; opening the first again starts nothing new', async () => {
    const c = await course('page', { A: ['L1', 'L2'] });
    const cy = await Ms.member('Cy', [c.offerId]);
    const slug = await Ms.slug();
    const browser = await h.browser();
    let page: BrowserPage | undefined;
    let calls = 0;
    const opened: { calls: number; raised: string[]; shown: boolean }[] = [];
    try {
      page = await browser.page({ member: { contactId: cy.contactId, portal: slug, subject: cy.subject }, subAccount: 'Acme' });
      page.on('request', (request) => {
        if (request.method() === 'POST' && new URL(request.url()).pathname.endsWith('/memberships/lessons/start')) calls++;
      });
      const open = async (lesson: string) => {
        const mark = calls;
        let shown = false;
        const raised = await raisedBy(h, cy.contactId, async () => {
          await page?.goto(`/portal/${slug}/courses/${c.id}/lessons/${lessonOf(c, lesson)}`);
          shown = (await page?.locator('[data-testid="member-lesson"]').waitFor({ state: 'visible', timeout: 150_000 }).then(() => true, () => false)) ?? false;
          await page?.getByText(lesson, { exact: true }).first().waitFor({ state: 'visible', timeout: WAIT }).catch(() => undefined);
          for (let i = 0; i < 40 && calls === mark; i++) await pause(250);
          await pause(6_000);
          await Ms.settle();
        });
        opened.push({ calls: calls - mark, raised, shown });
      };
      await open('L1');
      await open('L2');
      await open('L1');
    } finally {
      await page?.context().close().catch(() => undefined);
    }
    expect(opened).toEqual([
      { calls: 1, raised: ['course page', 'module page.A', 'lesson page.A.L1'], shown: true },
      { calls: 1, raised: ['lesson page.A.L2'], shown: true },
      { calls: 1, raised: [], shown: true },
    ]);
  }, SLOW);
});

type Win = { document: { documentElement: { classList: { contains(name: string): boolean } } } };

async function choose(page: BrowserPage, label: string, name: string): Promise<void> {
  const select = page.getByRole('combobox', { name: label, exact: true });
  const searchable = page.getByRole('button', { name: label, exact: true });
  await select.or(searchable).first().click({ timeout: WAIT });
  const search = page.getByRole('combobox', { name: 'Search by name', exact: true });
  if (await search.isVisible().catch(() => false)) await search.fill(name);
  await page.getByRole('option', { name, exact: true }).click({ timeout: WAIT });
}

let pickMade: Promise<{ pick: Built; other: Built; birch: Built }> | undefined;
const pickCourses = () =>
  (pickMade ??= (async () => ({
    pick: await course('pick', { A: ['L1', 'L2'], B: ['L3'] }),
    other: await course('other', { A: ['K1'] }),
    birch: await built(h, TAG, 'birchpick', { A: ['Z1'] }, { d: rest(h, BIRCH_ADMIN, 'Birch'), offer: false }),
  }))());

describe('the trigger picker', () => {
  const ENTRIES = [
    { id: 'course-started', kind: 'course.started', label: 'Course started' },
    { id: 'module-started', kind: 'module.started', label: 'Course module started' },
    { id: 'lesson-started', kind: 'lesson.started', label: 'Lesson started' },
  ];
  const CASES = [
    { entry: 'module-started', kind: 'module.started', label: 'Course module started', option: 'Course module', field: 'moduleId', parts: (c: Built) => ['A', 'B'].map((m) => ({ id: c.modules[m] ?? '', name: `${c.name}: ${m}` })), pickName: 'B' },
    { entry: 'lesson-started', kind: 'lesson.started', label: 'Lesson started', option: 'Lesson', field: 'lessonId', parts: (c: Built) => ['L1', 'L2', 'L3'].map((l) => ({ id: c.lessons[l] ?? '', name: `${c.name}: ${l}` })), pickName: 'L2' },
  ] as const;
  for (const theme of ['light', 'dark'] as const) {
    for (const k of CASES) {
      it(`"${k.label}" is an entry of the Add trigger panel's Courses and memberships group beside the other two: choosing it saves ${k.kind}; with a course chosen, its ${k.option} option lists that course's parts by name, never another course's or Birch's, a part picked is saved as its ${k.field} and the draft publishes (${theme})`, async () => {
        const { pick, other, birch } = await pickCourses();
        const step = { id: key('tag'), kind: 'tags', action: 'add', tags: [`started ${TAG}`], next: null };
        const made = ok<{ id: string }>(await owner().call('workflows.create', { name: `Start follow-up ${theme} ${TAG}-${key('w')}`, type: 'marketing', from: { format: 1, triggers: [], steps: [step], settings: {} } }), 'drafting a workflow');
        type Draft = { draft: { triggers: { kind: string; options: Record<string, unknown> }[] } };
        const draftOf = async () => ok<Draft>(await owner().call('workflows.get', { id: made.id }), 'reading the draft').draft.triggers;
        const browser = await h.browser();
        let page: BrowserPage | undefined;
        let dark: boolean | undefined;
        const entries: Record<string, { listed: string; group: string | null }> = {};
        let chosen: string[] | undefined;
        let offered: string[] | undefined;
        try {
          page = await browser.page({ as: 'Sam', subAccount: 'Acme' });
          await page.setViewportSize({ width: 1440, height: 960 });
          await page.addInitScript({ content: `localStorage.setItem('madops.preferences', JSON.stringify({ theme: '${theme}' }))` });
          await page.goto(browser.path('Acme', `automation/workflows/${made.id}`));
          await page.getByTestId('workflow-editor').waitFor({ state: 'visible', timeout: WAIT });
          dark = await page.evaluate(() => (globalThis as unknown as Win).document.documentElement.classList.contains('dark'));
          await page.getByTestId('add-trigger').click({ timeout: WAIT });
          for (const e of ENTRIES) {
            await page.getByTestId('trigger-picker-search').fill(e.label);
            const entry = page.getByTestId(`trigger-choice-${e.id}`);
            await entry.waitFor({ state: 'visible', timeout: 10_000 });
            entries[e.id] = { listed: (await entry.innerText()).trim(), group: await entry.locator('xpath=ancestor::*[@role="listbox"][1]').getAttribute('aria-label') };
          }
          await page.getByTestId('trigger-picker-search').fill(k.label);
          await page.getByTestId(`trigger-choice-${k.entry}`).click({ timeout: WAIT });
          for (let i = 0; i < 60 && (await draftOf()).length === 0; i++) await pause(250);
          chosen = (await draftOf()).map((t) => t.kind);
          await choose(page, 'Course', pick.name);
          for (let i = 0; i < 60 && (await draftOf())[0]?.options['courseId'] !== pick.id; i++) await pause(250);
          await page.getByRole('combobox', { name: k.option, exact: true }).click({ timeout: WAIT });
          await page.getByRole('option').first().waitFor({ state: 'visible', timeout: WAIT });
          await page.waitForLoadState('networkidle');
          offered = (await page.getByRole('option').allInnerTexts()).map((t) => t.trim());
          await page.getByRole('option', { name: `${pick.name}: ${k.pickName}`, exact: true }).click({ timeout: WAIT });
          const wanted = k.parts(pick).find((p) => p.name.endsWith(`: ${k.pickName}`))?.id;
          for (let i = 0; i < 60 && (await draftOf())[0]?.options[k.field] !== wanted; i++) await pause(250);
        } finally {
          await page?.context().close().catch(() => undefined);
        }
        const saved = await draftOf();
        const published = await owner().call('workflows.publish', { id: made.id });
        const group = 'Courses and memberships';
        expect(
          {
            dark,
            entries,
            chosen,
            offered: (offered ?? []).filter((t) => t !== 'Any').sort(),
            otherCourse: (offered ?? []).some((t) => t.startsWith(other.name)),
            birch: (offered ?? []).some((t) => t.startsWith(birch.name)),
            saved: saved.map((t) => ({ kind: t.kind, courseId: t.options['courseId'], [k.field]: t.options[k.field] })),
            published: outcomeOf(published),
          },
          `offered ${JSON.stringify(offered)}`,
        ).toEqual({
          dark: theme === 'dark',
          entries: Object.fromEntries(ENTRIES.map((e) => [e.id, { listed: e.label, group }])),
          chosen: [k.kind],
          offered: k.parts(pick).map((p) => p.name).sort(),
          otherCourse: false,
          birch: false,
          saved: [{ kind: k.kind, courseId: pick.id, [k.field]: k.parts(pick).find((p) => p.name.endsWith(`: ${k.pickName}`))?.id }],
          published: 'ok',
        });
      }, SLOW);
    }
  }
});
