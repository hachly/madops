// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { sameValue } from '@mados/shared';
import { Badge, Button, Card, EmptyState, Icon, Input, Mono, Notice, PageHeader, Skeleton, Switch, Textarea } from '@mados/ui';
import { Link, useNavigate, useParams } from '@tanstack/react-router';
import { ArrowLeft, CalendarClock, Copy, Pause, Play, RefreshCw, Trash2 } from 'lucide-react';
import { useRef, useState } from 'react';
import { today } from '../../i18n/format.ts';
import { ReadCache, useApi, useOptionalApi, useToolQuery } from '../../api/api-context.tsx';
import type { ToolInput } from '../../api/tools.generated.ts';
import type { ToolCallError } from '../../api/tools.ts';
import { useApp } from '../../app-context.tsx';
import { useLeaveGuard } from '../../shared/leave-guard.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { errorOf, useAct, useMoney, useWalletCurrency } from '../../money/common.tsx';
import { ModulePage } from '../../pages/module-page.tsx';
import { MarkdownText } from '../../shared/markdown.tsx';
import { PersonName } from '../../shared/people.tsx';
import { useToast } from '../../shell/toasts.tsx';
import { Chip, Field, Refusal, SaveBar, toolWords } from '../common.tsx';
import type { Routine, RoutineRun, Schedule, Trigger } from '../types.ts';
import { GrantFields, grantInput, GrantStatusBadge, SpentLine, ToolPicker, type GrantDraft } from './parts.tsx';
import { newRepeat, RepeatEditor } from '../../shared/repeat-editor.tsx';
import { useBusinessZone } from '../../shared/business-zone.ts';

const ROUTINE_READS = ['routines.get', 'routines.list'] as const;

export function RoutineScreen() {
  const { subAccountId, routineId } = useParams({ strict: false });
  const api = useOptionalApi();
  if (!api || !subAccountId || !routineId) return <ModulePage module="ai-agents" />;
  if (routineId === 'new') return <NewRoutine subAccountId={subAccountId} />;
  return <RoutinePage key={routineId} subAccountId={subAccountId} id={routineId} />;
}

function BackLink({ subAccountId }: { subAccountId: string }) {
  const { t } = useApp();
  return (
    <Button size="sm" variant="ghost" asChild>
      <Link to="/s/$subAccountId/ai-agents" params={{ subAccountId }} search={{ type: 'routine' }}>
        <Icon icon={ArrowLeft} size="sm" className="rtl:-scale-x-100" />
        {t('module.ai-agents')}
      </Link>
    </Button>
  );
}

const draftOf = (r: Routine | null): GrantDraft => ({ tools: r?.grant.tools ?? [], cap: r?.grant.spendingCap?.amountMicros ?? null, expiresOn: '', sendLimit: r?.grant.sendLimit ?? 'inherit', approvals: r?.grant.approvals ?? 'at-once' });

