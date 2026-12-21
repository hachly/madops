// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Icon } from '@mados/ui';
import { Circle, CircleCheck } from 'lucide-react';
import { useAllowed } from '../api/boot.ts';
import { useApi, type Api } from '../api/api-context.tsx';
import type { ToolOutput } from '../api/tools.generated.ts';
import { ToolCallError } from '../api/tools.ts';
import { useApp } from '../app-context.tsx';
import { useChange } from '../records/page/side-cards.tsx';
import type { RecordRow } from '../records/types.ts';

export type Task = ToolOutput<'tasks.get'> & { ownerId?: never };

export interface Project extends RecordRow {
  name: string;
  description: string;
  memberIds: string[];
  startOn: string | null;
  dueOn: string | null;
  private: boolean;
  folderId: string | null;
  progress: { total: number; done: number };
}

export type TaskPage = ToolOutput<'tasks.list'>;

export const TASK_READS = ['tasks.list', 'tasks.get', 'projects.list', 'projects.get'] as const;

export async function seenWaits(api: Api, ids: readonly string[]): Promise<{ seen: Task[]; hidden: number }> {
  const answers = await Promise.all(
    ids.map((id) =>
      api.call('tasks.get', { id }).catch((error: unknown) => {
        if (error instanceof ToolCallError && error.code === 'not_found') return null;
        throw error;
      }),
    ),
  );
  const seen = answers.filter((t): t is Task => t !== null);
  return { seen, hidden: answers.length - seen.length };
}

export function useTaskDone(after: (result: Task | null) => void = () => undefined) {
  const { t } = useApp();
  const api = useApi();
  const change = useChange();
  const { allowed } = useAllowed(['tasks.create', 'tasks.complete', 'tasks.reopen', 'tasks.update']);
  const canEdit = allowed?.has('tasks.update') === true;
  const canToggle = (task: Task) =>
    allowed?.has(task.done ? 'tasks.reopen' : 'tasks.complete') === true && (canEdit || task.assigneeIds?.includes(api.session.userId) === true);

  const refresh = (result: Task | null) => {
    api.cache.invalidate(...TASK_READS);
    after(result);
  };

  const complete = (task: Task) =>
    change({ tool: 'tasks.complete', input: { id: task.id }, done: t('tasks.completed', { title: task.title ?? '' }), after: refresh });

  const reopen = (task: Task) =>
    change({ tool: 'tasks.reopen', input: { id: task.id }, done: t('tasks.reopened', { title: task.title ?? '' }), after: refresh });

  const toggle = (task: Task) => (task.done ? reopen(task) : complete(task));

  return { complete, reopen, toggle, canToggle, canAdd: allowed?.has('tasks.create'), canEdit };
}

export function TaskToggle({ task, onToggle }: { task: Task; onToggle: (task: Task) => void }) {
  const { t } = useApp();
  return (
    <Button
      variant="ghost"
      size="icon-sm"
      aria-pressed={task.done}
      aria-label={task.done ? t('tasks.reopenOne', { title: task.title ?? '' }) : t('tasks.completeOne', { title: task.title ?? '' })}
      onClick={() => onToggle(task)}
      data-testid="task-toggle"
      className={task.done ? 'text-success' : undefined}
    >
      <Icon icon={task.done ? CircleCheck : Circle} size="sm" />
    </Button>
  );
}
