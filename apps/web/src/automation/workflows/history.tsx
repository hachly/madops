// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { addDays } from '@mados/shared/local-time';
import { dayRange, today } from '../../i18n/format.ts';
import {
  Badge,
  Button,
  Checkbox,
  Dialog,
  DialogContent,
  EmptyState,
  Icon,
  Label,
  Menu,
  MenuContent,
  MenuItem,
  MenuTrigger,
  Mono,
  Notice,
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
  Sheet,
  SheetContent,
  Skeleton,
  Table,
  TableBody,
  TableCell,
  TableHead,
  TableHeader,
  TableRow,
} from '@mados/ui';
import { CalendarClock, Download, GitBranch, History, ListTree, MoreVertical, Pause, Play, RefreshCw, RotateCcw, SearchX, UserPlus, X, type LucideIcon } from 'lucide-react';
import { useState, type ReactNode } from 'react';
import { useApi, useToolQuery } from '../../api/api-context.tsx';
import { type ToolCallError, errorOf } from '../../api/tools.ts';
import type { ToolOutput } from '../../api/tools.generated.ts';
import { useApp } from '../../app-context.tsx';
import type { MessageKey, Translate } from '../../i18n/translator.ts';
import { saveBlob } from '../../money/common.tsx';
import { contactKind } from '../../records/kinds.ts';
import { useAct } from '../../shared/act.tsx';
import { useContactPage, useShownContact, type ListedContact } from '../../shared/contact-page.ts';
import { mayShow, useMay } from '../../shared/may.tsx';
import { PersonName } from '../../shared/people.tsx';
import { ApprovalButtons } from '../../shared/workflow-approval.tsx';
import { RecordPicker } from '../../shared/record-picker.tsx';
import { useToast, type ToastMessage } from '../../shell/toasts.tsx';
import { usePagedList } from '../../shared/pages.tsx';
import { DateRange } from './list-parts.tsx';
import { kindWords } from './steps.ts';
import { useTriggerTitle } from './names.ts';
import { branchWords } from './summaries.ts';
import { useTriggerKinds } from './trigger-kinds.ts';
import type { Definition, Inside, LogEntry, Outcome, Trigger, TriggerKind, Workflow } from './types.ts';
import { useConfirm, type Question } from './confirm.tsx';
import { ReadNotice } from '../../settings/access.tsx';
import { factWords } from './merge-values.tsx';
import { fieldWords, linesOf, LineValue, outputWords, PrintedLines, ValueLines, type ValueLine } from './value-lines.tsx';

const OUTCOME_TONE: Record<Outcome, 'neutral' | 'accent' | 'danger' | 'warning' | 'success'> = {
  started: 'accent',
  done: 'success',
  skipped: 'warning',
  waiting: 'accent',
  branched: 'neutral',
  stopped: 'danger',
  failed: 'danger',
  'switched-off': 'neutral',
  ended: 'neutral',
  paused: 'warning',
  resumed: 'success',
  appointment: 'neutral',
  date: 'neutral',
  'new-version': 'neutral',
};

const RUN_LINES: Partial<Record<Outcome, LucideIcon>> = { paused: Pause, resumed: Play, appointment: CalendarClock, date: CalendarClock, 'new-version': GitBranch };

export function OutcomeBadge({ outcome }: { outcome: Outcome | 'not-run' }) {
  const { t } = useApp();
  return <Badge tone={outcome === 'not-run' ? 'neutral' : OUTCOME_TONE[outcome]}>{t(`automation.outcome.${outcome}` as MessageKey)}</Badge>;
}

export function ContactName({ id }: { id: string }) {
  const contact = useShownContact(id);
  return <ContactLabel row={contact.data} loading={contact.loading} />;
}

function ContactLabel({ row, loading }: { row: ListedContact | undefined; loading: boolean }) {
  const { t } = useApp();
  if (loading) return <Skeleton className="h-4 w-24" />;
  if (!row) return <span className="text-text-muted">{t('automation.history.someone')}</span>;
  return <span>{contactKind.name(row) || t('shared.record.unnamed')}</span>;
}

function RunName({ run, contact }: { run: { record: { kind: string; id: string } | null; recordName: string | null }; contact: (id: string) => ReactNode }) {
  const { t } = useApp();
  if (!run.record) return t('automation.history.someone');
  return run.record.kind === 'contact' ? contact(run.record.id) : (run.recordName ?? t('shared.record.unnamed'));
}

function stepName(definition: Definition, stepId: string | null, t: (key: MessageKey) => string): string {
  if (stepId === null) return t('automation.canvas.trigger');
  const step = definition.steps.find((s) => s.id === stepId);
  return step ? step.name || t(kindWords(step)) : t('automation.step.other');
}

function useRanDefinition(workflowId: string, version: number | null, definition: Definition): Definition {
  return useToolQuery('workflows.versions.get', version === null ? null : { workflowId, number: version }).data?.definition ?? definition;
}

function RanStepName({ workflowId, version, stepId, definition }: { workflowId: string; version: number; stepId: string | null; definition: Definition }) {
  const { t } = useApp();
  return <>{stepName(useRanDefinition(workflowId, version, definition), stepId, t)}</>;
}

function useStartedWords(ran: Definition, triggerId: string | null, kinds: readonly TriggerKind[]): string | null {
  const { t } = useApp();
  const trigger = ran.triggers.find((tr) => tr.id === triggerId);
  const title = useTriggerTitle(trigger, kinds);
  return trigger ? t('automation.history.startedByTrigger', { trigger: title }) : null;
}

function reasonWords(entry: LogEntry, started: string | null): string | null {
  return (entry.stepId === null && entry.outcome === 'started' && started) || (entry.reason ?? null);
}

function RanReason({ workflowId, entry, definition }: { workflowId: string; entry: ToolOutput<'workflows.logs.list'>['entries'][number]; definition: Definition }) {
  const ran = useRanDefinition(workflowId, entry.version, definition);
  const kinds = useTriggerKinds(entry.stepId === null ? ran.triggers.map((tr) => tr.kind) : null);
  const reason = reasonWords(entry, useStartedWords(ran, entry.triggerId, kinds));
  return reason ? <span className="text-caption text-text-secondary">{reason}</span> : null;
}

const STATUS_TONE = { active: 'accent', finished: 'success', ended: 'neutral' } as const;

function RunBadge({ run }: { run: Pick<EnrollmentRow, 'status' | 'failed'> }) {
  const { t } = useApp();
  return (
    <span className="flex flex-wrap gap-1">
      {run.failed && run.status !== 'active' ? null : <Badge tone={STATUS_TONE[run.status]}>{t(`automation.enrollment.${run.status}` as MessageKey)}</Badge>}
      {run.failed ? <OutcomeBadge outcome="failed" /> : null}
    </span>
  );
}