function NewRoutine({ subAccountId }: { subAccountId: string }) {
  const { t, prefs } = useApp();
  const { zone } = useBusinessZone();
  const api = useApi();
  const navigate = useNavigate();
  const currency = useWalletCurrency();
  const [name, setName] = useState('');
  const [task, setTask] = useState('');
  const [schedule, setSchedule] = useState<Schedule | null>(null);
  const [grant, setGrant] = useState<GrantDraft>(draftOf(null));
  const [error, setError] = useState<ToolCallError | null>(null);
  const [busy, setBusy] = useState(false);
  const typed = useRef({ name, task, schedule });
  typed.current = { name, task, schedule };
  const create = async () => {
    setBusy(true);
    setError(null);
    try {
      const { data } = await api.change('routines.create', { name, task, ...(schedule ? { schedule } : {}), grant: grantInput(grant, currency, prefs.timeZone) });
      const now = typed.current;
      if (!sameValue(now, { name, task, schedule })) await api.change('routines.update', { id: data.id, name: now.name.trim() || name, task: now.task.trim() || task, ...(now.schedule ? { schedule: now.schedule } : {}) }).catch(() => undefined);
      api.cache.invalidate('routines.list');
      void navigate({ to: '/s/$subAccountId/ai-agents/routines/$routineId', params: { subAccountId, routineId: data.id } });
    } catch (caught) {
      setError(errorOf(caught));
    }
    setBusy(false);
  };
  const problem = (path: string) => error?.fieldMessage(path) ?? null;
  return (
    <div className="flex min-h-full flex-col" data-testid="new-routine">
      <PageHeader title={t('ai.list.createRoutine')} actions={<BackLink subAccountId={subAccountId} />} />
      <form
        className="flex max-w-180 flex-col gap-4 px-4 py-4 md:px-6"
        onSubmit={(e) => {
          e.preventDefault();
          void create();
        }}
      >
        <Refusal error={error} />
        <Card title={t('ai.routine.section.task')}>
          <div className="flex flex-col gap-3 p-3">
            <Field label={t('ai.list.name')} htmlFor="routine-name" error={problem('name')}>
              <Input id="routine-name" value={name} onChange={(e) => setName(e.target.value)} data-testid="routine-name" />
            </Field>
            <Field label={t('ai.routine.task')} htmlFor="routine-task" hint={t('ai.routine.taskHint')} error={problem('task')}>
              <Textarea id="routine-task" rows={5} value={task} onChange={(e) => setTask(e.target.value)} data-testid="routine-task" />
            </Field>
          </div>
        </Card>
        <Card title={t('ai.routine.section.schedule')}>
          <div className="p-3">
            <RepeatEditor optional idPrefix="routine" value={schedule} onChange={setSchedule} fallback={newRepeat(zone, today(zone))} error={problem('schedule')} />
          </div>
        </Card>
        <Card title={t('ai.routine.section.grant')}>
          <div className="flex flex-col gap-3 p-3">
            <p className="text-body text-text-muted">{t('ai.routine.grantDescription')}</p>
            <ToolPicker value={grant.tools} onChange={(tools) => setGrant({ ...grant, tools })} error={problem('grant.tools')} />
            <GrantFields draft={grant} onChange={setGrant} currency={currency} problem={problem} />
          </div>
        </Card>
        <div className="flex justify-end">
          <Button type="submit" variant="primary" disabled={busy || !name.trim() || !task.trim() || grant.tools.length === 0} data-testid="routine-create">
            {t('ai.routine.create')}
          </Button>
        </div>
      </form>
    </div>
  );
}

function RoutinePage({ subAccountId, id }: { subAccountId: string; id: string }) {
  const { t, format } = useApp();
  const act = useAct();
  const api = useApi();
  const navigate = useNavigate();
  const found = useToolQuery('routines.get', { id });
  const routine = found.data;
  if (!routine) {
    return (
      <div className="flex flex-col gap-3 p-4 md:p-6">
        <BackLink subAccountId={subAccountId} />
        {found.error ? <EmptyState icon={CalendarClock} title={found.error.code === 'not_found' ? t('ai.routine.notFound') : t('ai.readError')} description={found.error.message} /> : <Skeleton className="h-row w-full" />}
      </div>
    );
  }
  const store = (next: Routine) => api.cache.set(ReadCache.key('routines.get', { id }), { ...next, runs: routine.runs ?? [] });
  const change = (tool: 'routines.pause' | 'routines.resume', done: string) =>
    void act({ tool, input: { id }, done: () => done, refresh: ROUTINE_READS }).then((next) => {
      if (next) store(next);
    });
  return (
    <div className="flex min-h-full flex-col" data-testid="routine-page">
      <PageHeader
        title={
          <span className="flex min-w-0 items-center gap-2">
            <span className="truncate">{routine.name}</span>
            <Badge tone={routine.status === 'active' ? 'success' : 'warning'}>{t(`ai.routine.status.${routine.status}` as MessageKey)}</Badge>
          </span>
        }
        description={routine.nextRunAt ? t('ai.list.nextRun', { at: format.dateTime(new Date(routine.nextRunAt)) }) : t('ai.list.noNextRun')}
        actions={
          <>
            <span className="max-md:hidden">
              <BackLink subAccountId={subAccountId} />
            </span>
            <Button
              onClick={() =>
                void act({ tool: 'routines.run', input: { id }, done: (run) => t(`ai.routine.run.${run.status}` as MessageKey), refresh: ROUTINE_READS, undoable: false })
              }
              aria-label={t('ai.routine.runNow')}
              data-testid="run-now"
            >
              <Icon icon={Play} size="sm" />
              <span className="max-sm:sr-only">{t('ai.routine.runNow')}</span>
            </Button>
            {routine.status === 'active' ? (
              <Button onClick={() => change('routines.pause', t('ai.routine.paused', { name: routine.name }))} aria-label={t('ai.routine.pause')} data-testid="pause">
                <Icon icon={Pause} size="sm" />
                <span className="max-sm:sr-only">{t('ai.routine.pause')}</span>
              </Button>
            ) : (
              <Button onClick={() => change('routines.resume', t('ai.routine.resumed', { name: routine.name }))} aria-label={t('ai.routine.resume')} data-testid="resume">
                <Icon icon={Play} size="sm" />
                <span className="max-sm:sr-only">{t('ai.routine.resume')}</span>
              </Button>
            )}
            <Button
              variant="danger"
              size="icon"
              aria-label={t('ai.list.delete')}
              onClick={() =>
                void act({ tool: 'routines.delete', input: { id }, done: () => t('ai.list.deleted', { name: routine.name }), refresh: ROUTINE_READS }).then(
                  (gone) => gone && void navigate({ to: '/s/$subAccountId/ai-agents', params: { subAccountId }, search: { type: 'routine' }, ignoreBlocker: true }),
                )
              }
            >
              <Icon icon={Trash2} size="sm" />
            </Button>
          </>
        }
      />
      <div className="flex max-w-180 flex-col gap-4 px-4 py-4 md:px-6">
        {routine.pausedReason ? <Notice tone="warning" title={t('ai.routine.pausedBecause')} description={routine.pausedReason} /> : null}
        {routine.grant.status === 'ended' ? <Takeover routine={routine} onDone={store} /> : null}
        <TaskCard key={JSON.stringify([routine.name, routine.task, routine.schedule])} routine={routine} onSaved={store} />
        <GrantCard routine={routine} onSaved={store} />
        <StartsCard routine={routine} onSaved={store} />
        <RunsCard runs={routine.runs ?? []} />
        <RoutineMemory routineId={routine.id} />
      </div>
    </div>
  );
}

