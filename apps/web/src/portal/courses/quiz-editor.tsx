// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { FormField } from '@mados/shared/form-fields';
import { Card, FieldRow, Input } from '@mados/ui';
import { useRef } from 'react';
import type { ToolCallError } from '../../api/tools.ts';
import { useApp } from '../../app-context.tsx';
import { QuestionsEditor } from '../../shared/questions/questions-editor.tsx';
import type { Question, Quiz } from '../types.ts';

const QUIZ_TYPES = ['choice', 'checkbox'] as const;
type QuizType = (typeof QUIZ_TYPES)[number];
type FieldQuestion = Extract<Question, { key: string }>;
const MAX_QUESTIONS = 100;

function editable(q: Question): FieldQuestion {
  return 'key' in q ? q : { key: q.id, label: q.text, type: 'choice', options: q.choices, correct: [q.answer] };
}

function freshId(fields: readonly { key: string }[]): string {
  let n = fields.length + 1;
  while (fields.some((q) => q.key === `q${n}`)) n += 1;
  return `q${n}`;
}

export function reindex(before: readonly string[], after: readonly string[], correct: readonly number[]): { correct: number[]; droppedAt: number | null } {
  if (before.length === after.length) return { correct: correct.filter((c) => c < after.length), droppedAt: null };
  let head = 0;
  while (head < before.length && head < after.length && before[head] === after[head]) head++;
  let tail = 0;
  while (tail < before.length - head && tail < after.length - head && before[before.length - 1 - tail] === after[after.length - 1 - tail]) tail++;
  const used = new Set<number>();
  const out: number[] = [];
  let droppedAt: number | null = null;
  for (const c of correct) {
    if (c < head) out.push(c);
    else if (c >= before.length - tail) out.push(c - before.length + after.length);
    else {
      let found = -1;
      for (let i = head; i < after.length - tail; i++) {
        if (!used.has(i) && after[i] === before[c]) {
          found = i;
          break;
        }
      }
      if (found !== -1) {
        used.add(found);
        out.push(found);
      } else if (before.length - after.length === 1) droppedAt = head;
    }
  }
  return { correct: [...new Set(out)].filter((c) => c >= 0 && c < after.length).sort((a, b) => a - b), droppedAt };
}

function problemsOf(error: ToolCallError | null, at: string): { fields: { path: string; message: string }[]; rest: string | null } {
  const all = (error?.body.fields ?? []).filter((p) => p.path === at || p.path.startsWith(`${at}.`));
  const fields: { path: string; message: string }[] = [];
  const rest: string[] = [];
  const NAMES: Readonly<Record<string, string>> = { id: 'key', text: 'label', choices: 'options', answer: 'correct' };
  for (const p of all) {
    const m = new RegExp(`^${at.replaceAll('.', '\\.')}\\.questions\\.(\\d+)(?:\\.([A-Za-z]+))?`).exec(p.path);
    if (m?.[1] === undefined) rest.push(p.message);
    else fields.push({ path: `fields.${m[1]}${m[2] === undefined ? '' : `.${NAMES[m[2]] ?? m[2]}`}`, message: p.message });
  }
  return { fields, rest: rest.length > 0 ? rest.join(' ') : null };
}

