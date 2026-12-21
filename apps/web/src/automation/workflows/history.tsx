// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import {
  Badge,
  Button,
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
import { Download, History, ListTree, MoreVertical, Pause, Play, RefreshCw, RotateCcw, SearchX, UserPlus, X } from 'lucide-react';
import { useState } from 'react';
import { useApi, useToolQuery } from '../../api/api-context.tsx';
import { ToolCallError } from '../../api/tools.ts';
import type { ToolOutput } from '../../api/tools.generated.ts';
import { useApp } from '../../app-context.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { saveBlob } from '../../money/common.tsx';
import { contactKind } from '../../records/kinds.ts';
import { useAct } from '../../shared/act.tsx';
import { useContactPage, type ListedContact } from '../../shared/contact-page.ts';
import { mayShow, useMay } from '../../shared/may.tsx';
import { PersonName } from '../../shared/people.tsx';
import { RecordPicker } from '../../shared/record-picker.tsx';
import { useToast } from '../../shell/toasts.tsx';
import { CursorPager, DateRange, dayEnd, dayStart, useCursorPages } from './list-parts.tsx';
import { kindWords } from './steps.ts';
import { branchWords, triggerTitle } from './summaries.ts';
import { useTriggerKinds } from './trigger-kinds.ts';
import type { Definition, LogEntry, Outcome, TriggerKind, Workflow } from './types.ts';
import { useConfirm, type Question } from './confirm.tsx';
import { ReadNotice } from '../../settings/access.tsx';

const errorOf = (caught: unknown) => (caught instanceof ToolCallError ? caught : new ToolCallError({ code: 'internal', message: String(caught) }));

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
};

const isPauseLine = (entry: Pick<LogEntry, 'outcome'>) => entry.outcome === 'paused' || entry.outcome === 'resumed';

export function OutcomeBadge({ outcome }: { outcome: Outcome }) {
  const { t } = useApp();
  return <Badge tone={OUTCOME_TONE[outcome]}>{t(`automation.outcome.${outcome}` as MessageKey)}</Badge>;
}

export function ContactName({ id }: { id: string }) {
  const contact = useToolQuery('contacts.get', { id });
  return <ContactLabel row={contact.data} loading={contact.loading} />;
}

function ContactLabel({ row, loading }: { row: ListedContact | undefined; loading: boolean }) {
  const { t } = useApp();
  if (loading) return <Skeleton className="h-4 w-24" />;
  if (!row) return <span className="text-text-muted">{t('automation.history.someone')}</span>;
  return <span>{contactKind.name(row) || t('shared.record.unnamed')}</span>;
}

function stepName(definition: Definition, stepId: string | null, t: (key: MessageKey) => string): string {
  if (stepId === null) return t('automation.canvas.trigger');
  const step = definition.steps.find((s) => s.id === stepId);
  return step ? step.name || t(kindWords(step)) : stepId;
}

