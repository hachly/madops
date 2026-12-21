// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, Card, FieldRow, Icon, Input, Mono, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Skeleton } from '@mados/ui';
import { Link } from '@tanstack/react-router';
import { Bell, Plus, X } from 'lucide-react';
import { useEffect, useState } from 'react';
import { ReadCache, useApi, useToolQuery } from '../api/api-context.tsx';
import { useAllowed } from '../api/boot.ts';
import { useApp } from '../app-context.tsx';
import { useChange } from '../records/page/side-cards.tsx';
import { taskKind } from '../records/kinds.ts';
import { UserIdsValue } from '../records/values.tsx';
import { RecordPicker } from '../shared/record-picker.tsx';
import { useBusinessZone } from '../shared/business-zone.ts';
import { seenWaits, TASK_READS, type Task } from './shared.tsx';

export function StatusCard({ task, onSaved }: { task: Task; onSaved: (task: Task | null) => void }) {
  const { t, format } = useApp();
  const api = useApi();
  const change = useChange();
  const { allowed } = useAllowed(['tasks.update']);
  const statuses = useToolQuery('tasks.statuses.get', task.projectId ? { projectId: task.projectId } : {});
  const after = (result: Task | null) => {
    api.cache.invalidate(...TASK_READS);
    onSaved(result);
  };
  return (
    <Card data-testid="status-card">
      <div className="flex flex-col px-3 py-2">
        <FieldRow label={t('records.task.field.status')} htmlFor="task-status">
          {statuses.data ? (
            <Select
              disabled={!allowed?.has('tasks.update')}
              value={task.statusId}
              onValueChange={(statusId) => {
                const status = statuses.data?.statuses.find((s) => s.id === statusId);
                if (status) void change({ tool: 'tasks.update', input: { id: task.id, version: task.version, statusId }, done: t('tasks.statusSet', { status: status.name }), after });
              }}
            >
              <SelectTrigger id="task-status" aria-label={t('records.task.field.status')} data-testid="task-status">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                {statuses.data.statuses.map((s) => (
                  <SelectItem key={s.id} value={s.id}>
                    {s.name}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
          ) : (
            <Skeleton className="w-24" />
          )}
        </FieldRow>
        {task.completedAt ? (
          <FieldRow label={t('tasks.completedAt')}>
            <Mono className="flex min-h-control items-center">{format.dateTime(new Date(task.completedAt))}</Mono>
          </FieldRow>
        ) : null}
      </div>
    </Card>
  );
}

export function AssigneesCard({ task, onSaved }: { task: Task; onSaved: (task: Task | null) => void }) {
  const { t } = useApp();
  const api = useApi();
  const change = useChange();
  const { allowed } = useAllowed(['tasks.update']);
  const me = api.session.userId;
  const current = task.assigneeIds;
  if (current === undefined) return null;
  const mine = current.includes(me);
  const assigneeIds = mine ? current.filter((id) => id !== me) : [...current, me];
  return (
    <Card title={t('records.task.field.assignees')} data-testid="assignees-card">
      <div className="flex items-center justify-between gap-2 p-3 text-body text-text">
        <span data-testid="assignees">
          <UserIdsValue ids={current} />
        </span>
        {allowed?.has('tasks.update') ? (
          <Button
            size="sm"
            onClick={() =>
              void change({
                tool: 'tasks.update',
                input: { id: task.id, version: task.version, assigneeIds },
                done: mine ? t('tasks.unassigned') : t('tasks.assigned'),
                after: (result) => {
                  api.cache.invalidate(...TASK_READS);
                  onSaved(result);
                },
              })
            }
          >
            {mine ? t('tasks.unassignMe') : t('records.owner.assignMe')}
          </Button>
        ) : null}
      </div>
    </Card>
  );
}

export function WaitsCard({ task, subAccountId, onSaved }: { task: Task; subAccountId: string; onSaved: () => void }) {
  const { t, format } = useApp();
  const api = useApi();
  const change = useChange();
  const { allowed } = useAllowed(['tasks.dependencies.add', 'tasks.dependencies.remove']);
  const canAdd = allowed?.has('tasks.dependencies.add');
  const [waits, setWaits] = useState<{ on: Awaited<ReturnType<typeof seenWaits>>; blocks: Awaited<ReturnType<typeof seenWaits>> } | null>(null);
  const [adding, setAdding] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const waitsOn = task.waitsOn ?? [];
  const blocking = task.blocks ?? [];
  const key = JSON.stringify([waitsOn, blocking, task.version]);
  const pickKind = taskKind([], []);

  useEffect(() => {
    let live = true;
    void Promise.all([seenWaits(api, waitsOn), seenWaits(api, blocking)])
      .then(([on, blocks]) => {
        if (live) setWaits({ on, blocks });
      })
      .catch(() => undefined);
    return () => {
      live = false;
    };
  }, [key]);

  const after = () => {
    api.cache.invalidate(...TASK_READS);
    onSaved();
  };
  const add = (waitsOnId: string | null) => {
    if (!waitsOnId) return;
    setError(null);
    void change({
      tool: 'tasks.dependencies.add',
      input: { taskId: task.id, waitsOnId },
      done: t('tasks.waits.added'),
      after,
      onError: (refused) => {
        setError(refused.fieldMessage('waitsOnId') ?? refused.message);
        return true;
      },
    }).then((made) => {
      if (made) setAdding(false);
    });
  };
  const remove = (w: Task) =>
    void change({ tool: 'tasks.dependencies.remove', input: { taskId: task.id, waitsOnId: w.id }, done: t('tasks.waits.removed', { title: w.title ?? '' }), after });

  const row = (w: Task, removable: boolean) => (
    <li key={w.id} className="flex h-row items-center gap-2 rounded-sm px-2 hover:bg-hover" data-testid="wait" data-title={w.title}>
      <Link to="/s/$subAccountId/tasks/$recordId" params={{ subAccountId, recordId: w.id }} className="min-w-0 flex-1 truncate text-body text-text hover:underline">
        {w.title}
      </Link>
      <Badge tone={w.done ? 'success' : 'warning'}>{w.done ? t('tasks.state.done') : t('tasks.state.open')}</Badge>
      {removable && allowed?.has('tasks.dependencies.remove') ? (
        <Button variant="ghost" size="icon-sm" aria-label={t('tasks.waits.remove', { title: w.title ?? '' })} onClick={() => remove(w)} data-testid="wait-remove">
          <Icon icon={X} size="sm" />
        </Button>
      ) : null}
    </li>
  );
  const hiddenLine = (count: number) =>
    count ? (
      <li className="px-2 py-1 text-small text-text-muted" data-testid="waits-hidden">
        {t('tasks.waits.hidden', { count: format.number(count) })}
      </li>
    ) : null;

  return (
    <Card
      title={t('tasks.waits.title')}
      data-testid="waits-card"
      actions={canAdd ? (
        <Button variant="ghost" size="icon-sm" aria-label={t('tasks.waits.add')} aria-expanded={adding} onClick={() => setAdding((open) => !open)} data-testid="wait-add">
          <Icon icon={Plus} size="sm" />
        </Button>
      ) : null}
    >
      <div className="flex flex-col gap-2 p-1">
        {canAdd && adding ? (
          <div className="flex flex-col gap-1 px-2 pt-1">
            <RecordPicker kind={pickKind} value={null} onChange={(id) => add(id === task.id ? null : id)} label={t('tasks.waits.pick')} id="wait-pick" />
            {error ? <p className="text-small text-danger" role="alert">{error}</p> : null}
          </div>
        ) : null}
        {waitsOn.length === 0 && blocking.length === 0 ? (
          adding ? null : <p className="px-2 py-1.5 text-small text-text-muted">{t('tasks.waits.none')}</p>
        ) : waits === null ? (
          <div className="p-2">
            <Skeleton className="w-1/2" />
          </div>
        ) : (
          <>
            {waitsOn.length ? (
              <div>
                <p className="px-2 pt-1 text-small-medium text-text-muted">{t('tasks.waits.on')}</p>
                <ul data-testid="waits-on">
                  {waits.on.seen.map((w) => row(w, true))}
                  {hiddenLine(waits.on.hidden)}
                </ul>
              </div>
            ) : null}
            {blocking.length ? (
              <div>
                <p className="px-2 pt-1 text-small-medium text-text-muted">{t('tasks.waits.blocks')}</p>
                <ul data-testid="waits-blocks">
                  {waits.blocks.seen.map((w) => row(w, false))}
                  {hiddenLine(waits.blocks.hidden)}
                </ul>
              </div>
            ) : null}
          </>
        )}
      </div>
    </Card>
  );
}

const REMINDER_CHOICES = [5, 15, 30, 60, 120, 1440, 2880, 10080] as const;

export function RemindersCard({ task, onSaved }: { task: Task; onSaved: (result: Task | null) => void }) {
  const { t, format } = useApp();
  const api = useApi();
  const change = useChange();
  const { allowed } = useAllowed(['tasks.reminders.set']);
  const canSet = allowed?.has('tasks.reminders.set');
  const current = [...(task.reminders ?? [])].sort((a, b) => a.minutesBefore - b.minutesBefore);
  const free = REMINDER_CHOICES.filter((m) => !current.some((r) => r.minutesBefore === m));
  const [choice, setChoice] = useState<string>('');

  const words = (minutes: number) =>
    minutes % 1440 === 0
      ? t('tasks.reminders.days', { count: format.number(minutes / 1440) })
      : minutes % 60 === 0
        ? t('tasks.reminders.hours', { count: format.number(minutes / 60) })
        : t('tasks.reminders.minutes', { count: format.number(minutes) });

  const set = (next: { minutesBefore: number }[], done: string) =>
    void change({
      tool: 'tasks.reminders.set',
      input: { id: task.id, reminders: next },
      done,
      after: (result) => {
        api.cache.invalidate('tasks.get');
        onSaved(result);
      },
    });

  if (task.reminders === undefined) return null;
  return (
    <Card title={t('tasks.reminders.title')} data-testid="reminders-card">
      <div className="flex flex-col gap-2 p-3">
        {task.dueAt === null ? <p className="text-small text-text-muted">{t('tasks.reminders.noDue')}</p> : null}
        {current.length ? (
          <ul className="flex flex-col">
            {current.map((r) => (
              <li key={r.minutesBefore} className="flex h-row items-center gap-2" data-testid="reminder">
                <Icon icon={Bell} size="sm" className="text-text-muted" />
                <span className="min-w-0 flex-1 truncate text-body text-text">{words(r.minutesBefore)}</span>
                {canSet ? (
                  <Button
                    variant="ghost"
                    size="icon-sm"
                    aria-label={t('tasks.reminders.remove', { when: words(r.minutesBefore) })}
                    onClick={() => set(current.filter((x) => x.minutesBefore !== r.minutesBefore), t('tasks.reminders.removed', { when: words(r.minutesBefore) }))}
                    data-testid="reminder-remove"
                  >
                    <Icon icon={X} size="sm" />
                  </Button>
                ) : null}
              </li>
            ))}
          </ul>
        ) : (
          <p className="text-small text-text-muted">{t('tasks.reminders.none')}</p>
        )}
        {canSet && free.length && current.length < 10 ? (
          <Select
            value={choice}
            onValueChange={(value) => {
              setChoice('');
              const minutes = Number(value);
              set([...current, { minutesBefore: minutes }], t('tasks.reminders.added', { when: words(minutes) }));
            }}
          >
            <SelectTrigger aria-label={t('tasks.reminders.add')} data-testid="reminder-add">
              <SelectValue placeholder={t('tasks.reminders.add')} />
            </SelectTrigger>
            <SelectContent>
              {free.map((m) => (
                <SelectItem key={m} value={String(m)}>
                  {words(m)}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        ) : null}
      </div>
    </Card>
  );
}

interface Series {
  id: string;
  recurrence: { rule: string; timeZone: string; startsOn: string };
  endsOn: string | null;
  active: boolean;
  nextAt: string | null;
  deletedAt: string | null;
}

const FREQUENCIES = ['DAILY', 'WEEKLY', 'MONTHLY', 'YEARLY'] as const;
type Frequency = (typeof FREQUENCIES)[number];

export function RepeatCard({ task }: { task: Task }) {
  const { t, format } = useApp();
  const { zone } = useBusinessZone();
  const api = useApi();
  const change = useChange();
  const { allowed } = useAllowed(['tasks.recurrences.create', 'tasks.recurrences.update', 'tasks.recurrences.delete']);
  const key = ReadCache.key('tasks.series.made', { taskId: task.id });
  const [, rerender] = useState(0);
  useEffect(() => api.cache.subscribe(key, () => rerender((n) => n + 1)), [api.cache, key]);
  const series = api.cache.get<Series | null>(key)?.data ?? null;
  const [frequency, setFrequency] = useState<Frequency>('WEEKLY');
  const [startsOn, setStartsOn] = useState(() => new Date().toISOString().slice(0, 10));

  if (!series && !allowed?.has('tasks.recurrences.create')) return null;
  const keep = (result: Series | null) => api.cache.set(key, result && result.deletedAt === null ? result : null);
  const frequencyOf = (rule: string) => FREQUENCIES.find((f) => rule.startsWith(`FREQ=${f}`)) ?? 'WEEKLY';

  return (
    <Card title={t('tasks.repeat.title')} data-testid="repeat-card">
      <div className="flex flex-col gap-2 p-3">
        {series ? (
          <>
            <p className="text-body text-text" data-testid="series-rule">
              {t(`tasks.repeat.every.${frequencyOf(series.recurrence.rule)}`)}
              {series.active ? null : ` · ${t('tasks.repeat.paused')}`}
            </p>
            <p className="text-small text-text-secondary">
              {t('tasks.repeat.next')}{' '}
              <Mono data-testid="series-next">{series.nextAt ? format.dateTime(new Date(series.nextAt)) : t('tasks.repeat.noNext')}</Mono>
            </p>
            <div className="flex gap-1">
              {allowed?.has('tasks.recurrences.update') ? (
                <Button
                  size="sm"
                  onClick={() =>
                    void change({
                      tool: 'tasks.recurrences.update',
                      input: { id: series.id, active: !series.active },
                      done: series.active ? t('tasks.repeat.pausedDone') : t('tasks.repeat.resumedDone'),
                      after: (result) => keep(result ?? { ...series }),
                    })
                  }
                >
                  {series.active ? t('tasks.repeat.pause') : t('tasks.repeat.resume')}
                </Button>
              ) : null}
              {allowed?.has('tasks.recurrences.delete') ? (
                <Button
                  size="sm"
                  variant="ghost"
                  onClick={() =>
                    void change({
                      tool: 'tasks.recurrences.delete',
                      input: { id: series.id },
                      done: t('tasks.repeat.stopped'),
                      after: (result) => keep(result ? null : series),
                    })
                  }
                >
                  {t('tasks.repeat.stop')}
                </Button>
              ) : null}
            </div>
          </>
        ) : (
          <form
            className="flex flex-col gap-2"
            onSubmit={(e) => {
              e.preventDefault();
              void change({
                tool: 'tasks.recurrences.create',
                input: { taskId: task.id, recurrence: { rule: `FREQ=${frequency}`, timeZone: zone, startsOn } },
                done: t('tasks.repeat.made'),
                after: keep,
              });
            }}
          >
            {task.seriesId ? <p className="text-small text-text-muted">{t('tasks.repeat.partOf')}</p> : null}
            <Select value={frequency} onValueChange={(f) => setFrequency(f as Frequency)}>
              <SelectTrigger aria-label={t('tasks.repeat.frequency')} data-testid="repeat-frequency">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                {FREQUENCIES.map((f) => (
                  <SelectItem key={f} value={f}>
                    {t(`tasks.repeat.every.${f}`)}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
            <Input type="date" aria-label={t('tasks.repeat.startsOn')} value={startsOn} onChange={(e) => setStartsOn(e.target.value)} />
            <Button type="submit" size="sm" data-testid="repeat-save">
              {t('tasks.repeat.save')}
            </Button>
          </form>
        )}
      </div>
    </Card>
  );
}
