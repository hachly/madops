// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, cn, EmptyState, Icon, Menu, MenuContent, MenuItem, MenuLabel, MenuTrigger, Notice, Skeleton } from '@mados/ui';
import { Link } from '@tanstack/react-router';
import { ArrowRightLeft, KanbanSquare } from 'lucide-react';
import { useEffect, useMemo, useRef, useState, type DragEvent } from 'react';
import { ReadCache, useApi, useToolQuery, type Query } from '../api/api-context.tsx';
import type { ToolInput } from '../api/tools.generated.ts';
import { useApp } from '../app-context.tsx';
import { useChange } from '../records/page/side-cards.tsx';
import { DueValue, UserIdsValue } from '../records/values.tsx';
import { TASK_READS, TaskToggle, useTaskDone, type Task, type TaskPage } from './shared.tsx';

interface Status {
  id: string;
  name: string;
  done: boolean;
}

const PAGE = 200;
const LIVE_MS = 4_000;

export function useLiveRefresh(query: Pick<Query<unknown>, 'refresh'>, ms = LIVE_MS) {
  const refresh = useRef(query.refresh);
  refresh.current = query.refresh;
  useEffect(() => {
    const timer = window.setInterval(() => {
      if (document.visibilityState === 'visible') void refresh.current();
    }, ms);
    return () => window.clearInterval(timer);
  }, [ms]);
}