function Takeover({ routine, onDone }: { routine: Routine; onDone: (r: Routine) => void }) {
  const { t } = useApp();
  const act = useAct();
  return (
    <Notice
      tone="warning"
      title={t('ai.routine.takeover.title')}
      action={
        <Button
          size="sm"
          variant="primary"
          onClick={() => void act({ tool: 'routines.takeover', input: { id: routine.id }, done: () => t('ai.routine.takeover.done', { name: routine.name }), refresh: ROUTINE_READS }).then((r) => r && onDone(r))}
          data-testid="takeover"
        >
          {t('ai.routine.takeover.action')}
        </Button>
      }
    />
  );
}

function useRoutineSave(routine: Routine, onSaved: (r: Routine) => void) {
  const { t } = useApp();
  const act = useAct();
  const [error, setError] = useState<ToolCallError | null>(null);
  const [busy, setBusy] = useState(false);
  const save = async <N extends 'routines.update' | 'routines.triggers.set' | 'routines.webhook.rotate'>(tool: N, input: ToolInput<N>) => {
    setBusy(true);
    setError(null);
    const next = await act({
      tool,
      input,
      done: () => t('ai.routine.saved', { name: routine.name }),
      refresh: ROUTINE_READS,
      onError: (refused) => {
        setError(refused);
        return true;
      },
    });
    if (next) onSaved(next);
    setBusy(false);
    return next !== null;
  };
  return { error, busy, save, problem: (path: string) => error?.fieldMessage(path) ?? null };
}

function TaskCard({ routine, onSaved }: { routine: Routine; onSaved: (r: Routine) => void }) {
  const { t } = useApp();
  const { zone } = useBusinessZone();
  const { error, busy, save, problem } = useRoutineSave(routine, onSaved);
  const [name, setName] = useState(routine.name);
  const [task, setTask] = useState(routine.task);
  const [schedule, setSchedule] = useState<Schedule | null>(routine.schedule);
  const dirty = name !== routine.name || task !== routine.task || JSON.stringify(schedule) !== JSON.stringify(routine.schedule);
  const guard = useLeaveGuard(() => dirty);
  return (
    <Card title={t('ai.routine.section.task')} data-testid="routine-task-card">
      {guard.question}
      <div className="flex flex-col gap-3 p-3">
        <Refusal error={error} />
        <Field label={t('ai.list.name')} htmlFor="routine-name" error={problem('name')}>
          <Input id="routine-name" value={name} onChange={(e) => setName(e.target.value)} />
        </Field>
        <Field label={t('ai.routine.task')} htmlFor="routine-task" hint={t('ai.routine.taskHint')} error={problem('task')}>
          <Textarea id="routine-task" rows={5} value={task} onChange={(e) => setTask(e.target.value)} />
        </Field>
        <RepeatEditor optional idPrefix="routine" value={schedule} onChange={setSchedule} fallback={newRepeat(zone, today(zone))} error={problem('schedule')} />
      </div>
      <SaveBar
        dirty={dirty}
        busy={busy}
        onSave={() => void save('routines.update', { id: routine.id, name, task, schedule })}
        onDiscard={() => {
          setName(routine.name);
          setTask(routine.task);
          setSchedule(routine.schedule);
        }}
        testId="routine-task"
      />
    </Card>
  );
}

