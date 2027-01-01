// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { useCallback, type ReactNode } from 'react';
import type { ToolOutput } from '../api/tools.generated.ts';
import type { ToolCallError } from '../api/tools.ts';
import { useApp } from '../app-context.tsx';
import { useConfirm } from '../automation/workflows/confirm.tsx';
import { useAct, type ActOptions } from '../shared/act.tsx';

const blanksIn = (error: ToolCallError): string | null => error.fieldMessage('withPlaceholders');

export function useAskBlanks(): { askBlanks: (error: ToolCallError) => Promise<boolean> | null; dialog: ReactNode } {
  const { t } = useApp();
  const { ask, dialog } = useConfirm();
  const askBlanks = useCallback(
    (error: ToolCallError) => {
      const description = blanksIn(error);
      if (description === null) return null;
      return ask({ title: t('sites.project.publishBlanks'), description, confirm: t('shared.mergeFields.publishAnyway'), cancel: t('shared.mergeFields.back') }).then((yes) => yes === true);
    },
    [ask, t],
  );
  return { askBlanks, dialog };
}

type Publishes = 'sites.projects.publish' | 'sites.blog.posts.publish' | 'sites.split-tests.start';

export function usePublish() {
  const act = useAct();
  const { askBlanks, dialog } = useAskBlanks();
  const publish = useCallback(
    async <N extends Publishes>(options: ActOptions<N>): Promise<ToolOutput<N> | null> => {
      const refused: { asked: Promise<boolean> | null } = { asked: null };
      const done = await act({ ...options, onError: (error) => (refused.asked = askBlanks(error)) !== null || options.onError?.(error) === true });
      if (!(await refused.asked)) return done;
      return act({ ...options, input: { ...options.input, withPlaceholders: true } });
    },
    [act, askBlanks],
  );
  return { publish, dialog };
}
