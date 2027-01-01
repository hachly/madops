// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Card, Input, Skeleton, Table, TableBody, TableCell, TableRow } from '@mados/ui';
import { Link } from '@tanstack/react-router';
import { useState } from 'react';
import { useApi, useToolQuery } from '../api/api-context.tsx';
import { useApp } from '../app-context.tsx';
import { useChange } from '../records/page/side-cards.tsx';
import type { Filter } from '../records/types.ts';
import { DueValue } from '../records/values.tsx';
import { TaskAssignees } from './task-cards.tsx';
import { TASK_READS, TaskToggle, useTaskDone } from './shared.tsx';
import { usePagedList } from '../shared/pages.tsx';

export interface TaskTableProps {
  title: string;
  subAccountId: string;
  filter: Filter;
  adds: Record<string, unknown>;
  addLabel: string;
  testId: string;
}

export function TaskTable({ title, subAccountId, filter, adds, addLabel, testId }: TaskTableProps) {
  const { t, format } = useApp();
  const api = useApi();
  const change = useChange();
  const [text, setText] = useState('');
  const page = usePagedList('tasks.list', { filter, sort: [{ field: 'dueAt', direction: 'asc' }], limit: 100 });
  const { toggle, canAdd, canEdit, canToggle } = useTaskDone();
  const tasks = page.data?.tasks ?? [];
  const finished = useToolQuery('tasks.list', page.data && page.data.count > tasks.length ? { filter: { all: [filter, { field: 'done', op: 'is', value: true }] }, limit: 1 } : null);
  const done = finished.data?.count ?? tasks.filter((task) => task.done).length;

  const add = (taskTitle: string) =>
    void change({
      tool: 'tasks.create',
      input: { title: taskTitle, ...adds },
      done: t('tasks.added', { title: taskTitle }),
      after: () => api.cache.invalidate(...TASK_READS),
    });

  return (
    <Card title={title} actions={page.data ? <Badge data-testid={`${testId}-progress`}>{t('tasks.progress', { done: format.number(done), total: format.number(page.data.count) })}</Badge> : null} className="@container" data-testid={testId}>
      {page.loading ? (
        <div className="p-3">
          <Skeleton className="w-1/2" />
        </div>
      ) : tasks.length ? (
        <Table aria-label={title}>
          <TableBody>
            {tasks.map((task) => (
              <TableRow key={task.id} data-testid="task-row" data-title={task.title}>
                <TableCell className="w-full max-w-0">
                  <span className="flex min-w-0 items-center gap-2">
                    {canToggle(task) ? <TaskToggle task={task} onToggle={(one) => void toggle(one)} /> : null}
                    <span className="flex min-w-0 flex-col">
                      <Link
                        to="/s/$subAccountId/tasks/$recordId"
                        params={{ subAccountId, recordId: task.id }}
                        className={task.done ? 'truncate text-text-muted line-through hover:underline' : 'truncate text-text hover:underline'}
                      >
                        {task.title}
                      </Link>
                      {task.dueAt ? (
                        <span className="truncate text-small text-text-secondary @lg:hidden">
                          <DueValue at={task.dueAt} overdue={task.overdue === true} />
                        </span>
                      ) : null}
                    </span>
                  </span>
                </TableCell>
                <TableCell className="text-text-secondary @max-lg:hidden">{task.dueAt ? <DueValue at={task.dueAt} overdue={task.overdue === true} /> : null}</TableCell>
                <TableCell className="text-text-secondary">
                  <TaskAssignees task={task} />
                </TableCell>
              </TableRow>
            ))}
          </TableBody>
        </Table>
      ) : (
        <p className="px-3 pt-3 text-small text-text-muted">{t('tasks.none')}</p>
      )}
      {page.pager}
      {canAdd && (!('parentId' in adds) || canEdit) ? (
        <form
          className="p-3"
          onSubmit={(e) => {
            e.preventDefault();
            const value = text.trim();
            if (!value) return;
            setText('');
            add(value);
          }}
        >
          <Input aria-label={addLabel} placeholder={addLabel} value={text} onChange={(e) => setText(e.target.value)} data-testid={`${testId}-add`} />
        </form>
      ) : null}
    </Card>
  );
}
