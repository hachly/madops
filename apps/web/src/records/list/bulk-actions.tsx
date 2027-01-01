// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Checkbox, DialogContent, Dialog, FieldRow, Input, Notice, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Textarea } from '@mados/ui';
import { useEffect, useRef, useState, type CSSProperties } from 'react';
import { DateTimeInput } from '../../shared/date-input.tsx';
import { useApi, type Api } from '../../api/api-context.tsx';
import type { ToolOutput } from '../../api/tools.generated.ts';
import { errorOf, newOperationId, ToolCallError } from '../../api/tools.ts';
import { useApp } from '../../app-context.tsx';
import { kindWord, sharedTool } from '../kinds.ts';
import { Editable } from '../page/editable.tsx';
import { isLinkedKey } from './linked-fields.ts';
import type { BulkAction, ListSelection, RecordKindConfig, RecordRow, Selection, SelectionWithExclusions } from '../types.ts';
import { fieldKey, isEmpty, type FieldRef } from '../values.tsx';
import { useToast } from '../../shell/toasts.tsx';
import { InTheWayList, inTheWay } from '../../shared/in-the-way.tsx';
import { PersonPicker } from '../../shared/people.tsx';
import { ListedPicker, PUBLISHED_WORKFLOWS } from '../../shared/listed-picker.tsx';

const BLANK_ROW: RecordRow = { id: '', version: 0, ownerId: null, followerIds: [], tags: [], fields: {}, createdAt: '', deletedAt: null };

function chosenRow(ref: FieldRef, value: unknown): RecordRow {
  return ref.source === 'standard' ? { ...BLANK_ROW, [ref.field.key]: value } : { ...BLANK_ROW, fields: { [ref.field.key]: value } };
}

export function settable(ref: FieldRef): boolean {
  if (ref.source === 'standard') return ref.field.bulk === true;
  return !isLinkedKey(ref.field.key) && ref.field.type !== 'calculated' && ref.field.type !== 'file';
}

export type BulkJob = ToolOutput<'records.bulk.get'>;

export type BulkChoice = 'tags.add' | 'tags.remove' | 'owner.me' | 'owner' | 'field' | 'review' | 'delete' | 'send' | 'enrol';

export async function matchingIds(api: Api, kind: RecordKindConfig, selection: SelectionWithExclusions, action?: BulkAction) {
  const { recordIds } = await api.call(sharedTool(kind, 'records.bulk.preview'), {
    ...(kind.sharedTools ? {} : { kind: kind.kind }),
    selection: { filter: selection.matching },
    action,
    withIds: true,
  });
  const excluded = new Set(selection.excluded);
  return (recordIds ?? []).filter((id) => !excluded.has(id));
}

function WorkflowSelect({ value, onChange }: { value: string; onChange: (id: string) => void }) {
  const { t } = useApp();
  return (
    <FieldRow label={t('records.bulk.workflow')} htmlFor="bulk-workflow">
      <ListedPicker of={PUBLISHED_WORKFLOWS} id="bulk-workflow" label={t('records.bulk.workflow')} value={value || null} onChange={(id) => onChange(id ?? '')} empty={t('records.bulk.noWorkflows')} testId="bulk-workflow" />
    </FieldRow>
  );
}

type Step =
  | { name: 'input' }
  | { name: 'counting' }
  | { name: 'confirm'; count: number }
  | { name: 'approval'; approvalId: string; status: string }
  | { name: 'running'; job: BulkJob }
  | { name: 'done'; job: BulkJob; reasons: { reason: string; count: number }[] }
  | { name: 'ahead'; lines: string[]; changed: boolean }
  | { name: 'failed'; message: string };

export interface BulkDialogProps {
  kind: RecordKindConfig;
  choice: BulkChoice | null;
  selection: ListSelection | null;
  onClose: (finished: BulkJob | null) => void;
  fields?: readonly FieldRef[];
  labelOf?: (ref: FieldRef) => string;
}