const ENROLLMENT_TOOLS = ['workflows.enrol', 'workflows.enrollments.remove', 'workflows.enrollments.retry', 'workflows.enrollments.move'] as const;

interface Movable {
  id: string;
  workflowId: string;
  version: number;
  currentStepId: string | null;
}

function MoveToStepDialog({ enrollment, onClose }: { enrollment: Movable | null; onClose: () => void }) {
  const { t } = useApp();
  const act = useAct();
  const version = useToolQuery('workflows.versions.get', enrollment ? { workflowId: enrollment.workflowId, number: enrollment.version } : null);
  const [stepId, setStepId] = useState('');
  const [error, setError] = useState<ToolCallError | null>(null);
  const [busy, setBusy] = useState(false);
  const [seen, setSeen] = useState(enrollment?.id ?? null);
  if ((enrollment?.id ?? null) !== seen) {
    setSeen(enrollment?.id ?? null);
    setStepId('');
    setError(null);
  }
  const steps = (version.data?.definition.steps ?? []).filter((s) => s.id !== enrollment?.currentStepId);
  const move = async () => {
    if (!enrollment || !stepId) return;
    setBusy(true);
    setError(null);
    const done = await act({
      tool: 'workflows.enrollments.move',
      input: { id: enrollment.id, stepId },
      done: () => t('automation.history.movedTo', { step: version.data ? stepName(version.data.definition, stepId, t) : '' }),
      refresh: ['workflows.enrollments.list', 'workflows.enrollments.get', 'workflows.logs.list'],
      onError: (refused) => {
        setError(refused);
        return true;
      },
    });
    setBusy(false);
    if (done) onClose();
  };
  return (
    <Dialog open={enrollment !== null} onOpenChange={(next) => (next ? null : onClose())}>
      <DialogContent title={t('automation.history.moveTitle')} closeLabel={t('shell.close')} data-testid="move-step-dialog">
        <form
          className="flex flex-col gap-4"
          onSubmit={(e) => {
            e.preventDefault();
            void move();
          }}
        >
          {error ? <Notice tone="danger" title={t('automation.history.moveRefused')} description={error.message} /> : null}
          {version.error ? <ReadNotice title={t('automation.history.readError')} error={version.error} /> : null}
          {version.loading ? <Skeleton className="h-control w-full" /> : null}
          {version.data ? (
            <div className="flex flex-col gap-1.5">
              <Label htmlFor="move-step">{t('automation.history.moveStep')}</Label>
              <Select value={stepId} onValueChange={setStepId}>
                <SelectTrigger id="move-step" data-testid="move-step-select">
                  <SelectValue placeholder={t('automation.history.movePick')} />
                </SelectTrigger>
                <SelectContent>
                  {steps.map((s) => (
                    <SelectItem key={s.id} value={s.id}>
                      {s.name || t(kindWords(s))}
                    </SelectItem>
                  ))}
                </SelectContent>
              </Select>
            </div>
          ) : null}
          <div className="flex justify-end gap-2">
            <Button variant="secondary" onClick={onClose}>
              {t('records.cancel')}
            </Button>
            <Button type="submit" variant="primary" disabled={!stepId || busy} data-testid="move-step-submit">
              {t('automation.history.move')}
            </Button>
          </div>
        </form>
      </DialogContent>
    </Dialog>
  );
}
const LOG_TOOLS = ['workflows.logs.export'] as const;

function LinesGroup({ title, lines }: { title: string; lines: readonly ValueLine[] }) {
  return (
    <section className="flex flex-col gap-1">
      <h4 className="text-caption-medium text-text">{title}</h4>
      <ValueLines lines={lines} />
    </section>
  );
}

function LogRow({ entry, workflowId, definition: now, started }: { entry: LogEntry; workflowId: string; definition: Definition; started: string | null }) {
  const { t, format } = useApp();
  const definition = useRanDefinition(workflowId, entry.version ?? null, now);
  const runIcon = RUN_LINES[entry.outcome];
  if (runIcon) {
    return (
      <li className="flex items-center gap-2 border-b border-border py-2 text-body text-text-secondary last:border-b-0" data-testid="log-pause" data-outcome={entry.outcome}>
        <Icon icon={runIcon} size="sm" />
        <span className="min-w-0 flex-1">{entry.reason ?? t(`automation.outcome.${entry.outcome}` as MessageKey)}</span>
      </li>
    );
  }
  const step = definition.steps.find((s) => s.id === entry.stepId);
  const read =
    entry.stepId === null
      ? linesOf(entry.input, (path) => factWords(path.at(-1) ?? '', t), t, format).filter((line) => !/^(kind|actor)\b/.test(line.path))
      : linesOf(entry.input, fieldWords(step?.kind ?? '', t), t, format);
  const gave = linesOf(entry.output, outputWords(step, t), t, format);
  const printed = entry.printed ?? [];
  const reason = reasonWords(entry, started);
  return (
    <li className="flex flex-col gap-1 border-b border-border py-2 last:border-b-0" data-testid="log-entry" data-outcome={entry.outcome}>
      <div className="flex items-center gap-2">
        <span className="min-w-0 flex-1 truncate text-body-medium text-text">{stepName(definition, entry.stepId, t)}</span>
        <OutcomeBadge outcome={entry.outcome} />
      </div>
      <div className="flex items-center gap-2 text-caption text-text-muted">
        <Mono className="text-mono-meta">{format.dateTime(new Date(entry.at))}</Mono>
        {entry.branch ? <span>{t('automation.history.branch', { branch: branchWords(step, entry.branch, t) })}</span> : null}
      </div>
      {reason ? <p className="text-body text-text-secondary">{reason}</p> : null}
      {read.length + gave.length + printed.length > 0 ? (
        <details>
          <summary className="cursor-pointer text-caption text-text-secondary">{t('automation.history.details')}</summary>
          <div className="mt-1 flex max-h-80 flex-col gap-2 overflow-auto rounded-md bg-surface-subtle p-2">
            {read.length > 0 ? <LinesGroup title={t('automation.history.read')} lines={read} /> : null}
            {gave.length > 0 ? <LinesGroup title={t('automation.history.gave')} lines={gave} /> : null}
            {printed.length > 0 ? <PrintedLines printed={printed} /> : null}
          </div>
        </details>
      ) : null}
    </li>
  );
}

const removeQuestion = (t: Translate, count: number): Question => ({
  title: t('automation.confirm.remove.title', { count }),
  confirm: t('automation.history.remove'),
});

