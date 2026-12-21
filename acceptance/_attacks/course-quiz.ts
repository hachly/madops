// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { Harness } from '../../tests/src/boot.ts';
import type { Driver, Outcome } from '../../tests/src/drivers.ts';
import type { BrowserPage } from '../../tests/src/browser.ts';
import type { AttackChecks } from '../../tests/src/acceptance/attacks.ts';
import type { Expect } from '../../tests/src/acceptance/types.ts';
import { lacking } from '../_support/platform.ts';
import * as S from '../contracts/sites.ts';
import { BIRCH_ADMIN, KIM, M, MISSING, USER, asKim, asMissing, course, done, forbidden, lessonsOf, member, named, offer, portalOf, refused, rest, without, type SignedIn } from '../_support/memberships.ts';
import { poll } from '../_support/crm.ts';

type Quiz = NonNullable<Parameters<typeof done<typeof M.AssessmentsUpdate>>[3]['quiz']>;

async function quizFor(h: Harness, expect: Expect, quiz: Quiz, who = 'Ada Lovelace'): Promise<{ courseId: string; lessonId: string; m: SignedIn }> {
  const made = await course(h, expect, named('Quiz course'), ['Check'], { publish: false });
  const lessonId = lessonsOf(made)[0]?.id ?? MISSING;
  await done(expect, rest(h, USER), M.AssessmentsUpdate, { lessonId, quiz }, 'setting the quiz');
  await done(expect, rest(h, USER), M.CoursesPublish, { id: made.id }, 'publishing the course');
  const sold = await offer(h, expect, named('Quiz offer'), [{ kind: 'course', id: made.id }]);
  const m = await member(h, expect, who, { offers: [sold.id] });
  return { courseId: made.id, lessonId, m };
}

async function quizOf(h: Harness, expect: Expect, courseId: string, lessonId: string): Promise<unknown> {
  const c = await done(expect, rest(h, USER), M.CoursesGet, { id: courseId }, 'reading the course');
  return lessonsOf(c).find((l) => l.id === lessonId)?.quiz ?? null;
}

async function attempt(expect: Expect, m: SignedIn, lessonId: string, answers: Record<string, unknown>, what: string): Promise<{ score: number | null; passed: boolean | null }> {
  const out = expect.done<{ scorePercent: number | null; passed: boolean | null }>(await m.d.call('memberships.assessments.submit', { lessonId, answers }), what);
  return { score: out.scorePercent, passed: out.passed };
}

function keysIn(value: unknown, out = new Set<string>()): Set<string> {
  if (Array.isArray(value)) for (const v of value) keysIn(v, out);
  else if (value !== null && typeof value === 'object') {
    for (const [k, v] of Object.entries(value)) {
      out.add(k);
      keysIn(v, out);
    }
  }
  return out;
}

const ANSWER_KEYS = ['correct', 'answer', 'answers', 'scoring', 'key'];

function noKey(expect: Expect, outcome: Outcome, what: string): void {
  const data = expect.done<unknown>(outcome, what);
  const leaked = ANSWER_KEYS.filter((k) => keysIn(data).has(k));
  expect.equal(leaked, [], `${what}: names none of a question's answer (${JSON.stringify(data).slice(0, 400)})`);
}

const MIXED: Quiz = {
  questions: [
    { key: 'q1', label: 'How many breaths before the pose?', type: 'choice', options: ['One', 'Two', 'Three'], correct: [1] },
    { key: 'q2', label: 'Which help balance?', type: 'checkbox', options: ['A wide stance', 'Holding your breath', 'A fixed gaze', 'Leaning back'], correct: [0, 2] },
    { key: 'q3', label: 'Should the knee pass the toe?', type: 'checkbox', options: ['No', 'Yes'], correct: [0] },
    { id: 'legacy', text: 'Which foot first?', choices: ['Left', 'Right'], answer: 1 },
  ],
  passPercent: 100,
  retakes: 20,
};

interface Malformed {
  what: string;
  quiz: unknown;
  at: string;
}