const POLL_MS = 800;
interface Drip {
  on: boolean;
  size: number;
  every: number;
  unit: 'hours' | 'days';
  startAt: string | null;
}
const NO_DRIP: Drip = { on: false, size: 25, every: 1, unit: 'days', startAt: null };
function dripInput(drip: Drip): { batch?: { size: number; everyMinutes: number }; startAt?: string } {
  if (!drip.on) return {};
  return { batch: { size: Math.max(1, drip.size), everyMinutes: Math.max(1, drip.every) * (drip.unit === 'days' ? 1440 : 60) }, ...(drip.startAt ? { startAt: drip.startAt } : {}) };
}

export function BulkDialog({ kind, choice, selection, onClose, fields = [], labelOf }: BulkDialogProps) {
  const { t, format } = useApp();
  const api = useApi();
  const toast = useToast();
  const [step, setStep] = useState<Step>({ name: 'input' });
  const [tag, setTag] = useState('');
  const [channel, setChannel] = useState<'sms' | 'email'>('sms');
  const [subject, setSubject] = useState('');
  const [body, setBody] = useState('');
  const [workflowId, setWorkflowId] = useState('');
  const [ownerId, setOwnerId] = useState<string | null>(null);
  const [fieldKeyChosen, setFieldKeyChosen] = useState('');
  const [fieldValue, setFieldValue] = useState<unknown>(null);
  const [sent, setSent] = useState<unknown>(undefined);
  const Extra = kind.bulkExtra;
  const [clearing, setClearing] = useState(false);
  const [drip, setDrip] = useState<Drip>(NO_DRIP);
  const editable = fields.filter(settable);
  const found = editable.find((ref) => fieldKey(ref) === fieldKeyChosen);
  const chosenField: FieldRef | undefined = found?.source === 'standard' ? { source: 'standard', field: { ...found.field, editable: true } } : found;
  const operation = useRef(newOperationId());
  const previewed = useRef<{ selection: Selection; action: BulkAction } | null>(null);
  const many = kindWord(t, kind, 'many');

  useEffect(() => {
    if (!choice) return;
    operation.current = newOperationId();
    previewed.current = null;
    setTag('');
    setOwnerId(null);
    setFieldKeyChosen('');
    setFieldValue(null);
    setSent(undefined);
    setClearing(false);
    setDrip(NO_DRIP);
    if (choice === 'tags.add' || choice === 'tags.remove' || choice === 'send' || choice === 'enrol' || choice === 'owner' || choice === 'field') setStep({ name: 'input' });
    else void preview(choice === 'delete' ? { type: 'delete' } : choice === 'review' ? { type: 'review-request' } : { type: 'update', field: 'ownerId', value: api.session.userId });
  }, [choice]);

  async function preview(next: BulkAction) {
    if (!selection) return;
    const id = operation.current;
    setStep({ name: 'counting' });
    try {
      let chosen: Selection;
      let count: number;
      const matching = 'matching' in selection ? selection : next.type === 'delete' && 'filter' in selection ? { matching: selection.filter, excluded: [] } : null;
      if (matching) {
        chosen = { ids: await matchingIds(api, kind, matching, next) };
        count = chosen.ids.length;
      } else {
        chosen = selection as Selection;
        const result = await api.call(sharedTool(kind, 'records.bulk.preview'), { ...(kind.sharedTools ? {} : { kind: kind.kind }), selection: chosen, action: next });
        count = result.count;
      }
      if (id !== operation.current) return;
      previewed.current = { selection: chosen, action: next };
      setStep({ name: 'confirm', count });
    } catch (error) {
      if (id === operation.current) setStep({ name: 'failed', message: (error as Error).message });
    }
  }

  async function poll(job: BulkJob) {
    let current = job;
    setStep({ name: 'running', job: current });
    while (current.status === 'queued' || current.status === 'running' || current.status === 'waiting') {
      await new Promise((resolve) => setTimeout(resolve, POLL_MS));
      current = await api.call(sharedTool(kind, 'records.bulk.get'), { id: current.id });
      setStep({ name: 'running', job: current });
    }
    current = await api.call(sharedTool(kind, 'records.bulk.get'), { id: current.id, results: true }).catch(() => current);
    const counts = new Map<string, number>();
    for (const r of current.results ?? []) if ((r.outcome === 'skipped' || r.outcome === 'failed') && r.reason) counts.set(r.reason, (counts.get(r.reason) ?? 0) + 1);
    const reasons = [...counts].map(([reason, count]) => ({ reason, count })).sort((a, b) => b.count - a.count).slice(0, 5);
    setStep({ name: 'done', job: current, reasons });
  }

  async function start(approvalId?: string) {
    if (!previewed.current) return;
    try {
      const job = await api.call(
        sharedTool(kind, 'records.bulk.start'),
        { ...(kind.sharedTools ? {} : { kind: kind.kind }), ...previewed.current, ...(choice === 'review' ? dripInput(drip) : {}) },
        { operationId: operation.current, ...(approvalId ? { approvalId } : {}) },
      );
      if (choice === 'review' && drip.on) setStep({ name: 'done', job, reasons: [] });
      else await poll(job);
    } catch (error) {
      if (error instanceof ToolCallError && error.code === 'approval_required' && error.body.approval) {
        await waitForApproval(error.body.approval.id);
        return;
      }
      const lines = error instanceof ToolCallError ? inTheWay(error, 'action.appointments') : null;
      setStep(lines && previewed.current.action.type === 'delete' ? { name: 'ahead', lines, changed: previewed.current.action.appointments !== undefined } : { name: 'failed', message: (error as Error).message });
    }
  }

  function choose(appointments: 'cancel' | 'keep', appointmentsShown?: string[]) {
    if (!previewed.current) return;
    previewed.current = { ...previewed.current, action: { type: 'delete', appointments, ...(appointmentsShown ? { appointmentsShown } : {}) } };
    operation.current = newOperationId();
    setStep({ name: 'counting' });
    void start();
  }

  async function waitForApproval(approvalId: string) {
    for (;;) {
      const approval = await api.call('approvals.get', { id: approvalId });
      setStep({ name: 'approval', approvalId, status: approval.status });
      if (approval.status === 'approved') return start(approvalId);
      if (approval.status !== 'waiting') return;
      await new Promise((resolve) => setTimeout(resolve, POLL_MS * 3));
    }
  }

  const title =
    choice === 'tags.add'
      ? t('records.bulk.addTag')
      : choice === 'tags.remove'
        ? t('records.bulk.removeTag')
        : choice === 'owner.me'
          ? t('records.bulk.assignToMe')
          : choice === 'owner'
            ? t('records.bulk.assignOwner')
            : choice === 'field'
              ? t('records.bulk.editField')
              : choice === 'review'
                ? t('records.bulk.requestReview')
          : choice === 'send'
            ? t('records.bulk.send')
            : choice === 'enrol'
              ? t('records.bulk.enrol')
              : t('records.bulk.delete');
  const confirmKey = choice === 'delete' ? 'records.bulk.confirmDelete' : choice === 'review' ? 'records.bulk.confirmReview' : (choice === 'owner' || choice === 'field') && clearing ? 'records.bulk.confirmClear' : choice === 'send' ? 'records.bulk.confirmSend' : choice === 'enrol' ? 'records.bulk.confirmEnrol' : 'records.bulk.confirm';
  const sendReady = body.trim() !== '' && (channel === 'sms' || subject.trim() !== '');

  const finish = () => onClose(step.name === 'done' ? step.job : null);

  return (
    <Dialog open={choice !== null} onOpenChange={(open) => (open ? null : finish())}>
      <DialogContent title={title} closeLabel={t('shell.close')} data-testid="bulk-dialog">
        {step.name === 'input' && choice === 'send' ? (
          <form
            className="flex flex-col gap-3"
            onSubmit={(e) => {
              e.preventDefault();
              if (sendReady) void preview({ type: 'send', channel, body, ...(channel === 'email' ? { subject: subject.trim() } : {}) });
            }}
          >
            <FieldRow label={t('records.bulk.channel')} htmlFor="bulk-channel">
              <Select value={channel} onValueChange={(next) => setChannel(next === 'email' ? 'email' : 'sms')}>
                <SelectTrigger id="bulk-channel" className="w-full" data-testid="bulk-channel">
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  <SelectItem value="sms">{t('records.bulk.channel.sms')}</SelectItem>
                  <SelectItem value="email">{t('records.bulk.channel.email')}</SelectItem>
                </SelectContent>
              </Select>
            </FieldRow>
            {channel === 'email' ? (
              <FieldRow label={t('records.bulk.subject')} htmlFor="bulk-subject">
                <Input id="bulk-subject" value={subject} onChange={(e) => setSubject(e.target.value)} />
              </FieldRow>
            ) : null}
            <FieldRow label={t('records.bulk.message')} htmlFor="bulk-body">
              <Textarea id="bulk-body" rows={5} value={body} onChange={(e) => setBody(e.target.value)} data-testid="bulk-body" />
            </FieldRow>
            <p className="text-small text-text-muted">{t('records.bulk.mergeHint')}</p>
            <div className="flex justify-end gap-2">
              <Button variant="primary" type="submit" disabled={!sendReady}>
                {t('records.bulk.next')}
              </Button>
            </div>
          </form>
        ) : step.name === 'input' && choice === 'owner' ? (
          <form
            className="flex flex-col gap-3"
            onSubmit={(e) => {
              e.preventDefault();
              if (ownerId !== null || clearing) void preview({ type: 'update', field: 'ownerId', value: clearing ? null : ownerId });
            }}
          >
            <PersonPicker id="bulk-owner" label={t('records.field.owner')} value={clearing ? null : ownerId} onChange={setOwnerId} placeholder={t('records.bulk.pickOwner')} disabled={clearing} />
            <label className="flex items-center gap-2 text-body text-text">
              <Checkbox checked={clearing} onCheckedChange={(next) => setClearing(next === true)} data-testid="bulk-owner-clear" />
              {t('records.bulk.ownerClear')}
            </label>
            <div className="flex justify-end gap-2">
              <Button variant="primary" type="submit" disabled={ownerId === null && !clearing} data-testid="bulk-owner-next">
                {t('records.bulk.next')}
              </Button>
            </div>
          </form>
        ) : step.name === 'input' && choice === 'field' ? (
          <form
            className="flex flex-col gap-3"
            onSubmit={(e) => {
              e.preventDefault();
              if (chosenField && (clearing || !isEmpty(fieldValue))) void preview({ type: 'update', field: fieldKey(chosenField), value: clearing ? null : (sent ?? fieldValue) });
            }}
          >
            <FieldRow label={t('records.bulk.field')} htmlFor="bulk-field">
              <Select
                value={fieldKeyChosen}
                onValueChange={(next) => {
                  setFieldKeyChosen(next);
                  setFieldValue(null);
                  setSent(undefined);
                }}
              >
                <SelectTrigger id="bulk-field" className="w-full" data-testid="bulk-field">
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  {editable.map((ref) => (
                    <SelectItem key={fieldKey(ref)} value={fieldKey(ref)}>
                      {labelOf ? labelOf(ref) : fieldKey(ref)}
                    </SelectItem>
                  ))}
                </SelectContent>
              </Select>
            </FieldRow>
            {chosenField ? (
              <FieldRow label={t('records.bulk.newValue')} htmlFor="bulk-field-value">
                <Editable key={fieldKey(chosenField)} of={chosenField} row={chosenRow(chosenField, fieldValue)} id="bulk-field-value" label={t('records.bulk.newValue')} onSave={(next) => {
                    setFieldValue(next);
                    setSent(undefined);
                  }} invalid={false} form />
              </FieldRow>
            ) : null}
            {chosenField && Extra && !clearing ? <Extra field={fieldKey(chosenField)} value={fieldValue} onChange={setSent} /> : null}
            {chosenField ? (
              <label className="flex items-center gap-2 text-body text-text">
                <Checkbox checked={clearing} onCheckedChange={(next) => setClearing(next === true)} data-testid="bulk-field-clear" />
                {t('records.bulk.fieldClear')}
              </label>
            ) : null}
            <div className="flex justify-end gap-2">
              <Button variant="primary" type="submit" disabled={!chosenField} data-testid="bulk-field-next">
                {t('records.bulk.next')}
              </Button>
            </div>
          </form>
        ) : step.name === 'input' && choice === 'enrol' ? (
          <form
            className="flex flex-col gap-3"
            onSubmit={(e) => {
              e.preventDefault();
              if (workflowId) void preview({ type: 'enrol', workflowId });
            }}
          >
            <WorkflowSelect value={workflowId} onChange={setWorkflowId} />
            <div className="flex justify-end gap-2">
              <Button variant="primary" type="submit" disabled={!workflowId}>
                {t('records.bulk.next')}
              </Button>
            </div>
          </form>
        ) : step.name === 'input' ? (
          <form
            className="flex flex-col gap-3"
            onSubmit={(e) => {
              e.preventDefault();
              if (tag.trim() && choice) void preview({ type: choice === 'tags.add' ? 'tags.add' : 'tags.remove', tags: [tag.trim()] });
            }}
          >
            <Input autoFocus aria-label={t('records.bulk.tagName')} placeholder={t('records.bulk.tagName')} value={tag} onChange={(e) => setTag(e.target.value)} />
            <div className="flex justify-end gap-2">
              <Button variant="primary" type="submit" disabled={!tag.trim()}>
                {t('records.bulk.next')}
              </Button>
            </div>
          </form>
        ) : null}
        {step.name === 'counting' ? <p className="text-body text-text-muted">{t('records.bulk.counting')}</p> : null}
        {step.name === 'confirm' ? (
          <div className="flex flex-col gap-3">
            <p className="text-body text-text" data-testid="bulk-preview">
              {t(confirmKey, { count: format.number(step.count), records: many })}
            </p>
            {choice === 'review' ? <DripFields drip={drip} onChange={setDrip} count={step.count} /> : null}
            <div className="flex justify-end gap-2">
              <Button variant="ghost" onClick={finish}>
                {t('records.cancel')}
              </Button>
              <Button variant={choice === 'delete' ? 'danger' : 'primary'} disabled={step.count === 0} onClick={() => void start()} data-testid="bulk-confirm">
                {title}
              </Button>
            </div>
          </div>
        ) : null}
        {step.name === 'ahead' ? (
          <div className="flex flex-col gap-3">
            <p className="text-body text-text-secondary">{t('records.bulk.ahead')}</p>
            <InTheWayList lines={step.lines} changed={step.changed} />
            <div className="flex flex-wrap justify-end gap-2">
              <Button onClick={() => choose('keep')} data-testid="bulk-ahead-keep">
                {t('records.bulk.ahead.keep')}
              </Button>
              <Button variant="danger" onClick={() => choose('cancel', step.lines)} data-testid="bulk-ahead-cancel">
                {t('records.ahead.cancel')}
              </Button>
            </div>
          </div>
        ) : null}
        {step.name === 'approval' ? (
          <Notice
            tone={step.status === 'waiting' ? 'info' : 'danger'}
            title={step.status === 'waiting' ? t('records.bulk.approvalWaiting') : t('records.bulk.approvalRefused', { status: step.status })}
            description={t('records.bulk.approvalDescription')}
          />
        ) : null}
        {step.name === 'running' || step.name === 'done' ? (
          <div className="flex flex-col gap-3">
            <div className="h-progress w-full overflow-hidden rounded-2xs bg-chip" role="progressbar" aria-valuenow={Math.round(step.job.progress)} aria-valuemin={0} aria-valuemax={100}>
              <div className="h-full w-(--progress) bg-accent" style={{ '--progress': `${step.job.progress}%` } as CSSProperties} />
            </div>
            <p className="font-mono text-mono text-text-secondary" data-testid="bulk-results">
              {t('records.bulk.results', {
                done: format.number(step.job.done),
                skipped: format.number(step.job.skipped),
                failed: format.number(step.job.failed),
                total: format.number(step.job.total),
              })}
            </p>
            {step.name === 'done' && step.job.batch && step.job.status !== 'finished' && step.job.status !== 'cancelled' ? (
              <p className="text-small text-text-secondary" data-testid="bulk-drip-started">
                {t('records.bulk.drip.started', { size: format.number(step.job.batch.size), every: dripEvery(t, step.job.batch.everyMinutes) })}
              </p>
            ) : null}
            {step.name === 'done' && step.reasons.length ? (
              <ul className="flex flex-col gap-1 text-small text-text-secondary" data-testid="bulk-reasons">
                {step.reasons.map((r) => (
                  <li key={r.reason}>{t('records.bulk.reason', { count: format.number(r.count), reason: r.reason })}</li>
                ))}
              </ul>
            ) : null}
            <div className="flex justify-end gap-2">
              {step.name === 'running' ? (
                <Button variant="ghost" onClick={() => void api.call(sharedTool(kind, 'records.bulk.cancel'), { id: step.job.id }).catch((caught) => toast({ message: errorOf(caught).message, tone: 'danger' }))}>
                  {t('records.bulk.cancelJob')}
                </Button>
              ) : (
                <Button variant="primary" onClick={finish}>
                  {t('records.bulk.close')}
                </Button>
              )}
            </div>
          </div>
        ) : null}
        {step.name === 'failed' ? <Notice tone="danger" title={t('records.bulk.failed')} description={step.message} /> : null}
      </DialogContent>
    </Dialog>
  );
}