function RunApproval({ enrollmentId }: { enrollmentId: string }) {
  const request = useToolQuery('workflows.approvals.list', { enrollmentId, status: 'waiting' }).data?.requests[0];
  if (!request) return null;
  return (
    <div className="flex flex-col gap-2">
      <p className="text-body-medium text-text wrap-anywhere" data-testid="run-approval-subject">
        {request.subject}
      </p>
      <ApprovalButtons key={request.id} id={request.id} seen={request.seen} subAccountId={request.subAccountId} withComment />
    </div>
  );
}

export function EnrollmentSheet({ id, definition, onClose }: { id: string | null; definition: Definition; onClose: () => void }) {
  const { t, format } = useApp();
  const api = useApi();
  const toast = useToast();
  const detail = useToolQuery('workflows.enrollments.get', id ? { id } : null);
  const { may, probe } = useMay(ENROLLMENT_TOOLS);
  const [moving, setMoving] = useState<Movable | null>(null);
  const confirm = useConfirm();
  const act = async (tool: 'workflows.enrollments.remove' | 'workflows.enrollments.retry') => {
    if (!id) return;
    if (tool === 'workflows.enrollments.remove' && !(await confirm.ask(removeQuestion(t, 1)))) return;
    try {
      const { results } = await api.call(tool, { ids: [id] });
      const failed = results.find((r) => !r.ok);
      toast(failed?.error ? { message: failed.error.message, tone: 'danger' } : { message: t(tool === 'workflows.enrollments.remove' ? 'automation.history.removed' : 'automation.history.retried') });
      api.cache.invalidate('workflows.enrollments.get', 'workflows.enrollments.list', 'workflows.logs.list');
    } catch (caught) {
      toast({ message: errorOf(caught).message, tone: 'danger' });
    }
  };
  const e = detail.data;
  const entered = e?.log[0]?.version ?? e?.version ?? null;
  const ran = useRanDefinition(e?.workflowId ?? '', e?.version ?? null, definition);
  const first = useRanDefinition(e?.workflowId ?? '', entered, definition);
  const kinds = useTriggerKinds(first.triggers.map((tr) => tr.kind));
  const started = useStartedWords(first, e?.startedBy.triggerId ?? null, kinds);
  return (
    <Sheet open={id !== null} onOpenChange={(open) => (open ? null : onClose())}>
      <SheetContent title={t('automation.history.enrollment')} closeLabel={t('shell.close')} className="w-160 overflow-y-auto" data-testid="enrollment-sheet">
        {probe}
        {detail.error ? <ReadNotice title={t('automation.history.readError')} error={detail.error} /> : null}
        {detail.loading ? <Skeleton className="h-24 w-full" /> : null}
        {e ? (
          <div className="flex flex-col gap-3">
            <div className="flex items-center gap-2">
              <span className="text-heading text-text"><RunName run={e} contact={(id) => <ContactName id={id} />} /></span>
              <RunBadge run={e} />
              {e.test ? <Badge>{t('automation.history.test')}</Badge> : null}
            </div>
            <p className="text-body text-text-secondary">
              {t('automation.history.started', { when: format.dateTime(new Date(e.startedAt)), version: entered ?? e.version, by: t(`automation.startedBy.${e.startedBy.kind}` as MessageKey) })}
            </p>
            {e.waitingOn ? <Notice tone={e.waitingOn.kind === 'problem' ? 'warning' : 'info'} title={t(`automation.waiting.${e.waitingOn.kind}` as MessageKey)} description={e.waitingOn.reason} /> : null}
            {e.waitingOn?.kind === 'approval' ? <RunApproval enrollmentId={e.id} /> : null}
            {e.endReason ? <p className="text-body text-text-secondary">{t('automation.history.endReason', { reason: e.endReason })}</p> : null}
            {e.nextRunAt ? <p className="text-body text-text-secondary">{t('automation.history.nextRunAt', { when: format.dateTime(new Date(e.nextRunAt)) })}</p> : null}
            <div className="flex gap-2">
              {e.status === 'active' && mayShow(may, 'workflows.enrollments.move') ? (
                <Button size="sm" onClick={() => setMoving(e)} data-testid="enrollment-move">
                  {t('automation.history.moveToStep')}
                </Button>
              ) : null}
              {e.status === 'active' && mayShow(may, 'workflows.enrollments.remove') ? (
                <Button size="sm" variant="danger" onClick={() => void act('workflows.enrollments.remove')} data-testid="enrollment-remove">
                  {t('automation.history.remove')}
                </Button>
              ) : null}
              {e.waitingOn?.kind === 'problem' && mayShow(may, 'workflows.enrollments.retry') ? (
                <Button size="sm" onClick={() => void act('workflows.enrollments.retry')}>
                  <Icon icon={RotateCcw} size="sm" />
                  {t('automation.history.retry')}
                </Button>
              ) : null}
            </div>
            <ol className="flex flex-col" aria-label={t('automation.history.log')} data-testid="enrollment-log">
              {e.log.map((entry, i) => (
                <LogRow key={`${entry.at}-${i}`} entry={entry} workflowId={e.workflowId} definition={ran} started={i === 0 ? started : null} />
              ))}
            </ol>
          </div>
        ) : null}
        <MoveToStepDialog enrollment={moving} onClose={() => setMoving(null)} />
        {confirm.dialog}
      </SheetContent>
    </Sheet>
  );
}

type EnrollmentRow = ToolOutput<'workflows.enrollments.list'>['enrollments'][number];

function EnrollmentReason({ e, definition, kinds }: { e: EnrollmentRow; definition: Definition; kinds: readonly TriggerKind[] }) {
  const { t } = useApp();
  const by = e.startedBy;
  const trigger = by.kind === 'trigger' && by.triggerId ? definition.triggers.find((tr) => tr.id === by.triggerId) : undefined;
  const title = useTriggerTitle(trigger, kinds);
  if (by.kind === 'trigger') return <span>{trigger ? t('automation.history.reasonTrigger', { trigger: title }) : t('automation.history.reasonAnyTrigger')}</span>;
  if (by.kind === 'user' && by.principal?.kind === 'user') {
    return (
      <span>
        {t('automation.history.reasonPerson')} <PersonName userId={by.principal.id} />
      </span>
    );
  }
  if (by.kind === 'test') return <span>{t('automation.history.test')}</span>;
  return <span>{t('automation.history.reasonBy', { by: t(`automation.startedBy.${by.kind}` as MessageKey) })}</span>;
}

const HISTORY_PAGE = 50;