const okQuestion = { key: 'q1', label: 'Pick one', type: 'choice', options: ['a', 'b'], correct: [0] };
const MALFORMED: Malformed[] = [
  { what: 'a several-answer question with no right box', quiz: { questions: [{ ...okQuestion, type: 'checkbox', correct: [] }] }, at: 'questions.0.correct' },
  { what: 'a one-answer question with two right choices', quiz: { questions: [{ ...okQuestion, correct: [0, 1] }] }, at: 'questions.0.correct' },
  { what: 'a right answer past the choices', quiz: { questions: [{ ...okQuestion, correct: [2] }] }, at: 'questions.0.correct' },
  { what: 'a question with one choice', quiz: { questions: [{ ...okQuestion, options: ['a'] }] }, at: 'questions.0.options' },
  { what: 'an empty choice', quiz: { questions: [{ ...okQuestion, options: ['a', '  '] }] }, at: 'questions.0.options' },
  { what: 'a question with no words', quiz: { questions: [{ ...okQuestion, label: '   ' }] }, at: 'questions.0.label' },
  { what: 'two questions with one key', quiz: { questions: [okQuestion, { ...okQuestion, label: 'Again' }] }, at: 'questions.1.key' },
  { what: 'a first-shape question whose id another question has', quiz: { questions: [okQuestion, { id: 'q1', text: 'Old', choices: ['a', 'b'], answer: 0 }] }, at: 'questions.1.id' },
  { what: 'a first-shape answer past its choices', quiz: { questions: [{ id: 'q1', text: 'Old', choices: ['a', 'b'], answer: 2 }] }, at: 'questions.0.answer' },
  { what: 'no questions', quiz: { questions: [] }, at: 'questions' },
  { what: 'a pass mark over 100', quiz: { questions: [okQuestion], passPercent: 101 }, at: 'passPercent' },
];

function entries(lessonId: string, courseId: string): { tool: string; input: (quiz: unknown) => unknown; at: string }[] {
  return [
    { tool: 'memberships.assessments.update', input: (quiz) => ({ lessonId, quiz }), at: 'quiz' },
    { tool: 'memberships.courses.update', input: (quiz) => ({ id: courseId, operations: [{ op: 'update-lesson', id: lessonId, quiz }] }), at: 'operations.0.quiz' },
    { tool: 'memberships.courses.create', input: (quiz) => ({ name: named('Bad quiz'), modules: [{ name: 'Start', lessons: [{ name: 'Check', kind: 'quiz', quiz }] }] }), at: 'modules.0.lessons.0.quiz' },
  ];
}

async function draftQuiz(h: Harness, expect: Expect, quiz: Quiz = { questions: [okQuestion as never], passPercent: 50, retakes: 1 }) {
  const made = await course(h, expect, named('Draft quiz'), ['Check'], { publish: false });
  const lessonId = lessonsOf(made)[0]?.id ?? MISSING;
  await done(expect, rest(h, USER), M.AssessmentsUpdate, { lessonId, quiz }, 'setting the quiz');
  return { courseId: made.id, lessonId, kept: await quizOf(h, expect, made.id, lessonId) };
}

function namedAt(expect: Expect, outcome: Outcome, path: string, words: readonly string[], what: string): void {
  expect.ok(!outcome.ok, `${what}: expected a refusal, got ${JSON.stringify(outcome).slice(0, 300)}`);
  if (outcome.ok) return;
  const fields = outcome.error.fields ?? [];
  const at = fields.find((f) => f.path === path);
  expect.ok(at !== undefined && words.every((w) => at.message.includes(w)), `${what}: expected a field problem at ${path} naming ${words.join(', ')}, got ${JSON.stringify(fields).slice(0, 700)}`);
}

async function versions(h: Harness, lessonId: string): Promise<{ quiz: number; attempts: { attempt: number; key: number | null; score: number | null }[] }> {
  const lesson = await h.pools.admin.query<{ v: string | null }>("SELECT data->>'quizVersion' AS v FROM membership_objects WHERE id = $1", [lessonId]);
  const tries = await h.pools.admin.query<{ attempt: number; key_version: number | null; score_percent: number | null }>('SELECT attempt, key_version, score_percent FROM membership_attempts WHERE lesson_id = $1 ORDER BY attempt', [lessonId]);
  return { quiz: Number(lesson.rows[0]?.v ?? 1), attempts: tries.rows.map((r) => ({ attempt: r.attempt, key: r.key_version === null ? null : Number(r.key_version), score: r.score_percent })) };
}

const RAW_KEY = /\b(?:shared\.questions|sites\.field|sites\.fieldType|sites\.form|portal\.quiz|portal\.m)\.[A-Za-z][A-Za-z.]*/;

async function noRawKeys(expect: Expect, page: BrowserPage, where: string): Promise<void> {
  const html = await page.content();
  const found = RAW_KEY.exec(html.replace(/<script[\s\S]*?<\/script>/g, ''));
  expect.ok(found === null, `${where}: the page shows the message key ${found?.[0] ?? ''} instead of its words`);
}

const visible = (page: BrowserPage, selector: string, timeout = 30_000) =>
  page
    .locator(selector)
    .first()
    .waitFor({ state: 'visible', timeout })
    .then(
      () => true,
      () => false,
    );

async function pick(page: BrowserPage, trigger: ReturnType<BrowserPage['locator']>, option: string): Promise<void> {
  await trigger.click();
  await page.getByRole('option', { name: option, exact: true }).click();
}

async function memberPage(h: Harness, m: SignedIn, slug: string): Promise<BrowserPage> {
  return (await h.browser()).page({ member: { contactId: m.contact.id, portal: slug, subject: m.subject }, subAccount: 'Acme' });
}

