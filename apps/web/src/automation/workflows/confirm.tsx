// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Dialog, DialogContent } from '@mados/ui';
import { useCallback, useRef, useState, type ReactNode } from 'react';
import { useApp } from '../../app-context.tsx';
import type { Translate } from '../../i18n/translator.ts';
import { removeBranch } from './graph.ts';
import { nameOf } from './steps.ts';
import type { Definition } from './types.ts';

export interface Question {
  title: string;
  description?: string;
  confirm: string;
}

export type Ask = (question: Question) => Promise<boolean>;

export function stepNames(definition: Definition, ids: Iterable<string>, t: Translate, list: (items: string[]) => string): string {
  const names = [...ids].map((id) => `“${nameOf(definition, id, t) ?? id}”`);
  const shown = names.slice(0, 4);
  return names.length > shown.length ? list([...shown, t('automation.confirm.more', { count: names.length - shown.length })]) : list(shown);
}

export function deleteQuestion(definition: Definition, ids: ReadonlySet<string>, t: Translate, list: (items: string[]) => string): Question {
  return {
    title: t('automation.confirm.deleteSteps.title', { count: ids.size }),
    description: t('automation.confirm.deleteSteps.description', { count: ids.size, steps: stepNames(definition, ids, t, list) }),
    confirm: t('automation.confirm.deleteSteps.go', { count: ids.size }),
  };
}

export const filled = (value: unknown): boolean =>
  value !== undefined && value !== null && value !== '' && !(Array.isArray(value) && value.length === 0) && !(typeof value === 'object' && !Array.isArray(value) && Object.keys(value).length === 0);

export function stepsGoneWith(definition: Definition, stepId: string, branchIds: readonly string[]): string[] {
  let def = definition;
  for (const id of branchIds) def = removeBranch(def, stepId, id);
  const left = new Set(def.steps.map((s) => s.id));
  return definition.steps.filter((s) => !left.has(s.id)).map((s) => s.id);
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
  const answer = useRef<((yes: boolean) => void) | null>(null);
  const ask = useCallback<Ask>(
    (next) =>
      new Promise<boolean>((resolve) => {
        answer.current?.(false);
        answer.current = resolve;
        setQuestion(next);
      }),
    [],
  );
  const close = (yes: boolean) => {
    answer.current?.(yes);
    answer.current = null;
    setQuestion(null);
  };
  const dialog = (
    <Dialog open={question !== null} onOpenChange={(open) => (open ? null : close(false))}>
      <DialogContent title={question?.title ?? ''} {...(question?.description ? { description: question.description } : {})} closeLabel={t('shell.close')} data-testid="workflow-confirm">
        <div className="flex justify-end gap-2 pt-2">
          <Button variant="ghost" onClick={() => close(false)} data-testid="workflow-confirm-keep">
            {t('automation.confirm.keep')}
          </Button>
          <Button variant="danger" onClick={() => close(true)} data-testid="workflow-confirm-go">
            {question?.confirm}
          </Button>
        </div>
      </DialogContent>
    </Dialog>
  );
  return { ask, dialog };
}