function dripEvery(t: ReturnType<typeof useApp>['t'], minutes: number): string {
  if (minutes % 1440 === 0) return t('records.bulk.drip.everyDays', { count: minutes / 1440 });
  if (minutes % 60 === 0) return t('records.bulk.drip.everyHours', { count: minutes / 60 });
  return t('records.bulk.drip.everyMinutes', { count: minutes });
}

function DripFields({ drip, onChange, count }: { drip: Drip; onChange: (drip: Drip) => void; count: number }) {
  const { t, format, prefs } = useApp();
  const set = (patch: Partial<Drip>) => onChange({ ...drip, ...patch });
  const batches = Math.ceil(count / Math.max(1, drip.size));
  return (
    <div className="flex flex-col gap-3 rounded-md border border-border p-3" data-testid="bulk-drip">
      <label className="flex items-center gap-2 text-body text-text">
        <Checkbox checked={drip.on} onCheckedChange={(on) => set({ on: on === true })} data-testid="bulk-drip-on" />
        {t('records.bulk.drip.on')}
      </label>
      {drip.on ? (
        <>
          <div className="flex flex-wrap items-end gap-3">
            <FieldRow label={t('records.bulk.drip.size')} htmlFor="bulk-drip-size">
              <Input id="bulk-drip-size" className="w-28" type="number" min={1} max={100000} value={drip.size} onChange={(e) => set({ size: Math.max(1, Math.round(Number(e.target.value) || 1)) })} data-testid="bulk-drip-size" />
            </FieldRow>
            <FieldRow label={t('records.bulk.drip.every')} htmlFor="bulk-drip-every">
              <Input id="bulk-drip-every" className="w-24" type="number" min={1} max={366} value={drip.every} onChange={(e) => set({ every: Math.max(1, Math.round(Number(e.target.value) || 1)) })} data-testid="bulk-drip-every" />
            </FieldRow>
            <Select value={drip.unit} onValueChange={(v) => set({ unit: v === 'hours' ? 'hours' : 'days' })}>
              <SelectTrigger className="w-32" aria-label={t('records.bulk.drip.unit')} data-testid="bulk-drip-unit">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                <SelectItem value="hours">{t('records.bulk.drip.hours')}</SelectItem>
                <SelectItem value="days">{t('records.bulk.drip.days')}</SelectItem>
              </SelectContent>
            </Select>
            <FieldRow label={t('records.bulk.drip.start')} htmlFor="bulk-drip-start">
              <DateTimeInput id="bulk-drip-start" zone={prefs.timeZone} value={drip.startAt} onChange={(startAt) => set({ startAt })} data-testid="bulk-drip-start" />
            </FieldRow>
          </div>
          <p className="text-small text-text-secondary">{t('records.bulk.drip.summary', { batches: format.number(batches), size: format.number(Math.max(1, drip.size)) })}</p>
        </>
      ) : null}
    </div>
  );
}
