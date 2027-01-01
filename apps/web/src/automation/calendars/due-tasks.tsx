// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Icon, cn } from '@mados/ui';
import { Link, useParams } from '@tanstack/react-router';
import { Circle, CircleCheck } from 'lucide-react';
import { useMemo, useState } from 'react';
import { useApi, useToolQuery } from '../../api/api-context.tsx';
import { useAllowed } from '../../api/boot.ts';
import { useApp } from '../../app-context.tsx';
import type { Task } from '../../tasks/shared.tsx';
import { instantOf, step, wallClock } from './calendar-layout.ts';
import { useCalendarWords } from './calendar-words.ts';

export type DueTasks = ReadonlyMap<string, readonly Task[]>;

const KEY = 'madops.calendar.tasks';

function savedChoice(): boolean | null {
  try {
    const saved = window.localStorage.getItem(KEY);
    return saved === null ? null : saved === '1';
  } catch {
    return null;
  }
}

export function useDueTasks(range: { from: string; to: string } | null, userIds: readonly string[]): { on: boolean; setOn: ((on: boolean) => void) | null; tasks: DueTasks } {
  const { prefs } = useApp();
  const { session } = useApi();
  const zone = prefs.timeZone;
  const { allowed } = useAllowed(['tasks.list']);
  const may = allowed?.has('tasks.list') === true;
  const [chosen, setChosen] = useState(savedChoice);
  const own = useToolQuery('tasks.list', may && chosen === null ? { assigneeId: session.userId, limit: 1, count: false } : null);
  const on = may && (chosen ?? (own.data?.tasks.length ?? 0) > 0);
  const dueFrom = range ? instantOf(range.from, 0, zone) : null;
  const dueTo = range ? instantOf(step('day', range.to, 1), 0, zone) : null;
  const due = useToolQuery(
    'tasks.list',
    on && dueFrom && dueTo
      ? { dueFrom, dueTo, sort: [{ field: 'dueAt', direction: 'asc' }], limit: 500, ...(userIds.length ? { filter: { any: userIds.map((value) => ({ field: 'assigneeIds', op: 'is' as const, value })) } } : {}) }
      : null,
  );
  const tasks = useMemo(() => {
    const byDay = new Map<string, Task[]>();
    for (const task of due.data?.tasks ?? []) {
      if (!task.dueAt) continue;
      const { date } = wallClock(task.dueAt, zone);
      byDay.set(date, [...(byDay.get(date) ?? []), task]);
    }
    return byDay;
  }, [due.data, zone]);
  const setOn = (next: boolean) => {
    setChosen(next);
    try {
      window.localStorage.setItem(KEY, next ? '1' : '0');
    } catch {
    }
  };
  return { on, setOn: may ? setOn : null, tasks };
}

export function DueTask({ task }: { task: Task }) {
  const { t } = useApp();
  const words = useCalendarWords();
  const { subAccountId = '' } = useParams({ strict: false });
  const label = t('calendars.task.label', { title: task.title ?? '', time: task.dueAt ? words.time(task.dueAt) : '' });
  return (
    <Link
      to="/s/$subAccountId/tasks/$recordId"
      params={{ subAccountId, recordId: task.id }}
      className={cn('flex min-h-5 min-w-0 shrink-0 items-center gap-1 rounded-sm border border-border bg-surface px-1.5 text-caption-medium hover:bg-hover', task.done ? 'text-text-muted line-through' : task.overdue ? 'text-danger' : 'text-text')}
      title={label}
      aria-label={label}
      data-testid="calendar-task"
    >
      <Icon icon={task.done ? CircleCheck : Circle} size="sm" />
      <span className="truncate">{task.title}</span>
    </Link>
  );
}