export function EnrollmentsTab({ workflow, definition, step = null, behind = false, onClearStep }: { workflow: Workflow; definition: Definition; step?: string | null; behind?: boolean; onClearStep?: () => void }) {
  const { t, format, prefs } = useApp();
  const api = useApi();
  const toast = useToast();
  const [status, setStatus] = useState<'all' | 'active' | 'behind' | 'finished' | 'ended'>(behind ? 'behind' : 'all');
  const [from, setFrom] = useState('');
  const [to, setTo] = useState('');
  const [recordId, setRecordId] = useState<string | null>(null);
  const filters = {
    workflowId: workflow.id,
    limit: HISTORY_PAGE,
    ...(status === 'all' ? {} : status === 'behind' ? { status: ['active' as const], behind: true } : { status: [status] }),
    ...(step ? { stepId: step } : {}),
    ...(recordId ? { recordId } : {}),
    ...dayRange({ from, to }, prefs.timeZone),
  };
  const list = usePagedList('workflows.enrollments.list', filters, 'history-pager');
  const triggerKinds = useTriggerKinds(definition.triggers.map((tr) => tr.kind));
  const [open, setOpen] = useState<string | null>(null);
  const [contactId, setContactId] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [adding, setAdding] = useState(false);
  const [moving, setMoving] = useState<Movable | null>(null);
  const [picked, setPicked] = useState<string[]>([]);
  const { may, probe } = useMay(ENROLLMENT_TOOLS);

  const enrol = async () => {
    if (!contactId) return;
    setBusy(true);
    try {
      const out = await api.call('workflows.enrol', { workflowId: workflow.id, recordIds: [contactId] });
      toast(out.enrolled.length ? { message: t('automation.history.enrolled') } : { message: out.skipped[0]?.reason ?? t('automation.history.notEnrolled'), tone: 'danger' });
      setContactId(null);
      setAdding(false);
      api.cache.invalidate('workflows.enrollments.list', 'workflows.logs.list', 'workflows.get');
    } catch (caught) {
      toast({ message: errorOf(caught).message, tone: 'danger' });
    } finally {
      setBusy(false);
    }
  };

  const confirm = useConfirm();
  const act = async (ids: string[], tool: 'workflows.enrollments.remove' | 'workflows.enrollments.retry') => {
    if (tool === 'workflows.enrollments.remove' && !(await confirm.ask(removeQuestion(t, ids.length)))) return;
    try {
      const { results } = await api.call(tool, { ids });
      const failed = results.find((r) => !r.ok);
      toast(failed?.error ? { message: failed.error.message, tone: 'danger' } : { message: t(tool === 'workflows.enrollments.remove' ? 'automation.history.removed' : 'automation.history.retried') });
      setPicked([]);
      api.cache.invalidate('workflows.enrollments.get', 'workflows.enrollments.list', 'workflows.logs.list');
    } catch (caught) {
      toast({ message: errorOf(caught).message, tone: 'danger' });
    }
  };

  const rows = list.data?.enrollments ?? [];
  const removable = mayShow(may, 'workflows.enrollments.remove') ? rows.filter((e) => e.status === 'active').map((e) => e.id) : [];
  const chosen = removable.filter((id) => picked.includes(id));
  const contacts = useContactPage(rows.flatMap(e => e.record?.kind === 'contact' ? [e.record.id] : []));
  const filtered = status !== 'all' || recordId !== null || from !== '' || to !== '';
  const none = <span className="text-text-muted">{t('automation.history.none')}</span>;
  return (
    <div className="flex flex-col gap-4 p-6" data-testid="enrollments-tab">
      {probe}
      <div className="flex flex-wrap items-center gap-2" role="group" aria-label={t('automation.history.filter')} data-testid="history-filters">
        <DateRange from={from} to={to} onFrom={setFrom} onTo={setTo} label={t('automation.history.dates')} testId="history-dates" />
        <Select value={status} onValueChange={(v) => setStatus(v as typeof status)}>
          <SelectTrigger className="w-40" aria-label={t('automation.history.status')} data-testid="history-status">
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            {(['all', 'active', 'behind', 'finished', 'ended'] as const).map((s) => (
              <SelectItem key={s} value={s}>
                {s === 'all' ? t('automation.history.allStatuses') : t(`automation.enrollment.${s}` as MessageKey)}
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
        <div className="w-64" data-testid="history-contact">
          <RecordPicker kind={contactKind} value={recordId} onChange={(id) => setRecordId(id)} label={t('automation.history.searchContact')} placeholder={t('automation.history.searchContact')} clearable />
        </div>
        {step ? (
          <span className="flex items-center gap-1 rounded-full border border-border bg-surface ps-2 text-small text-text" data-testid="history-step">
            {t('automation.stats.atStep', { step: stepName(definition, step, t) })}
            <Button variant="ghost" size="icon-sm" aria-label={t('automation.stats.clearStep')} onClick={onClearStep}>
              <Icon icon={X} size="xs" />
            </Button>
          </span>
        ) : null}
        <div className="ms-auto flex items-center gap-2">
          {chosen.length > 0 ? (
            <Button variant="danger" onClick={() => void act(chosen, 'workflows.enrollments.remove')} data-testid="enrollments-remove">
              {t('automation.history.remove')}
            </Button>
          ) : null}
          <Button variant="ghost" size="icon-sm" aria-label={t('automation.history.refresh')} disabled={list.refreshing} onClick={() => void list.refresh()} data-testid="history-refresh">
            <Icon icon={RefreshCw} size="sm" />
          </Button>
          {mayShow(may, 'workflows.enrol') ? (
            <Button variant="primary" disabled={workflow.liveVersion === null} onClick={() => setAdding(true)} data-testid="enrol-open">
              <Icon icon={UserPlus} size="sm" />
              {t('automation.history.enrol')}
            </Button>
          ) : null}
        </div>
      </div>
      <Dialog open={adding} onOpenChange={(next) => (next ? null : setAdding(false))}>
        <DialogContent title={t('automation.history.enrolTitle')} closeLabel={t('shell.close')} data-testid="enrol-dialog">
          <form
            className="flex flex-col gap-4"
            onSubmit={(e) => {
              e.preventDefault();
              void enrol();
            }}
          >
            <RecordPicker kind={contactKind} value={contactId} onChange={(id) => setContactId(id)} label={t('automation.history.addContact')} clearable />
            <div className="flex justify-end gap-2">
              <Button variant="secondary" onClick={() => setAdding(false)}>
                {t('records.cancel')}
              </Button>
              <Button type="submit" variant="primary" disabled={!contactId || busy} data-testid="enrol-button">
                {t('automation.history.enrol')}
              </Button>
            </div>
          </form>
        </DialogContent>
      </Dialog>
      {workflow.liveVersion === null ? <Notice title={t('automation.history.publishFirst')} /> : null}
      {list.error ? <ReadNotice title={t('automation.history.readError')} error={list.error} /> : null}
      {list.loading ? <Skeleton className="h-32 w-full" /> : null}
      {list.data && rows.length === 0 ? (
        filtered ? (
          <EmptyState icon={SearchX} title={t('automation.history.noMatch')} />
        ) : (
          <EmptyState icon={History} title={t('automation.history.empty')} />
        )
      ) : null}
      {rows.length > 0 ? (
        <div className="overflow-x-auto">
          <Table aria-label={t('automation.tab.history')}>
            <TableHeader>
              <tr>
                {removable.length > 0 ? (
                  <TableHead className="w-10">
                    <Checkbox
                      checked={chosen.length === removable.length ? true : chosen.length > 0 ? 'indeterminate' : false}
                      onCheckedChange={(on) => setPicked(on === true ? removable : [])}
                      aria-label={t('automation.keys.selectAll')}
                      data-testid="enrollments-select-all"
                    />
                  </TableHead>
                ) : null}
                <TableHead>{t('automation.history.record')}</TableHead>
                <TableHead>{t('automation.history.reason')}</TableHead>
                <TableHead>{t('automation.history.dateEnrolled')}</TableHead>
                <TableHead>{t('automation.history.currentAction')}</TableHead>
                <TableHead>{t('automation.history.currentStatus')}</TableHead>
                <TableHead>{t('automation.history.nextRun')}</TableHead>
                <TableHead className="w-12">
                  <span className="sr-only">{t('automation.history.actions')}</span>
                </TableHead>
              </tr>
            </TableHeader>
            <TableBody>
              {rows.map((e) => (
                <TableRow key={e.id} className="cursor-pointer" data-testid="enrollment-row" onClick={() => setOpen(e.id)}>
                  {removable.length > 0 ? (
                    <TableCell onClick={(event) => event.stopPropagation()}>
                      {removable.includes(e.id) ? (
                        <Checkbox
                          checked={picked.includes(e.id)}
                          onCheckedChange={(on) => setPicked((ids) => (on === true ? [...ids, e.id] : ids.filter((id) => id !== e.id)))}
                          aria-label={t('automation.history.select')}
                          data-testid="enrollment-select"
                        />
                      ) : null}
                    </TableCell>
                  ) : null}
                  <TableCell>
                    <button type="button" className="text-start text-text hover:underline" onClick={() => setOpen(e.id)}>
                      <RunName run={e} contact={(id) => <ContactLabel row={contacts.rows.get(id)} loading={contacts.loading} />} />
                    </button>
                  </TableCell>
                  <TableCell className="text-text-secondary">
                    <EnrollmentReason e={e} definition={definition} kinds={triggerKinds} />
                  </TableCell>
                  <TableCell>
                    <Mono className="text-mono-meta">{format.dateTime(new Date(e.startedAt))}</Mono>
                  </TableCell>
                  <TableCell className="text-text">{e.currentStepId ? <RanStepName workflowId={workflow.id} version={e.version} stepId={e.currentStepId} definition={definition} /> : none}</TableCell>
                  <TableCell className="max-w-none whitespace-normal">
                    <div className="flex flex-col items-start gap-1 py-2">
                      <RunBadge run={e} />
                      {e.waitingOn ? <span className="text-caption text-text-secondary">{e.waitingOn.reason || t(`automation.waiting.${e.waitingOn.kind}` as MessageKey)}</span> : null}
                      {!e.waitingOn && e.endReason ? <span className="text-caption text-text-secondary">{e.endReason}</span> : null}
                    </div>
                  </TableCell>
                  <TableCell>{e.nextRunAt ? <Mono className="text-mono-meta">{format.dateTime(new Date(e.nextRunAt))}</Mono> : none}</TableCell>
                  <TableCell onClick={(event) => event.stopPropagation()}>
                    <Menu>
                      <MenuTrigger asChild>
                        <Button size="icon-sm" variant="ghost" aria-label={t('automation.history.actionsFor')} data-testid="enrollment-actions">
                          <Icon icon={MoreVertical} size="sm" />
                        </Button>
                      </MenuTrigger>
                      <MenuContent>
                        <MenuItem onSelect={() => setOpen(e.id)}>{t('automation.history.view')}</MenuItem>
                        {e.status === 'active' && mayShow(may, 'workflows.enrollments.move') ? (
                          <MenuItem onSelect={() => setMoving(e)} data-testid="enrollment-move-item">
                            {t('automation.history.moveToStep')}
                          </MenuItem>
                        ) : null}
                        {e.waitingOn?.kind === 'problem' && mayShow(may, 'workflows.enrollments.retry') ? <MenuItem onSelect={() => void act([e.id], 'workflows.enrollments.retry')}>{t('automation.history.retry')}</MenuItem> : null}
                        {e.status === 'active' && mayShow(may, 'workflows.enrollments.remove') ? (
                          <MenuItem className="text-danger" onSelect={() => void act([e.id], 'workflows.enrollments.remove')}>
                            {t('automation.history.remove')}
                          </MenuItem>
                        ) : null}
                      </MenuContent>
                    </Menu>
                  </TableCell>
                </TableRow>
              ))}
            </TableBody>
          </Table>
        </div>
      ) : null}
      {list.pager}
      <MoveToStepDialog enrollment={moving} onClose={() => setMoving(null)} />
      <EnrollmentSheet id={open} definition={definition} onClose={() => setOpen(null)} />
      {confirm.dialog}
    </div>
  );
}

const OUTCOMES = Object.keys(OUTCOME_TONE) as Outcome[];
const LOGS_PAGE = 50;
const ALL = 'all';

export function LogsTab({ workflow, definition, initial, onRunClosed }: { workflow: Workflow; definition: Definition; initial?: { stepId?: string | undefined; outcome?: Outcome | undefined; run?: string | undefined }; onRunClosed?: () => void }) {
  const { t, format, prefs } = useApp();
  const act = useAct();
  const { may, probe } = useMay(LOG_TOOLS);
  const [from, setFrom] = useState<string>(() => addDays(today(prefs.timeZone), -30));
  const [to, setTo] = useState<string>(() => today(prefs.timeZone));
  const [stepId, setStepId] = useState<string>(initial?.stepId ?? ALL);
  const [outcome, setOutcome] = useState<Outcome | typeof ALL>(initial?.outcome ?? ALL);
  const [recordId, setRecordId] = useState<string | null>(null);
  const [exporting, setExporting] = useState(false);
  const filters = {
    workflowId: workflow.id,
    ...dayRange({ from, to }, prefs.timeZone),
    ...(stepId === ALL ? {} : { stepId }),
    ...(outcome === ALL ? {} : { outcome: [outcome] }),
    ...(recordId ? { recordId } : {}),
  };
  const logs = usePagedList('workflows.logs.list', { ...filters, limit: LOGS_PAGE }, 'logs-pager');
  const [open, setOpen] = useState<string | null>(null);
  const named = initial?.run ?? null;
  const linked = useToolQuery('workflows.enrollments.get', named ? { id: named } : null);
  const gone = linked.error?.code === 'not_found' || linked.error?.code === 'forbidden';
  const entries = logs.data?.entries ?? [];
  const filtered = stepId !== ALL || outcome !== ALL || recordId !== null;

  const exportCsv = async () => {
    setExporting(true);
    const done = await act({
      tool: 'workflows.logs.export',
      input: filters,
      done: (r) => (r.truncated ? t('automation.logs.exportedSome', { count: format.number(r.count) }) : t('automation.logs.exported', { count: format.number(r.count) })),
      refresh: [],
      undoable: false,
    });
    setExporting(false);
    if (done) saveBlob(new Blob([done.csv], { type: 'text/csv' }), done.fileName);
  };

  return (
    <div className="flex flex-col gap-4 p-6" data-testid="logs-tab">
      {probe}
      <div className="flex flex-wrap items-center gap-2" role="group" aria-label={t('automation.logs.filter')} data-testid="logs-filters">
        <DateRange from={from} to={to} onFrom={setFrom} onTo={setTo} label={t('automation.logs.dates')} testId="logs-dates" />
        <Select value={stepId} onValueChange={setStepId}>
          <SelectTrigger className="w-48" aria-label={t('automation.logs.action')} data-testid="logs-action">
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            <SelectItem value={ALL}>{t('automation.logs.allActions')}</SelectItem>
            {definition.steps.map((s) => (
              <SelectItem key={s.id} value={s.id}>
                {stepName(definition, s.id, t)}
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
        <Select value={outcome} onValueChange={(v) => setOutcome(v as Outcome | typeof ALL)}>
          <SelectTrigger className="w-40" aria-label={t('automation.logs.status')} data-testid="logs-status">
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            <SelectItem value={ALL}>{t('automation.logs.allStatuses')}</SelectItem>
            {OUTCOMES.map((o) => (
              <SelectItem key={o} value={o}>
                {t(`automation.outcome.${o}` as MessageKey)}
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
        <div className="w-64" data-testid="logs-contact">
          <RecordPicker kind={contactKind} value={recordId} onChange={(id) => setRecordId(id)} label={t('automation.history.searchContact')} placeholder={t('automation.history.searchContact')} clearable />
        </div>
        <div className="ms-auto flex items-center gap-2">
          <Button variant="ghost" size="icon-sm" aria-label={t('automation.history.refresh')} disabled={logs.refreshing} onClick={() => void logs.refresh()} data-testid="logs-refresh">
            <Icon icon={RefreshCw} size="sm" />
          </Button>
          {mayShow(may, 'workflows.logs.export') ? (
            <Button variant="secondary" disabled={exporting} onClick={() => void exportCsv()} data-testid="logs-export">
              <Icon icon={Download} size="sm" />
              {t('automation.logs.export')}
            </Button>
          ) : null}
        </div>
      </div>
      {gone ? <Notice title={t('automation.logs.gone')} data-testid="logs-gone" /> : null}
      {logs.error ? <ReadNotice title={t('automation.history.readError')} error={logs.error} /> : null}
      {logs.loading ? <Skeleton className="h-32 w-full" /> : null}
      {logs.data && entries.length === 0 ? (
        filtered ? <EmptyState icon={SearchX} title={t('automation.logs.noMatch')} /> : <EmptyState icon={ListTree} title={t('automation.logs.empty')} />
      ) : null}
      {entries.length > 0 ? (
        <div className="overflow-x-auto">
          <Table aria-label={t('automation.tab.logs')}>
            <TableHeader>
              <tr>
                <TableHead>{t('automation.history.record')}</TableHead>
                <TableHead>{t('automation.logs.action')}</TableHead>
                <TableHead>{t('automation.logs.status')}</TableHead>
                <TableHead>{t('automation.logs.executedOn')}</TableHead>
                <TableHead className="w-12">
                  <span className="sr-only">{t('automation.history.actions')}</span>
                </TableHead>
              </tr>
            </TableHeader>
            <TableBody>
              {entries.map((entry, i) => (
                <TableRow key={`${entry.enrollmentId}-${entry.at}-${i}`} className="cursor-pointer" data-testid="log-row" onClick={() => setOpen(entry.enrollmentId)}>
                  <TableCell className="text-text"><RunName run={entry} contact={(id) => entry.recordName ?? <ContactName id={id} />} /></TableCell>
                  <TableCell>
                    <button type="button" className="text-start text-text hover:underline" onClick={() => setOpen(entry.enrollmentId)}>
                      {RUN_LINES[entry.outcome] ? t('automation.logs.workflow') : <RanStepName workflowId={workflow.id} version={entry.version} stepId={entry.stepId} definition={definition} />}
                    </button>
                  </TableCell>
                  <TableCell className="max-w-none whitespace-normal">
                    <div className="flex flex-col items-start gap-1">
                      <OutcomeBadge outcome={entry.outcome} />
                      <RanReason workflowId={workflow.id} entry={entry} definition={definition} />
                    </div>
                  </TableCell>
                  <TableCell>
                    <Mono className="text-mono-meta">{format.dateTime(new Date(entry.at))}</Mono>
                  </TableCell>
                  <TableCell onClick={(event) => event.stopPropagation()}>
                    <Button size="sm" variant="ghost" onClick={() => setOpen(entry.enrollmentId)} data-testid="log-view">
                      {t('automation.history.view')}
                    </Button>
                  </TableCell>
                </TableRow>
              ))}
            </TableBody>
          </Table>
        </div>
      ) : null}
      {logs.pager}
      <EnrollmentSheet
        id={open ?? (linked.loading || gone ? null : named)}
        definition={definition}
        onClose={() => {
          setOpen(null);
          if (named) onRunClosed?.();
        }}
      />
    </div>
  );
}

interface Compared {
  added: { stepId: string; kind: string }[];
  removed: { stepId: string; kind: string }[];
  changed: { stepId: string; kind: string; fields: string[] }[];
}

interface Comparison {
  key: string;
  diff: Compared;
  before: Definition;
  now: Definition;
}

function withStepNames(definition: Definition, stepId: string, t: Translate): Record<string, unknown> {
  const step = definition.steps.find((s) => s.id === stepId);
  if (!step) return {};
  const to = (id: unknown) => (typeof id === 'string' ? stepName(definition, id, t) : null);
  return {
    ...step,
    ...(step.kind === 'goto' ? { target: to(step['target']) } : {}),
    ...(step.kind === 'loop' ? { body: to(step['body']) } : {}),
    ...(step.branches ? { branches: step.branches.map((branch) => ({ ...branch, id: null, next: to(branch.next) })) } : {}),
  };
}

function ChangedStep({ change, before, now: after, words: title }: { change: Compared['changed'][number]; before: Definition; now: Definition; words: 'automation.versions.changed' | 'automation.points.changed' }) {
  const { t, format } = useApp();
  const old = withStepNames(before, change.stepId, t);
  const now = withStepNames(after, change.stepId, t);
  const words = fieldWords(change.kind, t);
  const rows = change.fields.flatMap((field) => {
    const was = linesOf(old[field], words, t, format, [field]);
    const is = linesOf(now[field], words, t, format, [field]);
    const paths = [...new Set([...was, ...is].map((line) => line.path))];
    const pairs = paths.map((path) => ({ path, was: was.find((line) => line.path === path), is: is.find((line) => line.path === path) }));
    const differ = pairs.filter((pair) => pair.was?.text !== pair.is?.text || pair.was?.people.join() !== pair.is?.people.join());
    return differ.length > 0 ? differ.map((pair) => ({ ...pair, label: (pair.is ?? pair.was)?.label ?? '' })) : [{ path: field, label: words([field]), was: undefined, is: undefined }];
  });
  return (
    <div className="flex flex-col gap-1">
      <span className="text-text">{t(title, { step: stepName(after, change.stepId, t) })}</span>
      <dl className="flex flex-col gap-1 ps-3">
        {rows.map((row) => (
          <div key={row.path} className="flex flex-col">
            <dt className="text-text-muted">{row.label}</dt>
            {row.was || row.is ? (
              <dd className="flex flex-col whitespace-pre-wrap break-words">
                {row.was ? (
                  <del className="text-text-muted">
                    <LineValue line={row.was} />
                  </del>
                ) : null}
                {row.is ? (
                  <ins className="text-text no-underline">
                    <LineValue line={row.is} />
                  </ins>
                ) : null}
              </dd>
            ) : (
              <dd className="text-text">{t('automation.versions.fieldChanged')}</dd>
            )}
          </div>
        ))}
      </dl>
    </div>
  );
}

function TriggerTitle({ trigger, kinds }: { trigger: Trigger; kinds: readonly TriggerKind[] }) {
  return <span>{useTriggerTitle(trigger, kinds)}</span>;
}

type Kept = { number: number; point?: undefined } | { point: string; number?: undefined };

const WORDS_FOR: Readonly<Record<string, MessageKey>> = {
  workflow: 'automation.startedBy.workflow',
  'connected-assistant': 'activity.principal.connected-assistant',
  'in-app-assistant': 'activity.principal.in-app-assistant',
  import: 'activity.principal.import',
  system: 'activity.principal.system',
};

function WhoDid({ by, onBehalfOf }: { by: { kind: string; id: string }; onBehalfOf: string | null }) {
  const { t } = useApp();
  if (by.kind === 'user') return <PersonName userId={by.id} />;
  return (
    <>
      {t(WORDS_FOR[by.kind] ?? 'automation.startedBy.app')}
      {onBehalfOf ? (
        <>
          {' '}
          {t('sites.versions.for')} <PersonName userId={onBehalfOf} />
        </>
      ) : null}
    </>
  );
}

export function VersionsSheet({ open, workflow, onClose, onReplace, unsaved = () => false, published }: { open: boolean; workflow: Workflow; onClose: () => void; onReplace: (w: Workflow, entryId: string | null) => void; unsaved?: () => boolean; published: (said: string, inside: Inside | undefined) => ToastMessage }) {
  const { t, format } = useApp();
  const api = useApi();
  const toast = useToast();
  const versions = useToolQuery('workflows.versions.list', open ? { workflowId: workflow.id } : null);
  const [compared, setCompared] = useState<Comparison | null>(null);
  const [viewing, setViewing] = useState<Kept | null>(null);
  const viewedVersion = useToolQuery('workflows.versions.get', open && viewing?.number ? { workflowId: workflow.id, number: viewing.number } : null);
  const viewedPoint = useToolQuery('workflows.points.get', open && viewing?.point ? { workflowId: workflow.id, point: viewing.point } : null);
  const viewed = viewing?.point ? viewedPoint : viewedVersion;
  const entries: { key: string; kept: Kept; at: string; by: { kind: string; id: string }; onBehalfOf: string | null; version: NonNullable<typeof versions.data>['versions'][number] | null }[] = [
    ...(versions.data?.versions ?? []).map((v) => ({ key: String(v.number), kept: { number: v.number }, at: v.publishedAt, by: v.publishedBy, onBehalfOf: v.onBehalfOf, version: v })),
    ...(versions.data?.points ?? []).map((p) => ({ key: p.id, kept: { point: p.id }, at: p.editedAt, by: p.editedBy, onBehalfOf: p.onBehalfOf, version: null })),
  ].sort((a, b) => Date.parse(b.at) - Date.parse(a.at));
  const kinds = useTriggerKinds(open && viewing !== null ? (viewed.data?.definition.triggers.map((tr) => tr.kind) ?? []) : null);
  const confirm = useConfirm();
  const active = workflow.counts.active;
  const rollback = async (number: number) => {
    const description = [
      ...(workflow.hasDraftChanges ? [t('automation.confirm.rollback.draft')] : []),
      ...(unsaved() ? [t('automation.confirm.unsavedGo')] : []),
      ...(active > 0 ? [t('automation.confirm.rollback.active', { count: active, number: format.number(active) })] : []),
    ].join(' ');
    if (!(await confirm.ask({ title: t('automation.confirm.rollback.title', { number }), description, confirm: t('automation.confirm.rollback.go', { number }) }))) return;
    try {
      const { data } = await api.change('workflows.rollback', { workflowId: workflow.id, number });
      onReplace(data.workflow, null);
      setCompared(null);
      api.cache.invalidate('workflows.versions.list');
      toast(published(t('automation.versions.rolledBack', { number }), data.inside));
    } catch (caught) {
      toast({ message: errorOf(caught).message, tone: 'danger' });
    }
  };

  const restore = async (kept: Kept) => {
    const lost = unsaved();
    const title = kept.point !== undefined ? t('automation.confirm.restorePoint.title') : t('automation.confirm.restore.title', { number: kept.number });
    if ((workflow.hasDraftChanges || lost) && !(await confirm.ask({ title, description: `${t('automation.confirm.restore.description')}${lost ? ` ${t('automation.confirm.unsavedGo')}` : ''}`, confirm: t('automation.confirm.restore.go') }))) return;
    try {
      const { data, entryId } = await api.change('workflows.versions.restore', { workflowId: workflow.id, ...kept });
      onReplace(data, entryId);
      toast({ message: kept.point !== undefined ? t('automation.points.restored') : t('automation.versions.restored', { number: kept.number }) });
    } catch (caught) {
      toast({ message: errorOf(caught).message, tone: 'danger' });
    }
  };

  const comparePoint = async (point: string) => {
    try {
      const [diff, before, after] = await Promise.all([
        api.call('workflows.versions.compare', { workflowId: workflow.id, point }),
        api.call('workflows.points.get', { workflowId: workflow.id, point }),
        api.call('workflows.get', { id: workflow.id }),
      ]);
      setCompared({ key: point, diff, before: before.definition, now: after.draft });
    } catch (caught) {
      toast({ message: errorOf(caught).message, tone: 'danger' });
    }
  };

  const compare = async (number: number) => {
    const live = versions.data?.live;
    if (!live) return;
    try {
      const [diff, before, after] = await Promise.all([
        api.call('workflows.versions.compare', { workflowId: workflow.id, from: number, to: live }),
        api.call('workflows.versions.get', { workflowId: workflow.id, number }),
        api.call('workflows.versions.get', { workflowId: workflow.id, number: live }),
      ]);
      setCompared({ key: String(number), diff, before: before.definition, now: after.definition });
    } catch (caught) {
      toast({ message: errorOf(caught).message, tone: 'danger' });
    }
  };

  return (
    <Sheet open={open} onOpenChange={(next) => (next ? null : onClose())}>
      <SheetContent title={t('automation.versions.title')} closeLabel={t('shell.close')} className="w-120 overflow-y-auto" data-testid="versions-sheet">
        {versions.error ? <ReadNotice title={t('automation.history.readError')} error={versions.error} /> : null}
        {versions.loading ? <Skeleton className="h-24 w-full" /> : null}
        {versions.data && entries.length === 0 ? <EmptyState icon={History} title={t('automation.versions.empty')} /> : null}
        <ol className="flex flex-col gap-2">
          {entries.map(({ key, kept, at, by, onBehalfOf, version: v }) => {
            const live = v !== null && versions.data?.live === v.number;
            const shown = viewing !== null && viewing.number === kept.number && viewing.point === kept.point;
            return (
              <li key={key} className="flex flex-col gap-2 rounded-md border border-border p-3" data-testid={`version-${key}`}>
                <div className="flex items-center gap-2">
                  <span className="text-body-medium text-text">{v ? t('automation.versions.number', { number: v.number }) : t('automation.points.title')}</span>
                  {live ? <Badge tone="success">{t('automation.versions.live')}</Badge> : null}
                  {!v || v.kind === 'publish' ? null : <span className="ms-auto text-caption text-text-muted">{t(`automation.versionKind.${v.kind}` as MessageKey, { from: v.copiedFrom ?? '' })}</span>}
                </div>
                <p className="text-caption text-text-muted">
                  <Mono className="text-mono-meta">{format.dateTime(new Date(at))}</Mono>
                  {' · '}
                  <WhoDid by={by} onBehalfOf={onBehalfOf} />
                </p>
                <div className="flex flex-wrap gap-2">
                  {v && !live ? (
                    <Button size="sm" onClick={() => void rollback(v.number)} data-testid={`rollback-${v.number}`}>
                      <Icon icon={RotateCcw} size="sm" />
                      {t('automation.versions.rollback')}
                    </Button>
                  ) : null}
                  <Button size="sm" variant="ghost" aria-expanded={shown} onClick={() => setViewing(shown ? null : kept)} data-testid={`version-view-${key}`}>
                    {t('automation.versions.view')}
                  </Button>
                  <Button size="sm" variant="ghost" onClick={() => void restore(kept)} data-testid={`version-restore-${key}`}>
                    {t('automation.versions.restoreDraft')}
                  </Button>
                  {kept.point !== undefined ? (
                    <Button size="sm" variant="ghost" onClick={() => void comparePoint(kept.point)} data-testid={`version-compare-${key}`}>
                      {t('automation.points.compare')}
                    </Button>
                  ) : null}
                  {v && !live && versions.data?.live ? (
                    <Button size="sm" variant="ghost" onClick={() => void compare(v.number)}>
                      {t('automation.versions.compare')}
                    </Button>
                  ) : null}
                </div>
                {shown ? (
                  <div className="flex flex-col gap-1 rounded-md bg-surface-subtle p-2 text-caption text-text-secondary" data-testid="version-viewed">
                    {viewed.loading ? <Skeleton className="h-12 w-full" /> : null}
                    {viewed.error ? <ReadNotice title={t('automation.history.readError')} error={viewed.error} /> : null}
                    {viewed.data ? (
                      <>
                        <span className="text-caption-medium text-text">{t('automation.versions.triggers')}</span>
                        {viewed.data.definition.triggers.length === 0 ? <span>{t('automation.history.none')}</span> : null}
                        {viewed.data.definition.triggers.map((tr) => (
                          <TriggerTitle key={tr.id} trigger={tr} kinds={kinds} />
                        ))}
                        <span className="pt-1 text-caption-medium text-text">{t('automation.versions.steps')}</span>
                        {viewed.data.definition.steps.length === 0 ? <span>{t('automation.history.none')}</span> : null}
                        <ol className="flex flex-col gap-0.5">
                          {viewed.data.definition.steps.map((step) => (
                            <li key={step.id}>{step.name || t(kindWords(step))}</li>
                          ))}
                        </ol>
                      </>
                    ) : null}
                  </div>
                ) : null}
                {compared?.key === key ? (
                  <div className="flex flex-col gap-2 border-t border-border pt-2 text-caption text-text-secondary" data-testid="version-compare">
                    {compared.diff.added.length + compared.diff.removed.length + compared.diff.changed.length === 0 ? <span>{t(v ? 'automation.versions.same' : 'automation.points.same')}</span> : null}
                    {compared.diff.added.map((s) => (
                      <span key={`a-${s.stepId}`} className="text-text">{t(v ? 'automation.versions.added' : 'automation.points.added', { step: stepName(compared.now, s.stepId, t) })}</span>
                    ))}
                    {compared.diff.removed.map((s) => (
                      <span key={`r-${s.stepId}`} className="text-text">{t(v ? 'automation.versions.removed' : 'automation.points.removed', { step: stepName(compared.before, s.stepId, t) })}</span>
                    ))}
                    {compared.diff.changed.map((s) => (
                      <ChangedStep key={`c-${s.stepId}`} change={s} before={compared.before} now={compared.now} words={v ? 'automation.versions.changed' : 'automation.points.changed'} />
                    ))}
                  </div>
                ) : null}
              </li>
            );
          })}
        </ol>
        {confirm.dialog}
      </SheetContent>
    </Sheet>
  );
}