const STATUS_TONE = { active: 'accent', finished: 'success', ended: 'neutral' } as const;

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
  const nameOf = (id: string) => {
    const step = version.data?.definition.steps.find((s) => s.id === id);
    return step ? step.name || t(kindWords(step)) : id;
  };
  const move = async () => {
    if (!enrollment || !stepId) return;
    setBusy(true);
    setError(null);
    const done = await act({
      tool: 'workflows.enrollments.move',
      input: { id: enrollment.id, stepId },
      done: () => t('automation.history.movedTo', { step: nameOf(stepId) }),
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

function LogRow({ entry, definition, started }: { entry: LogEntry; definition: Definition; started: string | null }) {
  const { t, format } = useApp();
  if (isPauseLine(entry)) {
    return (
      <li className="flex items-center gap-2 border-b border-border py-2 text-body text-text-secondary last:border-b-0" data-testid="log-pause" data-outcome={entry.outcome}>
        <Icon icon={entry.outcome === 'paused' ? Pause : Play} size="sm" />
        <span className="min-w-0 flex-1">{entry.reason ?? t(`automation.outcome.${entry.outcome}` as MessageKey)}</span>
      </li>
    );
  }
  const detail = entry.input !== undefined || entry.output !== undefined || (entry.printed?.length ?? 0) > 0;
  const reason = entry.stepId === null && entry.outcome === 'started' && started !== null ? started : entry.reason;
  return (
    <li className="flex flex-col gap-1 border-b border-border py-2 last:border-b-0" data-testid="log-entry" data-outcome={entry.outcome}>
      <div className="flex items-center gap-2">
        <span className="min-w-0 flex-1 truncate text-body-medium text-text">{stepName(definition, entry.stepId, t)}</span>
        <OutcomeBadge outcome={entry.outcome} />
      </div>
      <div className="flex items-center gap-2 text-caption text-text-muted">
        <Mono className="text-mono-meta">{format.dateTime(new Date(entry.at))}</Mono>
        {entry.branch ? <span>{t('automation.history.branch', { branch: branchWords(definition.steps.find((s) => s.id === entry.stepId), entry.branch, t) })}</span> : null}
      </div>
      {reason ? <p className="text-body text-text-secondary">{reason}</p> : null}
      {detail ? (
        <details>
          <summary className="cursor-pointer text-caption text-text-secondary">{t('automation.history.details')}</summary>
          <pre className="mt-1 max-h-48 overflow-auto rounded-md bg-surface-subtle p-2 font-mono text-mono-small text-text">
            {JSON.stringify({ input: entry.input, output: entry.output, ...(entry.printed?.length ? { printed: entry.printed } : {}) }, null, 2)}
          </pre>
        </details>
      ) : null}
    </li>
  );
}

const removeQuestion = (t: (key: MessageKey) => string): Question => ({
  title: t('automation.confirm.remove.title'),
  confirm: t('automation.history.remove'),
});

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
    if (tool === 'workflows.enrollments.remove' && !(await confirm.ask(removeQuestion(t)))) return;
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
  const kinds = useTriggerKinds(definition.triggers.map((tr) => tr.kind));
  const by = e?.startedBy;
  const startedWith = by?.kind === 'trigger' && by.triggerId ? definition.triggers.find((tr) => tr.id === by.triggerId) : undefined;
  const started = startedWith ? t('automation.history.startedByTrigger', { trigger: triggerTitle(startedWith, kinds, t) }) : null;
  return (
    <Sheet open={id !== null} onOpenChange={(open) => (open ? null : onClose())}>
      <SheetContent title={t('automation.history.enrollment')} closeLabel={t('shell.close')} className="w-160 overflow-y-auto" data-testid="enrollment-sheet">
        {probe}
        {detail.error ? <ReadNotice title={t('automation.history.readError')} error={detail.error} /> : null}
        {detail.loading ? <Skeleton className="h-24 w-full" /> : null}
        {e ? (
          <div className="flex flex-col gap-3">
            <div className="flex items-center gap-2">
              <span className="text-heading text-text">{e.record ? <ContactName id={e.record.id} /> : t('automation.history.someone')}</span>
              <Badge tone={STATUS_TONE[e.status]}>{t(`automation.enrollment.${e.status}` as MessageKey)}</Badge>
              {e.test ? <Badge>{t('automation.history.test')}</Badge> : null}
            </div>
            <p className="text-body text-text-secondary">
              {t('automation.history.started', { when: format.dateTime(new Date(e.startedAt)), version: e.version, by: t(`automation.startedBy.${e.startedBy.kind}` as MessageKey) })}
            </p>
            {e.waitingOn ? <Notice tone={e.waitingOn.kind === 'problem' ? 'warning' : 'info'} title={t(`automation.waiting.${e.waitingOn.kind}` as MessageKey)} description={e.waitingOn.reason} /> : null}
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
                <LogRow key={`${entry.at}-${i}`} entry={entry} definition={definition} started={started} />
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
  if (by.kind === 'trigger') {
    const trigger = by.triggerId ? definition.triggers.find((tr) => tr.id === by.triggerId) : undefined;
    return <span>{trigger ? t('automation.history.reasonTrigger', { trigger: triggerTitle(trigger, kinds, t) }) : t('automation.history.reasonAnyTrigger')}</span>;
  }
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

export function EnrollmentsTab({ workflow, definition, step = null, onClearStep }: { workflow: Workflow; definition: Definition; step?: string | null; onClearStep?: () => void }) {
  const { t, format } = useApp();
  const api = useApi();
  const toast = useToast();
  const [status, setStatus] = useState<'all' | 'active' | 'finished' | 'ended'>('all');
  const [from, setFrom] = useState('');
  const [to, setTo] = useState('');
  const [recordId, setRecordId] = useState<string | null>(null);
  const filters = {
    workflowId: workflow.id,
    limit: HISTORY_PAGE,
    ...(status === 'all' ? {} : { status: [status] }),
    ...(step ? { stepId: step } : {}),
    ...(recordId ? { recordId } : {}),
    ...(from ? { from: dayStart(from) } : {}),
    ...(to ? { to: dayEnd(to) } : {}),
  };
  const pages = useCursorPages(filters);
  const list = useToolQuery('workflows.enrollments.list', { ...filters, ...pages.cursorInput });
  const triggerKinds = useTriggerKinds(definition.triggers.map((tr) => tr.kind));
  const [open, setOpen] = useState<string | null>(null);
  const [contactId, setContactId] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [adding, setAdding] = useState(false);
  const [moving, setMoving] = useState<Movable | null>(null);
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
  const act = async (id: string, tool: 'workflows.enrollments.remove' | 'workflows.enrollments.retry') => {
    if (tool === 'workflows.enrollments.remove' && !(await confirm.ask(removeQuestion(t)))) return;
    try {
      const { results } = await api.call(tool, { ids: [id] });
      const failed = results.find((r) => !r.ok);
      toast(failed?.error ? { message: failed.error.message, tone: 'danger' } : { message: t(tool === 'workflows.enrollments.remove' ? 'automation.history.removed' : 'automation.history.retried') });
      api.cache.invalidate('workflows.enrollments.get', 'workflows.enrollments.list', 'workflows.logs.list');
    } catch (caught) {
      toast({ message: errorOf(caught).message, tone: 'danger' });
    }
  };

  const rows = list.data?.enrollments ?? [];
  const contacts = useContactPage(rows.flatMap(e => e.record ? [e.record.id] : []));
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
            {(['all', 'active', 'finished', 'ended'] as const).map((s) => (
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
                  <TableCell>
                    <button type="button" className="text-start text-text hover:underline" onClick={() => setOpen(e.id)}>
                      {e.record ? <ContactLabel row={contacts.rows.get(e.record.id)} loading={contacts.loading} /> : t('automation.history.someone')}
                    </button>
                  </TableCell>
                  <TableCell className="text-text-secondary">
                    <EnrollmentReason e={e} definition={definition} kinds={triggerKinds} />
                  </TableCell>
                  <TableCell>
                    <Mono className="text-mono-meta">{format.dateTime(new Date(e.startedAt))}</Mono>
                  </TableCell>
                  <TableCell className="text-text">{e.currentStepId ? stepName(definition, e.currentStepId, t) : none}</TableCell>
                  <TableCell className="max-w-none whitespace-normal">
                    <div className="flex flex-col items-start gap-1">
                      <Badge tone={STATUS_TONE[e.status]}>{t(`automation.enrollment.${e.status}` as MessageKey)}</Badge>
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
                        {e.waitingOn?.kind === 'problem' && mayShow(may, 'workflows.enrollments.retry') ? <MenuItem onSelect={() => void act(e.id, 'workflows.enrollments.retry')}>{t('automation.history.retry')}</MenuItem> : null}
                        {e.status === 'active' && mayShow(may, 'workflows.enrollments.remove') ? (
                          <MenuItem className="text-danger" onSelect={() => void act(e.id, 'workflows.enrollments.remove')}>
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
      <CursorPager pages={pages} cursor={list.data?.cursor} testId="history-pager" />
      <MoveToStepDialog enrollment={moving} onClose={() => setMoving(null)} />
      <EnrollmentSheet id={open} definition={definition} onClose={() => setOpen(null)} />
      {confirm.dialog}
    </div>
  );
}

function daysAgo(days: number): string {
  const d = new Date();
  d.setDate(d.getDate() - days);
  return `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, '0')}-${String(d.getDate()).padStart(2, '0')}`;
}

const OUTCOMES = Object.keys(OUTCOME_TONE) as Outcome[];
const LOGS_PAGE = 50;
const ALL = 'all';

export function LogsTab({ workflow, definition, initial }: { workflow: Workflow; definition: Definition; initial?: { stepId?: string | undefined; outcome?: Outcome | undefined } }) {
  const { t, format } = useApp();
  const act = useAct();
  const { may, probe } = useMay(LOG_TOOLS);
  const [from, setFrom] = useState(() => daysAgo(30));
  const [to, setTo] = useState(() => daysAgo(0));
  const [stepId, setStepId] = useState<string>(initial?.stepId ?? ALL);
  const [outcome, setOutcome] = useState<Outcome | typeof ALL>(initial?.outcome ?? ALL);
  const [recordId, setRecordId] = useState<string | null>(null);
  const [exporting, setExporting] = useState(false);
  const filters = {
    workflowId: workflow.id,
    ...(from ? { from: dayStart(from) } : {}),
    ...(to ? { to: dayEnd(to) } : {}),
    ...(stepId === ALL ? {} : { stepId }),
    ...(outcome === ALL ? {} : { outcome: [outcome] }),
    ...(recordId ? { recordId } : {}),
  };
  const pages = useCursorPages(filters);
  const logs = useToolQuery('workflows.logs.list', { ...filters, limit: LOGS_PAGE, ...pages.cursorInput });
  const [open, setOpen] = useState<string | null>(null);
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
                  <TableCell className="text-text">{entry.recordName ?? (entry.record ? <ContactName id={entry.record.id} /> : t('automation.history.someone'))}</TableCell>
                  <TableCell>
                    <button type="button" className="text-start text-text hover:underline" onClick={() => setOpen(entry.enrollmentId)}>
                      {isPauseLine(entry) ? t('automation.logs.workflow') : stepName(definition, entry.stepId, t)}
                    </button>
                  </TableCell>
                  <TableCell className="max-w-none whitespace-normal">
                    <div className="flex flex-col items-start gap-1">
                      <OutcomeBadge outcome={entry.outcome} />
                      {entry.reason ? <span className="text-caption text-text-secondary">{entry.reason}</span> : null}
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
      <CursorPager pages={pages} cursor={logs.data?.cursor} testId="logs-pager" />
      <EnrollmentSheet id={open} definition={definition} onClose={() => setOpen(null)} />
    </div>
  );
}

interface Compared {
  added: { stepId: string; kind: string }[];
  removed: { stepId: string; kind: string }[];
  changed: { stepId: string; kind: string; fields: string[] }[];
}

export function VersionsSheet({ open, workflow, onClose, onReplace, unsaved = () => false }: { open: boolean; workflow: Workflow; onClose: () => void; onReplace: (w: Workflow) => void; unsaved?: () => boolean }) {
  const { t, format } = useApp();
  const api = useApi();
  const toast = useToast();
  const versions = useToolQuery('workflows.versions.list', open ? { workflowId: workflow.id } : null);
  const [compared, setCompared] = useState<{ number: number; diff: Compared } | null>(null);
  const [viewing, setViewing] = useState<number | null>(null);
  const viewed = useToolQuery('workflows.versions.get', open && viewing !== null ? { workflowId: workflow.id, number: viewing } : null);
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
      onReplace(data.workflow);
      api.cache.invalidate('workflows.versions.list');
      toast({ message: t('automation.versions.rolledBack', { number }) });
    } catch (caught) {
      toast({ message: errorOf(caught).message, tone: 'danger' });
    }
  };

  const restore = async (number: number) => {
    const lost = unsaved();
    if ((workflow.hasDraftChanges || lost) && !(await confirm.ask({ title: t('automation.confirm.restore.title', { number }), description: `${t('automation.confirm.restore.description', { number })}${lost ? ` ${t('automation.confirm.unsavedGo')}` : ''}`, confirm: t('automation.confirm.restore.go') }))) return;
    try {
      const { data } = await api.change('workflows.versions.restore', { workflowId: workflow.id, number });
      onReplace(data);
      toast({ message: t('automation.versions.restored', { number }) });
    } catch (caught) {
      toast({ message: errorOf(caught).message, tone: 'danger' });
    }
  };

  const compare = async (number: number) => {
    const live = versions.data?.live;
    if (!live) return;
    try {
      setCompared({ number, diff: await api.call('workflows.versions.compare', { workflowId: workflow.id, from: number, to: live }) });
    } catch (caught) {
      toast({ message: errorOf(caught).message, tone: 'danger' });
    }
  };

  return (
    <Sheet open={open} onOpenChange={(next) => (next ? null : onClose())}>
      <SheetContent title={t('automation.versions.title')} closeLabel={t('shell.close')} className="w-120 overflow-y-auto" data-testid="versions-sheet">
        {versions.error ? <ReadNotice title={t('automation.history.readError')} error={versions.error} /> : null}
        {versions.loading ? <Skeleton className="h-24 w-full" /> : null}
        {versions.data && versions.data.versions.length === 0 ? <EmptyState icon={History} title={t('automation.versions.empty')} /> : null}
        <ol className="flex flex-col gap-2">
          {versions.data?.versions.map((v) => {
            const live = versions.data?.live === v.number;
            return (
              <li key={v.number} className="flex flex-col gap-2 rounded-md border border-border p-3" data-testid={`version-${v.number}`}>
                <div className="flex items-center gap-2">
                  <span className="text-body-medium text-text">{t('automation.versions.number', { number: v.number })}</span>
                  {live ? <Badge tone="success">{t('automation.versions.live')}</Badge> : null}
                  {v.kind === 'publish' ? null : <span className="ms-auto text-caption text-text-muted">{t(`automation.versionKind.${v.kind}` as MessageKey, { from: v.copiedFrom ?? '' })}</span>}
                </div>
                <p className="text-caption text-text-muted">
                  <Mono className="text-mono-meta">{format.dateTime(new Date(v.publishedAt))}</Mono>
                  {' · '}
                  {v.publishedBy.kind === 'user' ? <PersonName userId={v.publishedBy.id} /> : t(`automation.startedBy.${v.publishedBy.kind === 'workflow' ? 'workflow' : 'app'}` as MessageKey)}
                </p>
                <div className="flex flex-wrap gap-2">
                  {!live ? (
                    <Button size="sm" onClick={() => void rollback(v.number)} data-testid={`rollback-${v.number}`}>
                      <Icon icon={RotateCcw} size="sm" />
                      {t('automation.versions.rollback')}
                    </Button>
                  ) : null}
                  <Button size="sm" variant="ghost" aria-expanded={viewing === v.number} onClick={() => setViewing(viewing === v.number ? null : v.number)} data-testid={`version-view-${v.number}`}>
                    {t('automation.versions.view')}
                  </Button>
                  <Button size="sm" variant="ghost" onClick={() => void restore(v.number)} data-testid={`version-restore-${v.number}`}>
                    {t('automation.versions.restoreDraft')}
                  </Button>
                  {!live && versions.data?.live ? (
                    <Button size="sm" variant="ghost" onClick={() => void compare(v.number)}>
                      {t('automation.versions.compare')}
                    </Button>
                  ) : null}
                </div>
                {viewing === v.number ? (
                  <div className="flex flex-col gap-1 rounded-md bg-surface-subtle p-2 text-caption text-text-secondary" data-testid="version-viewed">
                    {viewed.loading ? <Skeleton className="h-12 w-full" /> : null}
                    {viewed.error ? <ReadNotice title={t('automation.history.readError')} error={viewed.error} /> : null}
                    {viewed.data ? (
                      <>
                        <span className="text-caption-medium text-text">{t('automation.versions.triggers')}</span>
                        {viewed.data.definition.triggers.length === 0 ? <span>{t('automation.history.none')}</span> : null}
                        {viewed.data.definition.triggers.map((tr) => (
                          <span key={tr.id}>{triggerTitle(tr, kinds, t)}</span>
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
                {compared?.number === v.number ? (
                  <div className="flex flex-col gap-1 text-caption text-text-secondary" data-testid="version-compare">
                    {compared.diff.added.length + compared.diff.removed.length + compared.diff.changed.length === 0 ? <span>{t('automation.versions.same')}</span> : null}
                    {compared.diff.added.map((s) => (
                      <span key={`a-${s.stepId}`}>{t('automation.versions.added', { step: s.stepId })}</span>
                    ))}
                    {compared.diff.removed.map((s) => (
                      <span key={`r-${s.stepId}`}>{t('automation.versions.removed', { step: s.stepId })}</span>
                    ))}
                    {compared.diff.changed.map((s) => (
                      <span key={`c-${s.stepId}`}>{t('automation.versions.changed', { step: s.stepId, fields: s.fields.join(', ') })}</span>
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