export function TaskBoard({ projectId, subAccountId }: { projectId: string; subAccountId: string }) {
  const { t, format } = useApp();
  const api = useApi();
  const change = useChange();
  const { toggle, canEdit, canToggle } = useTaskDone();
  const [limit, setLimit] = useState(PAGE);
  const [over, setOver] = useState<string | null>(null);
  const [said, setSaid] = useState('');
  const dragging = useRef<Task | null>(null);

  const statuses = useToolQuery('tasks.statuses.get', { projectId });
  const input = useMemo((): ToolInput<'tasks.list'> => ({ projectId, groupBy: 'status', sort: [{ field: 'dueAt', direction: 'asc' }], limit }), [projectId, limit]);
  const page = useToolQuery('tasks.list', input);
  useLiveRefresh(page);
  const key = ReadCache.key('tasks.list', input);
  const tasks = page.data?.tasks ?? [];

  const moveTo = (task: Task, status: Status) => {
    if (task.statusId === status.id) return;
    void change({
      tool: 'tasks.update',
      input: { id: task.id, version: task.version, statusId: status.id },
      done: t('tasks.statusSet', { status: status.name }),
      after: (saved) => {
        const entry = api.cache.get<TaskPage>(key);
        if (saved && entry) api.cache.set(key, { ...entry.data, tasks: entry.data.tasks.map((x) => (x.id === saved.id ? saved : x)) });
        if (saved) setSaid(t('tasks.board.moved', { title: task.title ?? '', status: status.name }));
        api.cache.invalidate(...TASK_READS);
      },
    });
  };

  const onDrop = (event: DragEvent, status: Status) => {
    event.preventDefault();
    setOver(null);
    const task = dragging.current;
    dragging.current = null;
    if (task) moveTo(task, status);
  };

  if (statuses.error || page.error) {
    const error = statuses.error ?? page.error;
    return (
      <Notice
        tone="danger"
        title={t('records.list.error', { records: t('records.task.many') })}
        description={error?.message}
        action={
          <Button size="sm" onClick={() => void Promise.all([statuses.refresh(), page.refresh()])}>
            {t('records.retry')}
          </Button>
        }
      />
    );
  }

  const columns = statuses.data?.statuses ?? [];
  return (
    <div className="flex flex-col gap-2" data-testid="task-board">
      <p role="status" aria-live="polite" className="sr-only" data-testid="board-announce">
        {said}
      </p>
      <div className="flex gap-3 overflow-x-auto pb-2">
        {statuses.loading
          ? Array.from({ length: 3 }, (_, i) => <Skeleton key={i} className="h-40 w-72 shrink-0 rounded-md" />)
          : columns.map((status) => {
              const cards = tasks.filter((task) => task.statusId === status.id);
              return (
                <section
                  key={status.id}
                  aria-label={status.name}
                  className={cn('flex w-72 shrink-0 flex-col rounded-md border bg-surface-subtle', over === status.id ? 'border-accent-border' : 'border-border')}
                  data-testid="task-column"
                  data-status={status.name}
                  onDragOver={(event) => {
                    event.preventDefault();
                    event.dataTransfer.dropEffect = 'move';
                    setOver(status.id);
                  }}
                  onDragLeave={() => setOver((current) => (current === status.id ? null : current))}
                  onDrop={(event) => onDrop(event, status)}
                >
                  <header className="flex items-center justify-between gap-2 border-b border-border px-3 py-2">
                    <h2 className="truncate text-heading text-text">{status.name}</h2>
                    <Badge tone={status.done ? 'success' : 'neutral'}>{page.data ? format.number(cards.length) : '–'}</Badge>
                  </header>
                  <ol className="flex min-h-24 flex-col gap-2 p-2" aria-busy={page.loading || page.refreshing}>
                    {page.loading ? <Skeleton className="h-16 w-full rounded-md" /> : null}
                    {cards.map((task) => (
                      <li
                        key={task.id}
                        draggable={canEdit === true}
                        onDragStart={(event) => {
                          event.dataTransfer.setData('text/plain', task.id);
                          event.dataTransfer.effectAllowed = 'move';
                          dragging.current = task;
                        }}
                        className={cn('flex flex-col gap-1.5 rounded-md border border-border bg-surface p-2.5', canEdit && 'cursor-grab active:cursor-grabbing')}
                        data-testid="task-card"
                        data-title={task.title}
                      >
                        <div className="flex items-start justify-between gap-1">
                          <span className="flex min-w-0 items-center gap-1">
                            {canToggle(task) ? <TaskToggle task={task} onToggle={(one) => void toggle(one)} /> : null}
                            <Link
                              to="/s/$subAccountId/tasks/$recordId"
                              params={{ subAccountId, recordId: task.id }}
                              className={cn('min-w-0 truncate text-body-medium hover:underline', task.done ? 'text-text-muted line-through' : 'text-text')}
                            >
                              {task.title}
                            </Link>
                          </span>
                          {canEdit ? (
                            <Menu>
                              <MenuTrigger asChild>
                                <Button variant="ghost" size="icon-sm" aria-label={t('tasks.board.move', { title: task.title ?? '' })} data-testid="task-card-move">
                                  <Icon icon={ArrowRightLeft} size="sm" />
                                </Button>
                              </MenuTrigger>
                              <MenuContent>
                                <MenuLabel>{t('tasks.board.moveTo')}</MenuLabel>
                                {columns
                                  .filter((s) => s.id !== task.statusId)
                                  .map((s) => (
                                    <MenuItem key={s.id} onSelect={() => moveTo(task, s)}>
                                      {s.name}
                                    </MenuItem>
                                  ))}
                              </MenuContent>
                            </Menu>
                          ) : null}
                        </div>
                        <div className="flex items-center justify-between gap-2 text-small text-text-secondary">
                          {task.dueAt ? <DueValue at={task.dueAt} overdue={task.overdue === true} /> : <span />}
                          <span className="flex items-center gap-1.5">
                            {task.priority === 'high' || task.priority === 'urgent' ? <Badge tone="warning">{t(`records.task.priority.${task.priority}`)}</Badge> : null}
                            {task.assigneeIds?.length ? <UserIdsValue ids={task.assigneeIds} /> : null}
                          </span>
                        </div>
                      </li>
                    ))}
                  </ol>
                </section>
              );
            })}
      </div>
      {page.data && tasks.length < page.data.count ? (
        <Button variant="ghost" size="sm" className="w-fit" onClick={() => setLimit((n) => n + PAGE)}>
          {t('tasks.board.more', { count: format.number(page.data.count - tasks.length) })}
        </Button>
      ) : null}
      {!statuses.loading && columns.length === 0 ? <EmptyState icon={KanbanSquare} title={t('tasks.board.noStatuses')} /> : null}
    </div>
  );
}