function GrantCard({ routine, onSaved }: { routine: Routine; onSaved: (r: Routine) => void }) {
  const { t, format, prefs } = useApp();
  const currency = routine.grant.spendingCap?.currency ?? routine.grant.spent.currency;
  const { error, busy, save, problem } = useRoutineSave(routine, onSaved);
  const [editing, setEditing] = useState(false);
  const [draft, setDraft] = useState<GrantDraft>(draftOf(routine));
  const grant = routine.grant;
  const atCap = grant.spendingCap !== null && grant.spent.amountMicros >= grant.spendingCap.amountMicros;
  return (
    <Card
      title={t('ai.routine.section.grant')}
      data-testid="routine-grant"
      actions={
        editing ? null : (
          <Button
            size="sm"
            variant="ghost"
            onClick={() => {
              setDraft(draftOf(routine));
              setEditing(true);
            }}
            data-testid="new-grant"
          >
            {t('ai.grant.give')}
          </Button>
        )
      }
    >
      <div className="flex flex-col gap-3 p-3">
        <Refusal error={error} />
        <dl className="grid grid-cols-2 gap-3 sm:grid-cols-4">
          <div className="flex flex-col gap-0.5">
            <dt className="text-small text-text-muted">{t('ai.list.status')}</dt>
            <dd>
              <GrantStatusBadge status={grant.status} />
            </dd>
          </div>
          <div className="col-span-2 flex flex-col gap-0.5">
            <dt className="text-small text-text-muted">{t('ai.grant.spent')}</dt>
            <dd className="flex flex-wrap items-center gap-1.5" data-testid="grant-spent">
              <SpentLine spent={grant.spent} cap={grant.spendingCap} />
            </dd>
          </div>
          <div className="flex flex-col gap-0.5">
            <dt className="text-small text-text-muted">{t('ai.grant.expires')}</dt>
            <dd>
              <Mono className="text-mono-meta">{grant.expiresAt ? format.date(new Date(grant.expiresAt)) : t('ai.grant.never')}</Mono>
            </dd>
          </div>
          <div className="flex flex-col gap-0.5">
            <dt className="text-small text-text-muted">{t('ai.grant.sendLimit')}</dt>
            <dd className="text-body text-text">{t(`ai.grant.sendLimit.${grant.sendLimit}` as MessageKey)}</dd>
          </div>
          <div className="flex flex-col gap-0.5">
            <dt className="text-small text-text-muted">{t('assistants.approvals')}</dt>
            <dd className="text-body text-text">{t(grant.approvals === 'ask' ? 'assistant.mode.ask' : 'assistant.mode.auto')}</dd>
          </div>
          <div className="col-span-2 flex flex-col gap-0.5 sm:col-span-3">
            <dt className="text-small text-text-muted">{t('ai.grant.sponsor')}</dt>
            <dd className="text-body text-text">
              <PersonName userId={routine.sponsorId} />
            </dd>
          </div>
        </dl>
        <p className="text-small text-text-muted">{t('ai.routine.capRule')}</p>
        {atCap ? <Notice tone="warning" title={t('ai.routine.atCapTitle')} description={t('ai.routine.atCapDescription')} /> : null}
        {!editing ? (
          <Field label={t('ai.grant.tools')}>
            <ul className="flex flex-wrap gap-1.5">
              {grant.tools.map((tool) => (
                <li key={tool}>
                  <Chip>{toolWords(tool, t)}</Chip>
                </li>
              ))}
            </ul>
          </Field>
        ) : (
          <>
            <Notice tone="info" title={t('ai.grant.newGrantNote')} />
            <ToolPicker value={draft.tools} onChange={(tools) => setDraft({ ...draft, tools })} error={problem('grant.tools')} />
            <GrantFields draft={draft} onChange={setDraft} currency={currency} problem={problem} />
            <div className="flex justify-end gap-2">
              <Button variant="ghost" onClick={() => setEditing(false)}>
                {t('records.cancel')}
              </Button>
              <Button variant="primary" disabled={busy || draft.tools.length === 0} onClick={() => void save('routines.update', { id: routine.id, grant: grantInput(draft, currency, prefs.timeZone) }).then((ok) => ok && setEditing(false))} data-testid="save-grant">
                {t('ai.grant.giveSubmit')}
              </Button>
            </div>
          </>
        )}
      </div>
    </Card>
  );
}