export function QuizEditor({ value, onChange, error, at }: { value: Quiz; onChange: (quiz: Quiz) => void; error: ToolCallError | null; at: string }) {
  const { t } = useApp();
  const dropped = useRef(new Map<string, number>());
  const questions = value.questions.map(editable);
  const fields: FormField[] = questions.map((q) => ({ key: q.key, label: q.label, type: q.type, options: q.options }));
  const problems = problemsOf(error, at);

  const setQuestions = (next: FieldQuestion[]) => onChange({ ...value, questions: next });
  const fromFields = (changed: FormField[]) => {
    const before = new Map(questions.map((q) => [q.key, q]));
    setQuestions(
      changed.map((f) => {
        const type: QuizType = f.type === 'checkbox' ? 'checkbox' : 'choice';
        const options = f.options ?? [];
        const was = before.get(f.key);
        let correct: number[] = [];
        if (was && was.options.length === options.length && was.options.every((o, i) => o === options[i])) correct = was.correct;
        else if (was) {
          const moved = reindex(was.options, options, was.correct);
          correct = moved.correct;
          const lost = dropped.current.get(f.key);
          dropped.current.delete(f.key);
          if (moved.droppedAt !== null) dropped.current.set(f.key, moved.droppedAt);
          else if (lost !== undefined && insertedAt(was.options, options) === lost) correct = [...correct, lost].sort((a, b) => a - b);
        }
        if (type === 'choice' && correct.length > 1) correct = correct.slice(0, 1);
        return { key: f.key, label: f.label, type, options, correct };
      }),
    );
  };

  return (
    <Card title={t('portal.quiz')} data-testid="quiz-editor">
      <div className="flex flex-col gap-4 p-3">
        {problems.rest ? (
          <p role="alert" className="text-small text-danger">
            {problems.rest}
          </p>
        ) : null}
        <div className="flex flex-wrap gap-4">
          <label className="flex items-center gap-2 text-body text-text-secondary">
            {t('portal.quiz.passPercent')}
            <Input
              type="number"
              min={0}
              max={100}
              className="w-20"
              value={String(value.passPercent)}
              onChange={(e) => onChange({ ...value, passPercent: Math.min(100, Math.max(0, Number.parseInt(e.target.value, 10) || 0)) })}
              data-testid="quiz-pass"
            />
          </label>
          <label className="flex items-center gap-2 text-body text-text-secondary">
            {t('portal.quiz.retakes')}
            <Input
              type="number"
              min={0}
              max={100}
              className="w-20"
              value={String(value.retakes)}
              onChange={(e) => onChange({ ...value, retakes: Math.min(100, Math.max(0, Number.parseInt(e.target.value, 10) || 0)) })}
              data-testid="quiz-retakes"
            />
          </label>
        </div>
        <QuestionsEditor
          value={fields}
          onChange={fromFields}
          types={QUIZ_TYPES}
          features={['checkboxOptions']}
          problems={problems.fields}
          max={MAX_QUESTIONS}
          min={1}
          addOne="choice"
          newField={(type, all) => ({ key: freshId(all), label: '', type, options: [] })}
          extras={(field, index) => {
            const q = questions[index];
            if (!q) return null;
            const multiple = field.type === 'checkbox';
            const set = (correct: number[]) => setQuestions(questions.map((x, i) => (i === index ? { ...x, correct } : x)));
            return (
              <FieldRow label={t(multiple ? 'portal.quiz.rightMany' : 'portal.quiz.right')}>
                {q.options.length === 0 ? (
                  <span className="flex min-h-control items-center text-small text-text-muted">{t('portal.quiz.choicesFirst')}</span>
                ) : (
                  <div className="flex flex-col gap-1" data-testid="quiz-right">
                    {q.options.map((option, c) => (
                      <label key={c} className="flex items-center gap-2 text-body text-text">
                        <input
                          type={multiple ? 'checkbox' : 'radio'}
                          name={`quiz-right-${q.key}`}
                          className="size-checkbox accent-accent"
                          checked={q.correct.includes(c)}
                          onChange={(e) => set(multiple ? (e.target.checked ? [...q.correct, c].sort((a, b) => a - b) : q.correct.filter((x) => x !== c)) : [c])}
                          aria-label={t('portal.quiz.rightChoice', { n: c + 1 })}
                        />
                        <span className="min-w-0 flex-1 truncate">{option}</span>
                      </label>
                    ))}
                  </div>
                )}
              </FieldRow>
            );
          }}
          words={{
            add: t('portal.quiz.addQuestion'),
            type: (type) => t(type === 'checkbox' ? 'portal.quiz.type.checkbox' : 'portal.quiz.type.choice'),
            untitled: (index) => t('portal.quiz.question', { n: index + 1 }),
          }}
          testIds={{ list: 'quiz-questions', add: 'quiz-add-question', row: (index) => `quiz-question-${index}` }}
          idPrefix="quiz-question"
        />
      </div>
    </Card>
  );
}

function insertedAt(before: readonly string[], after: readonly string[]): number {
  if (after.length !== before.length + 1) return -1;
  let head = 0;
  while (head < before.length && before[head] === after[head]) head++;
  for (let i = head; i < before.length; i++) if (before[i] !== after[i + 1]) return -1;
  return head;
}
