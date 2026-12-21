// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { AttackChecks, AttackContext } from '../../tests/src/acceptance/attacks.ts';
import type { BrowserPage } from '../../tests/src/browser.ts';
import type { Harness } from '../../tests/src/boot.ts';
import * as S from '../contracts/sites.ts';
import { M, MISSING, USER, course, done, lessonsOf, named, rest } from '../_support/memberships.ts';
import { poll } from '../_support/crm.ts';

const WAIT = 60_000;

interface El {
  getAttribute(name: string): string | null;
  querySelector(selector: string): { textContent: string | null } | null;
}

function cardsOf(page: BrowserPage, list: string): Promise<{ key: string; name: string; problem: string }[]> {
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

async function pageFor(ctx: AttackContext): Promise<{ page: BrowserPage; path: (rest: string) => string }> {
  const browser = await ctx.h.browser();
  const page = await browser.page({ as: USER, subAccount: 'Acme' });
  return { page, path: (r) => browser.path('Acme', r) };
}

async function typeOver(box: ReturnType<BrowserPage['locator']>, text: string): Promise<void> {
  await box.click({ timeout: WAIT });
  await box.press('ControlOrMeta+a');
  await box.pressSequentially(text, { delay: 20 });
}

const said = async (page: BrowserPage): Promise<string> => ((await page.locator('body').textContent()) ?? '').replace(/\s+/g, ' ').slice(0, 900);

async function savedForm(h: Harness, ctx: AttackContext, id: string) {
  return done(ctx.expect, rest(h, USER), S.FormGet, { id }, 'reading the survey');
}

const checks: AttackChecks = {
  async "a new field's Key and label typed in the Sites form builder save and reload whole, and a moved card keeps its key and its refusal"(ctx) {
    const { h, expect } = ctx;
    const survey = await done(expect, rest(h, USER), S.SurveyCreate, { name: named('First visit survey'), fields: [{ key: 'name', label: 'Your name', type: 'text' }] }, 'the survey');
    const { page, path } = await pageFor(ctx);
    const card = (i: number) => page.getByTestId('field-list').locator(':scope > li').nth(i);
    try {
      await page.goto(path(`sites/${survey.projectId}`));
      await page.getByTestId('form-builder').waitFor({ state: 'visible', timeout: WAIT });
      await page.getByTestId('add-field').click({ timeout: WAIT });
      await page.getByTestId('add-field-text').click({ timeout: WAIT });
      await card(1).getByTestId('field-advanced').click({ timeout: WAIT });
      await card(1).getByTestId('field-key').waitFor({ state: 'visible', timeout: WAIT });
      await typeOver(card(1).getByTestId('field-key'), 'first_visit');
      await typeOver(card(1).getByTestId('field-label'), 'When was your first visit?');
      const typed = await card(1).getByTestId('field-key').inputValue({ timeout: 5_000 }).catch(() => '(no Key box)');
      expect.equal(typed, 'first_visit', `the new field's Key box holds every character typed (the cards: ${JSON.stringify(await cardsOf(page, 'field-list'))})`);
      await page.getByTestId('add-field').click({ timeout: WAIT });
      await page.getByTestId('add-field-text').click({ timeout: WAIT });
      await card(2).getByTestId('field-advanced').click({ timeout: WAIT });
      await card(2).getByTestId('field-key').waitFor({ state: 'visible', timeout: WAIT });
      await typeOver(card(2).getByTestId('field-key'), '2nd_visit');
      await typeOver(card(2).getByTestId('field-label'), 'Anything we should know?');
      await page.getByTestId('fields-save').click({ timeout: WAIT });
      const refused = await poll(async () => {
        const cards = await cardsOf(page, 'field-list');
        return cards[2]?.problem ? cards : null;
      }, 'the refusal of the key starting with a digit, on its card', 20_000).catch(async () => cardsOf(page, 'field-list'));
      expect.ok((refused[2]?.problem ?? '') !== '' && refused[1]?.problem === '', `Save of a key starting with a digit is refused on that card alone (${JSON.stringify(refused)}; the page: ${await said(page)})`);
      await card(2).getByRole('button', { name: /^Move .* up$/ }).click({ timeout: WAIT });
      const moved = await cardsOf(page, 'field-list');
      expect.equal(
        moved.map((c) => [c.key, c.name, c.problem !== '']),
        [
          ['name', 'Your name', false],
          ['2nd_visit', 'Anything we should know?', true],
          ['first_visit', 'When was your first visit?', false],
        ],
        'moved up, the refused card keeps its typed key, its words and its refusal, and the other keeps its own',
      );
      expect.equal(await card(1).getByTestId('field-key').inputValue({ timeout: 5_000 }).catch(() => '(closed)'), '2nd_visit', 'and stays open on its typed key');
      await typeOver(card(1).getByTestId('field-key'), 'next_visit');
      await page.getByTestId('fields-save').click({ timeout: WAIT });
      const want = [
        ['name', 'Your name'],
        ['next_visit', 'Anything we should know?'],
        ['first_visit', 'When was your first visit?'],
      ];
      const saved = await poll(async () => {
        const f = await savedForm(h, ctx, survey.id);
        return f.fields.length === 3 ? f : null;
      }, 'the three fields being saved', 20_000).catch(() => null);
      expect.equal(saved?.fields.map((f) => [f.key, f.label]) ?? null, want, 'the form keeps each typed key whole, in the order set');
      await page.reload();
      await page.getByTestId('form-builder').waitFor({ state: 'visible', timeout: WAIT });
      await page.getByTestId('field-list').locator(':scope > li').nth(2).waitFor({ state: 'visible', timeout: WAIT });
      expect.equal((await cardsOf(page, 'field-list')).map((c) => [c.key, c.name]), want, 'after a reload the builder shows each key whole');
    } finally {
      await page.context().close();
    }
  },

  async "a new question's words typed in the course quiz editor save and reload whole, and a moved card keeps its words and its refusal"(ctx) {
    const { h, expect } = ctx;
    const quiz = { questions: [{ key: 'intro', label: 'Which pose opens the class?', type: 'choice' as const, options: ['Mountain', 'Tree'], correct: [0] }], passPercent: 50, retakes: 2 };
    const made = await course(h, expect, named('Morning flow'), [], { publish: false, modules: [{ name: 'Start', lessons: [{ name: 'Check', kind: 'quiz', quiz }] }] });
    const lessonId = lessonsOf(made)[0]?.id ?? MISSING;
    const { page, path } = await pageFor(ctx);
    const q = (n: number) => page.getByTestId(`quiz-question-${n}`);
    const WORDS = 'Which breath goes with the forward fold?';
    try {
      await page.goto(path(`memberships/courses/${made.id}/lessons/${lessonId}`));
      await page.getByTestId('quiz-editor').waitFor({ state: 'visible', timeout: WAIT });
      await page.getByTestId('quiz-add-question').click({ timeout: WAIT });
      await q(1).getByTestId('field-label').waitFor({ state: 'visible', timeout: WAIT });
      await typeOver(q(1).getByTestId('field-label'), WORDS);
      await q(1).getByTestId('field-options').fill('Breathe out');
      expect.equal(await q(1).getByTestId('field-label').inputValue({ timeout: 5_000 }).catch(() => '(no box)'), WORDS, "the new question's box holds every character typed");
      await page.getByTestId('lesson-save').click({ timeout: WAIT });
      const refused = await poll(async () => {
        const cards = await cardsOf(page, 'quiz-questions');
        return cards[1]?.problem ? cards : null;
      }, 'the refusal of a question with one choice, on its card', 20_000).catch(async () => cardsOf(page, 'quiz-questions'));
      expect.ok((refused[1]?.problem ?? '') !== '' && refused[0]?.problem === '', `Save of a question with one choice is refused on that card alone (${JSON.stringify(refused)}; the page: ${await said(page)})`);
      await q(1).getByRole('button', { name: /^Move .* up$/ }).click({ timeout: WAIT });
      const moved = await cardsOf(page, 'quiz-questions');
      expect.equal(
        moved.map((c) => [c.name, c.problem !== '']),
        [
          [WORDS, true],
          ['Which pose opens the class?', false],
        ],
        'moved up, the refused question keeps its words and its refusal, and the other keeps its own',
      );
      expect.equal(await q(0).getByTestId('field-label').inputValue({ timeout: 5_000 }).catch(() => '(closed)'), WORDS, 'and stays open on its words');
      await q(0).getByTestId('field-options').fill('Breathe out\nBreathe in');
      await q(0).getByLabel('Choice 1 is right').check();
      await page.getByTestId('lesson-save').click({ timeout: WAIT });
      const saved = await poll(async () => {
        const c = await done(expect, rest(h, USER), M.CoursesGet, { id: made.id }, 'reading the course');
        const kept = lessonsOf(c).find((l) => l.id === lessonId)?.quiz as { questions: { key?: string; label?: string; options?: string[] }[] } | null | undefined;
        return kept && kept.questions.length === 2 ? kept : null;
      }, 'the two questions being saved', 20_000).catch(() => null);
      expect.equal(saved?.questions.map((x) => [x.label, x.options]) ?? null, [[WORDS, ['Breathe out', 'Breathe in']], ['Which pose opens the class?', ['Mountain', 'Tree']]], 'the quiz keeps the typed words whole, in the order set');
      await page.reload();
      await page.getByTestId('quiz-editor').waitFor({ state: 'visible', timeout: WAIT });
      await q(1).waitFor({ state: 'visible', timeout: WAIT });
      expect.equal((await cardsOf(page, 'quiz-questions')).map((c) => c.name), [WORDS, 'Which pose opens the class?'], 'after a reload the editor shows them whole');
    } finally {
      await page.context().close();
    }
  },
};

export default checks;