function StartsCard({ routine, onSaved }: { routine: Routine; onSaved: (r: Routine) => void }) {
  const { t } = useApp();
  const toast = useToast();
  const { error, busy, save } = useRoutineSave(routine, onSaved);
  const tags = routine.triggers.flatMap((tr) => (tr.kind === 'tag-added' ? [tr.tag] : []));
  const webhook = routine.triggers.some((tr) => tr.kind === 'webhook');
  const [tag, setTag] = useState('');
  const setTriggers = (triggers: Trigger[]) => void save('routines.triggers.set', { id: routine.id, triggers });
  const withTags = (next: string[]): Trigger[] => [...next.map((x) => ({ kind: 'tag-added' as const, tag: x })), ...(webhook ? [{ kind: 'webhook' as const }] : [])];
  const copy = (text: string) => void navigator.clipboard.writeText(text).then(() => toast({ message: t('ai.copied') }));
  return (
    <Card title={t('ai.routine.section.starts')} data-testid="routine-starts">
      <div className="flex flex-col gap-3 p-3">
        <Refusal error={error} />
        <Field label={t('ai.routine.tagTrigger')}>
          <ul className="flex flex-wrap gap-1.5">
            {tags.map((x) => (
              <li key={x}>
                <Badge>
                  {x}
                  <button type="button" className="ms-1 text-text-muted hover:text-text" aria-label={t('ai.remove')} onClick={() => setTriggers(withTags(tags.filter((y) => y !== x)))}>
                    ×
                  </button>
                </Badge>
              </li>
            ))}
          </ul>
          <form
            className="flex gap-2"
            onSubmit={(e) => {
              e.preventDefault();
              if (tag.trim()) {
                setTriggers(withTags([...tags, tag.trim()]));
                setTag('');
              }
            }}
          >
            <Input aria-label={t('ai.routine.tagName')} placeholder={t('ai.routine.tagName')} value={tag} onChange={(e) => setTag(e.target.value)} className="sm:w-64" />
            <Button type="submit" disabled={!tag.trim() || busy}>
              {t('ai.routine.addTag')}
            </Button>
          </form>
        </Field>
        <label className="flex items-center gap-2 text-body text-text">
          <Switch checked={webhook} disabled={busy} onCheckedChange={(on) => setTriggers([...tags.map((x) => ({ kind: 'tag-added' as const, tag: x })), ...(on ? [{ kind: 'webhook' as const }] : [])])} data-testid="webhook-switch" />
          {t('ai.routine.webhook')}
        </label>
        {routine.webhook && webhook ? (
          <div className="flex flex-col gap-2 rounded-md border border-border p-2.5">
            <Field label={t('ai.routine.webhookUrl')}>
              <span className="flex items-center gap-1">
                <Mono className="min-w-0 flex-1 truncate text-mono-meta">{routine.webhook.url}</Mono>
                <Button size="icon-sm" variant="ghost" aria-label={t('ai.copy')} onClick={() => copy(routine.webhook?.url ?? '')}>
                  <Icon icon={Copy} size="sm" />
                </Button>
              </span>
            </Field>
            <Field label={t('ai.routine.webhookSecret')} hint={t('ai.routine.webhookSecretHint')}>
              <span className="flex items-center gap-1">
                <Mono className="min-w-0 flex-1 truncate text-mono-meta">{routine.webhook.secret}</Mono>
                <Button size="icon-sm" variant="ghost" aria-label={t('ai.copy')} onClick={() => copy(routine.webhook?.secret ?? '')}>
                  <Icon icon={Copy} size="sm" />
                </Button>
                <Button size="sm" variant="ghost" disabled={busy} onClick={() => void save('routines.webhook.rotate', { id: routine.id })}>
                  <Icon icon={RefreshCw} size="sm" />
                  {t('ai.routine.rotate')}
                </Button>
              </span>
            </Field>
          </div>
        ) : null}
      </div>
    </Card>
  );
}

