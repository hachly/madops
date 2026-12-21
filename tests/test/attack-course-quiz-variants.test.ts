// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { ToolError, type AnyTool } from '@mados/tools';
import { afterEach, describe, expect, it } from 'vitest';
import * as z from 'zod';
import { acceptanceTemplate } from '../src/acceptance/index.ts';
import { attackCheck } from '../src/acceptance/attacks.ts';
import { boot, defaultTools, type Harness, type ToolDeps } from '../src/index.ts';
import { acceptanceExpect } from './attack-acceptance.ts';

let open: Harness | null = null;
afterEach(async () => {
  await open?.close();
  open = null;
});

type Break = (tool: AnyTool, deps: ToolDeps) => AnyTool;

async function bootBroken(breaks: Record<string, Break>): Promise<Harness> {
  open = await boot({ template: await acceptanceTemplate(), engine: true, tools: (deps) => defaultTools(deps).map((tool) => breaks[tool.name]?.(tool, deps) ?? tool) });
  open.currentStep = 'attack-course-quiz-variants';
  return open;
}

type Stored = { key?: string; id?: string; type?: string; correct?: number[]; answer?: number };

async function keptQuiz(deps: ToolDeps, lessonId: string): Promise<{ questions: Stored[]; passPercent: number } | null> {
  const { rows } = await deps.pools.migrator.query<{ quiz: { questions: Stored[]; passPercent: number } | null }>("SELECT data->'quiz' AS quiz FROM membership_objects WHERE id = $1", [lessonId]);
  return rows[0]?.quiz ?? null;
}

const idOf = (q: Stored): string => q.key ?? q.id ?? '';
const rightOf = (q: Stored): number[] => q.correct ?? (q.answer === undefined ? [] : [q.answer]);

const leaksKey: Break = (tool, deps) => ({
  ...tool,
  output: z.looseObject({}),
  handler: async (input, context) => {
    const out = (await tool.handler(input, context)) as { id: string; quiz: { questions: { id: string }[] } | null };
    const quiz = await keptQuiz(deps, out.id);
    if (out.quiz === null || quiz === null) return out;
    return { ...out, quiz: { ...out.quiz, questions: out.quiz.questions.map((q) => ({ ...q, correct: rightOf(quiz.questions.find((k) => idOf(k) === q.id) ?? {}) })) } };
  },
});



const viewSaves: Break = (tool) => ({ ...tool, permission: { module: tool.permission?.module ?? 'memberships', action: 'view' } });


const savesAnywhere: Break = (tool, deps) => ({
  ...tool,
  handler: async (input, context) => {
    try {
      return await tool.handler(input, context);
    } catch (error) {
      if (!(error instanceof ToolError) || error.body.code !== 'not_found') throw error;
      const { lessonId, quiz } = input as { lessonId: string; quiz?: unknown };
      const { rowCount } = await deps.pools.migrator.query("UPDATE membership_objects SET data = jsonb_set(data, '{quiz}', $2::jsonb) WHERE id = $1 AND kind = 'lesson'", [lessonId, JSON.stringify(quiz ?? null)]);
      if (!rowCount) throw error;
      return { lessonId, quiz: quiz ?? null, assignment: null };
    }
  },
});

interface Variant {
  check: string;
  broken: string;
  breaks: Record<string, Break>;
  caught: RegExp;
}

const VARIANTS: Variant[] = [
  { check: 'a Member never receives the answers', broken: "a Member's lesson that hands over the right answers", breaks: { 'memberships.lessons.get': leaksKey }, caught: /Ada opening the quiz: names none of a question's answer/ },
  { check: 'a Role without edit saves no quiz and no form', broken: 'a quiz save that needs only view', breaks: { 'memberships.assessments.update': viewSaves }, caught: /Kim, without edit in Memberships, setting the quiz/ },
  { check: "another Sub-account's quiz, lesson and form are out of reach", broken: "a quiz save that sets another Sub-account's lesson", breaks: { 'memberships.assessments.update': savesAnywhere }, caught: /Birch setting Acme's quiz/ },
];

describe('the course quiz checks catch their broken variants', () => {
  for (const variant of VARIANTS) {
    it(`${variant.check} catches ${variant.broken}`, async () => {
      const h = await bootBroken(variant.breaks);
      const failure = await attackCheck('course-quiz.ts', variant.check, { h, expect: acceptanceExpect }).then(
        () => null,
        (error: unknown) => error,
      );
      expect(failure, `${variant.check} passed on ${variant.broken}`).toBeInstanceOf(Error);
      expect(String(failure)).toMatch(variant.caught);
    }, 8 * 60_000);
  }
});