const checks: AttackChecks = {
  async 'a first-shape quiz still grades and is kept as written'({ h, expect }) {
    const old: Quiz = { questions: [{ id: 'one', text: 'One?', choices: ['Right', 'Wrong'], answer: 0 }, { id: 'two', text: 'Two?', choices: ['Wrong', 'Right', 'Also wrong'], answer: 1 }], passPercent: 100, retakes: 3 };
    const { courseId, lessonId, m } = await quizFor(h, expect, old);
    expect.equal(await quizOf(h, expect, courseId, lessonId), old, 'staff read the quiz back exactly as written, in the first shape');
    const half = await attempt(expect, m, lessonId, { one: 0, two: 2 }, 'Ada answering one of two right');
    expect.equal(half, { score: 50, passed: false }, 'one right of two scores 50 and fails at a 100 pass mark');
    const all = await attempt(expect, m, lessonId, { one: 0, two: 1 }, 'Ada answering both right');
    expect.equal(all, { score: 100, passed: true }, 'both right passes');
  },

  async 'single and several right answers grade, each question all or nothing'({ h, expect }) {
    const { lessonId, m } = await quizFor(h, expect, MIXED);
    const tries: [Record<string, unknown>, number, string][] = [
      [{ q1: 1, q2: [0], q3: [0], legacy: 1 }, 75, 'one of two right boxes ticked on q2 (a subset)'],
      [{ q1: 1, q2: [0, 1, 2], q3: 0, legacy: 1 }, 75, 'a wrong box ticked with both right ones on q2 (a superset); q3 answered with a bare index'],
      [{ q1: [1], q2: [2, 0, 0], q3: [0, 1], legacy: 0 }, 50, "q1 answered as a list of its one choice, q2's boxes out of order and repeated, q3 with an extra box, the first-shape question wrong"],
      [{ q1: [0, 1], q2: [0, 2], q3: [0], legacy: [1] }, 75, 'two choices picked on a one-answer question; the first-shape question answered as a list'],
      [{ q1: 1, q2: [], q3: [0], legacy: 1 }, 75, 'no box ticked on q2'],
      [{}, 0, 'nothing answered'],
    ];
    for (const [answers, score, what] of tries) expect.equal(await attempt(expect, m, lessonId, answers, what), { score, passed: false }, `${what}: scores ${score}`);
    expect.equal(await attempt(expect, m, lessonId, { q1: 1, q2: [0, 2], q3: [0], legacy: 1 }, 'every question right'), { score: 100, passed: true }, 'every question exactly right scores 100 and passes');
  },

  async 'a Member never receives the answers'({ h, expect }) {
    const { courseId, lessonId, m } = await quizFor(h, expect, MIXED);
    const before = await m.d.call('memberships.lessons.get', { id: lessonId });
    noKey(expect, before, 'Ada opening the quiz');
    const quiz = before.ok ? (before.data as { quiz: { questions: Record<string, unknown>[] } | null }).quiz : null;
    expect.equal(
      (quiz?.questions ?? []).map((q) => [Object.keys(q).sort(), q['id'], q['multiple']]),
      [
        [['choices', 'id', 'multiple', 'text'], 'q1', false],
        [['choices', 'id', 'multiple', 'text'], 'q2', true],
        [['choices', 'id', 'multiple', 'text'], 'q3', true],
        [['choices', 'id', 'multiple', 'text'], 'legacy', false],
      ],
      'each question reaches her as its id, words, choices and whether it takes several answers, nothing more',
    );
    noKey(expect, await m.d.call('memberships.progress.get', { courseId }), 'Ada reading her progress');
    noKey(expect, await m.d.call('memberships.portal.home', {}), 'Ada opening the portal home');
    const changed: Quiz = { ...MIXED, questions: MIXED.questions.map((q) => ('key' in q ? { ...q, correct: q.type === 'choice' ? [2] : [1] } : { ...q, answer: 0 })) };
    await done(expect, rest(h, USER), M.AssessmentsUpdate, { lessonId, quiz: changed }, 'Sam changing only the right answers');
    const after = await m.d.call('memberships.lessons.get', { id: lessonId });
    expect.equal(after, before, 'the lesson Ada reads is the same before and after the key changed');
    const submitted = await m.d.call('memberships.assessments.submit', { lessonId, answers: { q1: 2, q2: [1], q3: [1], legacy: 0 } });
    noKey(expect, submitted, "Ada's attempt");
    expect.equal(submitted.ok ? (submitted.data as { scorePercent: number }).scorePercent : null, 100, 'and the new key marks it');
    noKey(expect, await m.d.call('memberships.lessons.get', { id: lessonId }), 'Ada opening the quiz after her attempt');
  },

  async 'a malformed quiz is refused at each field path, by every way it is saved'({ h, expect }) {
    const { courseId, lessonId, kept } = await draftQuiz(h, expect);
    for (const entry of entries(lessonId, courseId)) {
      for (const bad of MALFORMED) refused(expect, await rest(h, USER).call(entry.tool, entry.input(bad.quiz)), 'invalid_input', `${entry.tool} with ${bad.what}`, `${entry.at}.${bad.at}`);
    }
    expect.equal(await quizOf(h, expect, courseId, lessonId), kept, 'the quiz is as it was');
  },

  async 'more than ten choices is refused naming the choices and the limit'({ h, expect }) {
    const { courseId, lessonId } = await draftQuiz(h, expect);
    const quiz = { questions: [{ ...okQuestion, options: Array.from({ length: 11 }, (_, i) => `Choice ${i + 1}`) }] };
    for (const entry of entries(lessonId, courseId)) namedAt(expect, await rest(h, USER).call(entry.tool, entry.input(quiz)), `${entry.at}.questions.0.options`, ['10'], `${entry.tool} with 11 choices`);
  },

  async 'a choice over 500 characters is refused naming it and the limit'({ h, expect }) {
    const { courseId, lessonId } = await draftQuiz(h, expect);
    const quiz = { questions: [{ ...okQuestion, options: ['x'.repeat(501), 'b'] }] };
    for (const entry of entries(lessonId, courseId)) namedAt(expect, await rest(h, USER).call(entry.tool, entry.input(quiz)), `${entry.at}.questions.0.options.0`, ['500'], `${entry.tool} with a 501-character choice`);
  },

  async "a Member's malformed answers are refused and use no attempt"({ h, expect }) {
    const { lessonId, m } = await quizFor(h, expect, { ...MIXED, retakes: 0 });
    const bad: [unknown, string, string][] = [
      [{ q1: 10 }, 'answers.q1', 'an index past any choice'],
      [{ q1: -1 }, 'answers.q1', 'a negative index'],
      [{ q1: 'One' }, 'answers.q1', "a choice's words instead of its index"],
      [{ q2: Array.from({ length: 11 }, () => 0) }, 'answers.q2', 'a list of eleven indexes'],
      [{ q2: [0, 'A fixed gaze'] }, 'answers.q2', 'a list holding words'],
      [{ q1: 1.5 }, 'answers.q1', 'a fraction'],
    ];
    for (const [answers, path, what] of bad) refused(expect, await m.d.call('memberships.assessments.submit', { lessonId, answers }), 'invalid_input', `Ada answering with ${what}`, path);
    const lesson = expect.done<{ attempt: unknown }>(await m.d.call('memberships.lessons.get', { id: lessonId }), 'Ada opening the quiz');
    expect.equal(lesson.attempt, null, 'none of them counted as an attempt');
    expect.equal(await attempt(expect, m, lessonId, { q1: 1, q2: [0, 2], q3: [0], legacy: 1 }, 'her one allowed attempt'), { score: 100, passed: true }, 'her one attempt is still hers');
  },

  async "a Member's list answer reads back to staff and to her"({ h, expect }) {
    const { courseId, lessonId, m } = await quizFor(h, expect, MIXED);
    await attempt(expect, m, lessonId, { q1: 1, q2: [0, 2], q3: [0], legacy: 1 }, 'Ada ticking two boxes on q2');
    const lesson = expect.done<{ attempt: { scorePercent: number | null; passed: boolean | null } | null }>(await m.d.call('memberships.lessons.get', { id: lessonId }), 'Ada opening the quiz again');
    expect.equal([lesson.attempt?.scorePercent, lesson.attempt?.passed], [100, true], 'she reads her attempt');
    const listed = expect.done<{ attempts: { contactId: string; submission: { answers: unknown } }[] }>(await rest(h, USER).call('memberships.attempts.list', { courseId }), 'Sam listing the attempts of the course');
    expect.equal(listed.attempts.find((a) => a.contactId === m.contact.id)?.submission.answers, { q1: 1, q2: [0, 2], q3: [0], legacy: 1 }, 'Sam sees what Ada ticked');
  },

  async 'a change to the key applies to new attempts only'({ h, expect }) {
    const first: Quiz = { questions: [{ id: 'q1', text: 'Which foot first?', choices: ['Left', 'Right'], answer: 0 }], passPercent: 100, retakes: 3 };
    const { lessonId, m } = await quizFor(h, expect, first);
    const v0 = await versions(h, lessonId);
    const same: Quiz = { ...first, questions: [{ key: 'q1', label: 'Which foot first?', type: 'choice', options: ['Left', 'Right'], correct: [0] }] };
    await done(expect, rest(h, USER), M.AssessmentsUpdate, { lessonId, quiz: same }, 'Sam rewriting the question in the shared shape, same words and answer');
    expect.equal((await versions(h, lessonId)).quiz, v0.quiz, 'the same question in the other shape is no change to the key');
    expect.equal(await attempt(expect, m, lessonId, { q1: 1 }, 'Ada answering Right'), { score: 0, passed: false }, 'Right is wrong by the key then');
    await done(expect, rest(h, USER), M.AssessmentsUpdate, { lessonId, quiz: { ...same, questions: [{ key: 'q1', label: 'Which foot first?', type: 'choice', options: ['Left', 'Right'], correct: [1] }] } }, 'Sam making Right the right answer');
    const v1 = await versions(h, lessonId);
    expect.equal(v1.quiz, v0.quiz + 1, 'the new key is a new version');
    expect.equal(v1.attempts, [{ attempt: 1, key: v0.quiz, score: 0 }], 'her past attempt keeps its score and the key it was marked with');
    expect.equal(await attempt(expect, m, lessonId, { q1: 1 }, 'Ada answering Right again'), { score: 100, passed: true }, 'the next attempt is marked by the new key');
    expect.equal((await versions(h, lessonId)).attempts, [{ attempt: 1, key: v0.quiz, score: 0 }, { attempt: 2, key: v1.quiz, score: 100 }], 'each attempt with the key it was marked by');
  },

  async "another Sub-account's quiz, lesson and form are out of reach"({ h, expect }) {
    const { courseId, lessonId, m } = await quizFor(h, expect, MIXED);
    const kept = await quizOf(h, expect, courseId, lessonId);
    const birch = rest(h, BIRCH_ADMIN, 'Birch');
    const quiz = { questions: [okQuestion], passPercent: 0, retakes: 0 };
    asMissing(expect, await birch.call('memberships.courses.get', { id: courseId }), await birch.call('memberships.courses.get', { id: MISSING }), "Birch reading Acme's course");
    asMissing(expect, await birch.call('memberships.assessments.update', { lessonId, quiz }), await birch.call('memberships.assessments.update', { lessonId: MISSING, quiz }), "Birch setting Acme's quiz");
    asMissing(
      expect,
      await birch.call('memberships.courses.update', { id: courseId, operations: [{ op: 'update-lesson', id: lessonId, quiz }] }),
      await birch.call('memberships.courses.update', { id: MISSING, operations: [{ op: 'update-lesson', id: lessonId, quiz }] }),
      "Birch saving Acme's lesson through Acme's course",
    );
    const listed = expect.done<{ attempts: unknown[] }>(await birch.call('memberships.attempts.list', { lessonId }), "Birch listing attempts of Acme's lesson");
    expect.equal(listed.attempts, [], 'Birch lists none of them');
    const own = await course(h, expect, named('Birch quiz'), ['Check'], { publish: false, subAccount: 'Birch' });
    const birchLesson = lessonsOf(own)[0]?.id ?? MISSING;
    const viaOwn = await birch.call('memberships.courses.update', { id: own.id, operations: [{ op: 'update-lesson', id: lessonId, quiz }] });
    expect.ok(!viaOwn.ok, `Birch naming Acme's lesson in its own course is refused: ${JSON.stringify(viaOwn).slice(0, 300)}`);
    const acmeOwn = await rest(h, USER).call('memberships.courses.update', { id: courseId, operations: [{ op: 'update-lesson', id: birchLesson, quiz }] });
    expect.ok(!acmeOwn.ok, `Acme naming Birch's lesson in its own course is refused: ${JSON.stringify(acmeOwn).slice(0, 300)}`);
    const birchKept = await done(expect, birch, M.CoursesGet, { id: own.id }, "reading Birch's course");
    expect.equal(lessonsOf(birchKept)[0]?.quiz ?? null, null, "Birch's lesson has no quiz");
    expect.equal(await quizOf(h, expect, courseId, lessonId), kept, "Acme's quiz is as it was");
    const zyg = await member(h, expect, 'Zygmunt');
    asMissing(expect, await zyg.d.call('memberships.lessons.get', { id: lessonId }), await zyg.d.call('memberships.lessons.get', { id: MISSING }), "Birch's Member opening Acme's quiz");
    asMissing(expect, await zyg.d.call('memberships.assessments.submit', { lessonId, answers: { q1: 1 } }), await zyg.d.call('memberships.assessments.submit', { lessonId: MISSING, answers: { q1: 1 } }), "Birch's Member answering Acme's quiz");
    expect.equal((await versions(h, lessonId)).attempts, [], 'no attempt was made on it');
    expect.ok(m.contact.id !== zyg.contact.id, 'two Members');
    const form = await done(expect, rest(h, USER), S.SurveyCreate, { name: named('Studio survey'), fields: [{ key: 'name', label: 'Your name', type: 'text' }] }, "Acme's survey");
    asMissing(expect, await birch.call('sites.forms.get', { id: form.id }), await birch.call('sites.forms.get', { id: MISSING }), "Birch reading Acme's survey");
    const fields = [{ key: 'name', label: 'Taken', type: 'text', multiline: true }];
    asMissing(expect, await birch.call('sites.forms.update', { id: form.id, fields }), await birch.call('sites.forms.update', { id: MISSING, fields }), "Birch saving Acme's survey");
    asMissing(expect, await birch.call('sites.forms.update', { id: form.id, publish: true }), await birch.call('sites.forms.update', { id: MISSING, publish: true }), "Birch publishing Acme's survey");
    const read = await done(expect, rest(h, USER), S.FormGet, { id: form.id }, "reading Acme's survey");
    expect.equal([read.status, read.fields], ['draft', form.fields], "Acme's survey is as it was");
  },

  async 'a Role without edit saves no quiz and no form'({ h, expect }) {
    const { courseId, lessonId, kept } = await draftQuiz(h, expect);
    const quiz = { questions: [{ ...okQuestion, label: 'Changed' }], passPercent: 10, retakes: 9 };
    await asKim(h, without('edit'), async (kim) => {
      forbidden(expect, await kim.call('memberships.assessments.update', { lessonId, quiz }), 'Kim, without edit in Memberships, setting the quiz');
      forbidden(expect, await kim.call('memberships.courses.update', { id: courseId, operations: [{ op: 'update-lesson', id: lessonId, quiz }] }), 'Kim saving the lesson with a quiz');
    });
    expect.equal(await quizOf(h, expect, courseId, lessonId), kept, 'the quiz is as it was');
    const form = await done(expect, rest(h, USER), S.SurveyCreate, { name: named('Studio survey'), fields: [{ key: 'name', label: 'Your name', type: 'text' }] }, "Acme's survey");
    await asKim(h, lacking('sites', ['edit']), async (kim: Driver) => {
      forbidden(expect, await kim.call('sites.forms.update', { id: form.id, fields: [{ key: 'name', label: 'Your name', type: 'text', multiline: true }] }), 'Kim, without edit in Sites, saving the fields');
      forbidden(expect, await kim.call('sites.forms.update', { id: form.id, fields: [{ key: 'name', label: 'Your name', type: 'text' }], publish: true }), 'Kim publishing the survey with fields');
    }, KIM);
    const read = await done(expect, rest(h, USER), S.FormGet, { id: form.id }, 'reading the survey');
    expect.equal([read.status, read.fields], ['draft', form.fields], 'the survey is as it was');
  },

  async 'the Sites builder adds, moves, removes and sets every kind of field, and Publish takes edits not saved'({ h, expect }) {
    const survey = await done(expect, rest(h, USER), S.SurveyCreate, { name: named('Studio survey'), fields: [{ key: 'name', label: 'Your name', type: 'text' }] }, 'the survey');
    const browser = await h.browser();
    const page = await browser.page({ as: USER, subAccount: 'Acme' });
    await page.goto(browser.path('Acme', `sites/${survey.projectId}`));
    expect.ok(await visible(page, '[data-testid="form-builder"]'), "the survey's builder opens");
    const row = (key: string) => page.locator(`[data-testid="field-row"][data-field-key="${key}"]`);
    const add = async (type: string, key: string) => {
      await page.locator('[data-testid="add-field"]').click();
      await page.locator(`[data-testid="add-field-${type}"]`).click();
      expect.ok(await visible(page, `[data-testid="field-row"][data-field-key="${key}"] [data-testid="field-settings"]`, 10_000), `adding a ${type} field opens its settings, keyed ${key}`);
      await noRawKeys(expect, page, `the builder with a ${type} field open`);
      return row(key);
    };
    const message = await add('text', 'text');
    await message.locator('[data-testid="field-label"]').fill('Message');
    await message.locator('[data-testid="field-multiline"]').click();
    const email = await add('email', 'email');
    await email.locator('[data-testid="field-required"]').click();
    const time = await add('choice', 'choice');
    await time.locator('[data-testid="field-label"]').fill('Best time');
    await time.locator('[data-testid="field-options"]').fill('Morning\nEvening');
    await time.locator('input[type="number"]').fill('2');
    const detail = await add('text', 'text-2');
    await detail.locator('[data-testid="field-label"]').fill('Evening detail');
    await pick(page, detail.locator('[data-testid="field-show-when"]'), 'Best time');
    await detail.locator('input[aria-label="is"]').fill('Evening');
    const consent = await add('consent', 'consent');
    await consent.locator('[data-testid="field-consent-wording"]').fill('Send me offers from Acme.');
    const price = await add('payment', 'payment');
    await price.locator('input[id$="-payment-amount"]').fill('25');
    const when = await add('number', 'number');
    await pick(page, when.locator('[data-testid="field-type"]'), 'Date');
    await page.getByRole('button', { name: 'Move Email up' }).click();
    await page.getByRole('button', { name: 'Move Email up' }).click();
    await row('name').locator('[data-testid="field-remove"]').click();
    await page.locator('[data-testid="fields-save"]').click();
    type Field = S.Form['fields'][number];
    const saved = await poll(async () => {
      const f = await done(expect, rest(h, USER), S.FormGet, { id: survey.id }, 'reading the survey');
      return f.fields.length === 7 && !f.fields.some((x) => x.key === 'name') ? f : null;
    }, 'the fields being saved', 20_000).catch(async (error: unknown) => {
      const said = await page.locator('.text-danger, [data-testid="form-save-error"], [role="status"], [role="alert"]').allInnerTexts();
      throw new Error(`${String(error)}; the page says: ${said.join(' | ').slice(0, 1200)}`);
    });
    const by = (key: string): Field | undefined => saved.fields.find((f) => f.key === key);
    expect.equal(saved.fields.map((f) => [f.key, f.type]), [['email', 'email'], ['text', 'text'], ['choice', 'choice'], ['text-2', 'text'], ['consent', 'consent'], ['payment', 'payment'], ['number', 'date']], 'the fields in order, Email moved first, Your name gone, the number now a date');
    expect.equal([by('email')?.required, by('email')?.mapTo], [true, 'contact.email'], 'Email is required and saves to the Contact');
    expect.equal([by('text')?.label, by('text')?.multiline], ['Message', true], 'Message answers over several lines');
    expect.equal([by('choice')?.options, by('choice')?.slide], [['Morning', 'Evening'], 2], 'Best time has its choices, on slide 2');
    expect.equal(by('text-2')?.showWhen, { field: 'choice', equals: 'Evening' }, 'Evening detail shows when Best time is Evening');
    expect.equal(by('consent')?.consent?.wording, 'Send me offers from Acme.', 'the consent wording');
    expect.equal(by('payment')?.payment?.amount, { amountMicros: 25_000_000, currency: 'USD' }, 'the price of 25 USD');
    await row('payment').locator('[data-testid="field-remove"]').click();
    await row('consent').locator('[data-testid="field-remove"]').click();
    await page.locator('[data-testid="form-publish"]').click();
    const live = await poll(async () => {
      const f = await done(expect, rest(h, USER), S.FormGet, { id: survey.id }, 'reading the survey');
      return f.status === 'published' ? f : null;
    }, 'the survey going live', 20_000).catch(() => null);
    expect.ok(live !== null, 'Publish puts the survey live');
    expect.equal(live?.fields.map((f) => f.key), ['email', 'text', 'choice', 'text-2', 'number'], 'with the edits not saved: the price and consent fields gone');
    expect.equal(live?.changed, false, 'nothing is left unpublished');
    await noRawKeys(expect, page, 'the builder after publishing');
  },

  async 'the course quiz editor keeps ids and re-indexes right answers when a choice is removed'({ h, expect }) {
    const old = { questions: [{ id: 'intro', text: 'Which is first?', choices: ['Alpha', 'Beta', 'Gamma'], answer: 2 }], passPercent: 80, retakes: 2 };
    const made = await course(h, expect, named('Quiz editing'), [], { publish: false, modules: [{ name: 'Start', lessons: [{ name: 'Check', kind: 'quiz', quiz: old }] }] });
    const lessonId = lessonsOf(made)[0]?.id ?? MISSING;
    const browser = await h.browser();
    const page = await browser.page({ as: USER, subAccount: 'Acme' });
    await page.goto(browser.path('Acme', `memberships/courses/${made.id}/lessons/${lessonId}`));
    expect.ok(await visible(page, '[data-testid="quiz-editor"]'), 'the lesson opens with its quiz editor');
    await noRawKeys(expect, page, 'the quiz editor');
    const q = (n: number) => page.getByTestId(`quiz-question-${n}`);
    await q(0).getByTestId('field-toggle').click();
    expect.equal(await q(0).getByTestId('field-options').inputValue(), 'Alpha\nBeta\nGamma', "the first-shape question's choices, one per line");
    expect.ok(await q(0).getByLabel('Choice 3 is right').isChecked(), 'Gamma shows as the right choice');
    await q(0).getByTestId('field-options').fill('Beta\nGamma');
    expect.ok(await q(0).getByLabel('Choice 2 is right').isChecked(), 'with Alpha taken away, Gamma (now second) is still the right choice');
    await page.getByTestId('quiz-pass').fill('60');
    await page.getByTestId('quiz-retakes').fill('4');
    await page.getByTestId('quiz-add-question').click();
    expect.ok(await visible(page, '[data-testid="quiz-question-1"] [data-testid="field-settings"]', 10_000), 'Add question adds a second question, open');
    await q(1).getByTestId('field-label').fill('Which help balance?');
    await pick(page, q(1).getByTestId('field-type'), 'Several right answers');
    await q(1).getByTestId('field-options').fill('A wide stance\nHolding your breath\nA fixed gaze\nLeaning back');
    await q(1).getByLabel('Choice 1 is right').check();
    await q(1).getByLabel('Choice 3 is right').check();
    await q(1).getByTestId('field-options').fill('A wide stance\nA fixed gaze\nLeaning back');
    expect.equal(
      [await q(1).getByLabel('Choice 1 is right').isChecked(), await q(1).getByLabel('Choice 2 is right').isChecked(), await q(1).getByLabel('Choice 3 is right').isChecked()],
      [true, true, false],
      'with Holding your breath taken away, A wide stance and A fixed gaze (now second) stay right',
    );
    await page.getByTestId('quiz-add-question').click();
    await q(2).getByTestId('field-label').fill('Spare');
    await q(2).getByTestId('field-remove').click();
    expect.equal(await page.locator('[data-testid^="quiz-question-"]').count(), 2, 'the third question is removed');
    await page.getByTestId('lesson-save').click();
    const expected = {
      questions: [
        { key: 'intro', label: 'Which is first?', type: 'choice', options: ['Beta', 'Gamma'], correct: [1] },
        { key: 'q2', label: 'Which help balance?', type: 'checkbox', options: ['A wide stance', 'A fixed gaze', 'Leaning back'], correct: [0, 1] },
      ],
      passPercent: 60,
      retakes: 4,
    };
    const saved = await poll(async () => {
      const quiz = (await quizOf(h, expect, made.id, lessonId)) as { questions: unknown[] } | null;
      return quiz && quiz.questions.length === 2 ? quiz : null;
    }, 'the quiz being saved', 20_000).catch(() => null);
    expect.equal(saved, expected, 'Save writes the shared shape: the first question keeps its id intro, each right answer at its new index, the pass mark and retakes');
    await page.reload();
    expect.ok(await visible(page, '[data-testid="quiz-editor"]'), 'the lesson opens again');
    expect.ok(await page.getByTestId('lesson-save').isDisabled(), 'with nothing left to save');
  },

  async 'a Member takes a several-answer quiz in her browser'({ h, expect }) {
    const quiz: Quiz = {
      questions: [
        { key: 'breath', label: 'Which comes first?', type: 'choice', options: ['Breathe in', 'Breathe out'], correct: [1] },
        { key: 'balance', label: 'Which help balance?', type: 'checkbox', options: ['A wide stance', 'Holding your breath', 'A fixed gaze'], correct: [0, 2] },
      ],
      passPercent: 100,
      retakes: 2,
    };
    const { courseId, lessonId, m } = await quizFor(h, expect, quiz);
    const slug = (await portalOf(h, expect)).slug;
    const page = await memberPage(h, m, slug);
    await page.goto(`/portal/${slug}/courses/${courseId}/lessons/${lessonId}`);
    expect.ok(await visible(page, '[data-testid="member-quiz-submit"]'), 'the quiz lesson opens with its questions');
    await noRawKeys(expect, page, "the Member's quiz");
    const balance = page.getByRole('group', { name: /Which help balance\?/ });
    const breath = page.getByRole('group', { name: /Which comes first\?/ });
    expect.equal([await balance.getByRole('checkbox').count(), await balance.getByRole('radio').count()], [3, 0], 'the several-answer question shows three tick boxes');
    expect.equal([await breath.getByRole('radio').count(), await breath.getByRole('checkbox').count()], [2, 0], 'the one-answer question shows two round choices');
    expect.ok(await balance.getByText('Tick every right answer').isVisible(), 'and says to tick every right answer');
    const submit = page.getByTestId('member-quiz-submit');
    expect.ok(await submit.isDisabled(), 'Submit waits for answers');
    await breath.getByRole('radio', { name: 'Breathe out' }).check();
    expect.ok(await submit.isDisabled(), 'Submit still waits for a box ticked');
    await balance.getByRole('checkbox', { name: 'A wide stance' }).check();
    await balance.getByRole('checkbox', { name: 'A fixed gaze' }).check();
    await submit.click();
    expect.ok(await visible(page, 'text=Passed with 100%', 20_000), 'she is told she passed with 100%');
    const read = expect.done<{ attempt: { scorePercent: number | null; passed: boolean | null } | null }>(await m.d.call('memberships.lessons.get', { id: lessonId }), 'Ada opening the quiz by the tool');
    expect.equal([read.attempt?.scorePercent, read.attempt?.passed], [100, true], 'her attempt is marked 100 and passed');
    const kept = await h.pools.admin.query<{ answers: unknown }>('SELECT answers FROM membership_attempts WHERE lesson_id = $1', [lessonId]);
    expect.equal(kept.rows[0]?.answers, { answers: { breath: 1, balance: [0, 2] } }, 'her answers are kept as she gave them: one index, and the two ticked boxes');
  },
};

export default checks;