const RUN_TONE = { running: 'accent', done: 'success', refused: 'danger', stopped: 'warning', failed: 'danger', waiting: 'warning' } as const;

type RunCall = RoutineRun['toolCalls'][number];

function stepNow(run: RoutineRun, call: RunCall): 'done' | 'approved' | 'waiting' | 'notDone' {
  if (call.ok) return call.approvalId ? 'approved' : 'done';
  return run.status === 'waiting' && call.approvalId && !call.reason && run.toolCalls.at(-1) === call ? 'waiting' : 'notDone';
}

const STEP_TONE = { done: 'neutral', approved: 'neutral', waiting: 'warning', notDone: 'danger' } as const;

function RunStep({ run, call }: { run: RoutineRun; call: RunCall }) {
  const { t } = useApp();
  const now = stepNow(run, call);
  return (
    <li className={call.reason ? 'flex w-full flex-wrap items-center gap-x-2 gap-y-1' : undefined} data-testid="routine-run-step" data-state={now}>
      <Badge tone={STEP_TONE[now]}>
        {toolWords(call.tool, t)}
        {now === 'done' ? '' : ` · ${t(`ai.routine.step.${now}`)}`}
      </Badge>
      {call.reason ? <span className="text-small text-text-secondary wrap-anywhere">{call.reason}</span> : null}
    </li>
  );
}

function RunsCard({ runs }: { runs: RoutineRun[] }) {
  const { t, format } = useApp();
  const money = useMoney();
  return (
    <Card title={t('ai.routine.section.runs')} data-testid="routine-runs">
      {runs.length === 0 ? <p className="p-3 text-body text-text-muted">{t('ai.routine.noRuns')}</p> : null}
      <ul className="flex flex-col divide-y divide-border">
        {runs.map((run) => (
          <li key={run.id} className="flex flex-col gap-1 px-3 py-2.5" data-testid="routine-run">
            <div className="flex flex-wrap items-center gap-2">
              <Badge tone={RUN_TONE[run.status]}>{t(`ai.routine.runStatus.${run.status}` as MessageKey)}</Badge>
              <span className="text-small text-text-secondary">{t(`ai.routine.cause.${run.cause.kind}` as MessageKey)}</span>
              <Mono className="ms-auto text-mono-meta text-text-muted">{format.dateTime(new Date(run.startedAt))}</Mono>
              {run.cost ? <Mono className="text-mono-meta text-text-secondary">{money(run.cost)}</Mono> : null}
            </div>
            {run.summary ? <MarkdownText text={run.summary} className="text-body text-text" /> : null}
            {run.reason ? <p className={run.status === 'waiting' ? 'text-small text-text-secondary' : 'text-small text-danger'}>{run.reason}</p> : null}
            {run.toolCalls.length ? (
              <ul className="flex flex-wrap gap-1.5">
                {run.toolCalls.map((call, i) => (
                  <RunStep key={i} run={run} call={call} />
                ))}
              </ul>
            ) : null}
          </li>
        ))}
      </ul>
    </Card>
  );
}

function RoutineMemory({ routineId }: { routineId: string }) {
  const { t } = useApp();
  const act = useAct();
  const memory = useToolQuery('assistant.memory.list', { routineId });
  return (
    <Card
      title={t('ai.routine.section.memory')}
      data-testid="routine-memory"
    >
      <div className="flex flex-col gap-2 p-3">
        {memory.data && memory.data.items.length === 0 ? <p className="text-body text-text-muted">{t('ai.routine.memoryNone')}</p> : null}
        <ul className="flex flex-col divide-y divide-border">
          {(memory.data?.items ?? []).map((item) => (
            <li key={item.id} className="flex items-start gap-2 py-1.5">
              <span className="min-w-0 flex-1 text-body text-text">{item.text}</span>
              <Button size="icon-sm" variant="ghost" aria-label={t('ai.assistant.memory.forget')} onClick={() => void act({ tool: 'assistant.memory.delete', input: { id: item.id }, done: () => t('ai.assistant.memory.forgotten'), refresh: ['assistant.memory.list'] })}>
                <Icon icon={Trash2} size="sm" />
              </Button>
            </li>
          ))}
        </ul>
      </div>
    </Card>
  );
}
