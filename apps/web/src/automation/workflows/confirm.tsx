// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Dialog, DialogContent, ScopeDialog, type ScopeOption } from '@mados/ui';
import { useCallback, useRef, useState, type ReactNode } from 'react';
import { useApp } from '../../app-context.tsx';
import type { Translate } from '../../i18n/translator.ts';
import { goneFrom, removeBranch, removeStep } from './graph.ts';
import { nameOf } from './steps.ts';
import { branchWords } from './summaries.ts';
import type { Definition, Inside, Step } from './types.ts';

export interface Question {
  title: string;
  description?: string;
  confirm: string;
  cancel?: string;
  other?: string;
  options?: readonly ScopeOption[];
  back?: () => void;
}

type Answer = boolean | string;
export type Ask = (question: Question) => Promise<Answer>;

export function stepNames(definition: Definition, ids: Iterable<string>, t: Translate, list: (items: string[]) => string): string {
  const names = [...ids].map((id) => `“${nameOf(definition, id, t) ?? t('automation.trigger.gone')}”`);
  const shown = names.slice(0, 10);
  return names.length > shown.length ? list([...shown, t('automation.confirm.more', { count: names.length - shown.length })]) : list(shown);
}

export function deleteQuestion(definition: Definition, ids: readonly string[], t: Translate, list: (items: string[]) => string): Question {
  return {
    title: t('automation.confirm.deleteSteps.title', { count: ids.length }),
    description: t('automation.confirm.deleteSteps.description', { count: ids.length, steps: stepNames(definition, ids, t, list) }),
    confirm: t('automation.confirm.deleteSteps.go', { count: ids.length }),
  };
}

export function deletePathsQuestion(definition: Definition, step: Step, t: Translate, list: (items: string[]) => string): Question {
  const option = (value: string, label: string) => {
    const gone = goneFrom(definition, removeStep(definition, step.id, value)).filter((id) => id !== step.id);
    return { value, label, ...(gone.length > 0 ? { description: t('automation.confirm.alsoGoes', { steps: stepNames(definition, gone, t, list) }) } : {}) };
  };
  return {
    title: t('automation.confirm.deleteSteps.title', { count: 1 }),
    confirm: t('automation.menu.delete'),
    options: [
      ...(step.branches ?? []).filter((b) => b.next).map((b) => option(b.id, t('automation.confirm.keepPath', { path: branchWords(step, b.id, t) }))),
      option('*', t('automation.confirm.everythingBelow')),
    ],
    back: () => document.querySelector<HTMLElement>(`.react-flow__node[data-id="s:${step.id}"] button`)?.focus({ preventScroll: true }),
  };
}

export function unpublishQuestion(title: string, held: boolean, active: number, { t, format }: Pick<ReturnType<typeof useApp>, 't' | 'format'>): Question {
  if (active === 0 || held) return { title, ...(active > 0 ? { description: activeIn(active, { t, format }) } : {}), confirm: t('automation.editor.unpublish') };
  return { title, description: activeIn(active, { t, format }), confirm: t('automation.confirm.unpublish.stop'), other: t('automation.confirm.unpublish.finish') };
}

export const activeIn = (active: number, { t, format }: Pick<ReturnType<typeof useApp>, 't' | 'format'>): string => t('automation.confirm.unpublish.active', { count: active, number: format.number(active) });

export function insideWords(said: string, inside: Inside | undefined, t: Translate): string {
  const left = [
    { key: 'automation.editor.publishedInside', count: inside?.moved ?? 0 },
    { key: 'automation.editor.publishedGone', count: inside?.stepGone ?? 0 },
    { key: 'automation.editor.publishedBusy', count: inside?.midStep ?? 0 },
  ] as const;
  return [said, ...left.filter(({ count }) => count > 0).map(({ key, count }) => t(key, { count }))].filter(Boolean).join('. ');
}

export const filled = (value: unknown): boolean =>
  value !== undefined && value !== null && value !== '' && !(Array.isArray(value) && value.length === 0) && !(typeof value === 'object' && !Array.isArray(value) && Object.keys(value).length === 0);

export function stepsGoneWith(definition: Definition, stepId: string, branchIds: readonly string[]): string[] {
  let def = definition;
  for (const id of branchIds) def = removeBranch(def, stepId, id);
  return goneFrom(definition, def);
}

export function changeQuestion(definition: Definition, title: string, gone: readonly string[], t: Translate, list: (items: string[]) => string): Question {
  return {
    title,
    description: gone.length > 0 ? t('automation.confirm.change.steps', { count: gone.length, steps: stepNames(definition, gone, t, list) }) : t('automation.confirm.change.settings'),
    confirm: t('automation.confirm.change.go'),
  };
}

export function useConfirm(): { ask: Ask; dialog: ReactNode } {
  const { t } = useApp();
  const [question, setQuestion] = useState<Question | null>(null);
  const answer = useRef<((yes: Answer) => void) | null>(null);
  const ask = useCallback<Ask>(
    (next) =>
      new Promise<Answer>((resolve) => {
        answer.current?.(false);
        answer.current = resolve;
        setQuestion(next);
      }),
    [],
  );
  const close = (yes: Answer) => {
    answer.current?.(yes);
    answer.current = null;
    setQuestion(null);
  };
  const dialog = question?.options ? (
    <ScopeDialog
      open
      title={question.title}
      label={question.title}
      options={question.options}
      confirmLabel={question.confirm}
      cancelLabel={t('automation.confirm.keep')}
      closeLabel={t('shell.close')}
      tone="danger"
      onConfirm={close}
      onCancel={() => close(false)}
      onCloseAutoFocus={question.back}
    />
  ) : (
    <Dialog open={question !== null} onOpenChange={(open) => (open ? null : close(false))}>
      <DialogContent title={question?.title ?? ''} {...(question?.description ? { description: question.description } : {})} closeLabel={t('shell.close')} data-testid="workflow-confirm">
        <div className="flex justify-end gap-2 pt-2">
          <Button variant="ghost" onClick={() => close(false)} data-testid="workflow-confirm-keep">
            {question?.cancel ?? t('automation.confirm.keep')}
          </Button>
          <Button variant={question?.cancel ? 'primary' : 'danger'} onClick={() => close(true)} data-testid="workflow-confirm-go">
            {question?.confirm}
          </Button>
          {question?.other ? (
            <Button variant="primary" onClick={() => close('other')} data-testid="workflow-confirm-other">
              {question.other}
            </Button>
          ) : null}
        </div>
      </DialogContent>
    </Dialog>
  );
  return { ask, dialog };
}
