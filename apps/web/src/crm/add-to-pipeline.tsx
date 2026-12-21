// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Dialog, DialogContent, FieldRow, Icon, Notice } from '@mados/ui';
import { Link } from '@tanstack/react-router';
import { Target } from 'lucide-react';
import { useEffect, useRef, useState } from 'react';
import { useApi } from '../api/api-context.tsx';
import type { ToolOutput } from '../api/tools.generated.ts';
import { ToolCallError } from '../api/tools.ts';
import { useApp } from '../app-context.tsx';
import { contactKind } from '../records/kinds.ts';
import type { BulkContext } from '../records/list/record-list.tsx';
import type { RecordRow } from '../records/types.ts';
import { undoEntry } from '../records/undo.ts';
import { OPPORTUNITY_READS } from '../opportunities/shared.tsx';
import { PipelinePicker, StagePicker, usePipelines } from '../shared/pipeline-picker.tsx';
import { useToast } from '../shell/toasts.tsx';

const MOST = 1000;
const PAGE = 500;
const IDS_AT_ONCE = 50;
const RUNS_KEY = 'madops.add-to-pipeline.runs';

function selectionRun(selection: string, fresh = false): string {
  try {
    const runs = JSON.parse(window.sessionStorage.getItem(RUNS_KEY) ?? '{}') as Record<string, unknown>;
    const run = runs[selection];
    if (!fresh && typeof run === 'string') return run;
    const next = crypto.randomUUID();
    window.sessionStorage.setItem(RUNS_KEY, JSON.stringify({ ...runs, [selection]: next }));
    return next;
  } catch {
    return 'this-tab';
  }
}

async function operationIdOf(...parts: string[]): Promise<string> {
  const bytes = new Uint8Array(await crypto.subtle.digest('SHA-256', new TextEncoder().encode(parts.join('\n'))));
  const hex = [...bytes.slice(0, 16)].map((b) => b.toString(16).padStart(2, '0')).join('');
  return `${hex.slice(0, 8)}-${hex.slice(8, 12)}-8${hex.slice(13, 16)}-a${hex.slice(17, 20)}-${hex.slice(20, 32)}`;
}
const AT_ONCE = 4;

type Step =
  | { name: 'input' }
  | { name: 'running'; done: number; total: number }
  | { name: 'done'; added: number; entryIds: string[]; skipped: { name: string; reason: string }[] }
  | { name: 'failed'; message: string };

export function AddToPipelineButton({ bulk, subAccountId }: { bulk: BulkContext; subAccountId: string }) {
  const { t } = useApp();
  const [open, setOpen] = useState(false);
  return (
    <>
      <Button variant="ghost" size="sm" onClick={() => setOpen(true)} data-testid="bulk-add-to-pipeline">
        <Icon icon={Target} size="sm" />
        {t('crm.addToPipeline.button')}
      </Button>
      <AddToPipelineDialog bulk={bulk} subAccountId={subAccountId} open={open} onClose={() => setOpen(false)} />
    </>
  );
}

function AddToPipelineDialog({ bulk, subAccountId, open, onClose }: { bulk: BulkContext; subAccountId: string; open: boolean; onClose: () => void }) {
  const { t, format } = useApp();
  const api = useApi();
  const toast = useToast();
  const { pipelines } = usePipelines([], open);
  const [pipelineId, setPipelineId] = useState<string | null>(null);
  const [stageId, setStageId] = useState<string | null>(null);
  const [step, setStep] = useState<Step>({ name: 'input' });
  const alive = useRef(false);
  const pipeline = pipelines.find((p) => p.id === pipelineId) ?? null;
  const firstStage = (id: string | null) => [...(pipelines.find((p) => p.id === id)?.stages ?? [])].sort((a, b) => a.position - b.position)[0]?.id ?? null;

  useEffect(() => {
    alive.current = open;
    if (!open) return;
    setStep({ name: 'input' });
    setPipelineId(null);
    setStageId(null);
  }, [open]);
  useEffect(() => {
    if (!open || pipelineId !== null) return;
    const first = pipelines[0];
    if (first) {
      setPipelineId(first.id);
      setStageId(firstStage(first.id));
    }
  }, [open, pipelines, pipelineId]);

  const selectionKey = (): string => (bulk.ids.length > 0 ? [...bulk.ids].sort().join(',') : JSON.stringify(bulk.selection() ?? null));

  const contacts = async (): Promise<RecordRow[] | 'too-many'> => {
    if (bulk.ids.length > MOST) return 'too-many';
    if (bulk.ids.length > 0) {
      const rows: RecordRow[] = [];
      for (let i = 0; i < bulk.ids.length; i += IDS_AT_ONCE) for (const row of (await api.call('contacts.list', { ids: bulk.ids.slice(i, i + IDS_AT_ONCE), limit: IDS_AT_ONCE })).contacts) rows.push(row);
      return rows;
    }
    const selection = bulk.selection();
    if (!selection || 'ids' in selection) return [];
    const filter = 'matching' in selection ? selection.matching : selection.filter;
    const excluded = new Set('matching' in selection ? selection.excluded : []);
    const rows: RecordRow[] = [];
    let cursor: string | null = null;
    do {
      const page: ToolOutput<'contacts.list'> = await api.call('contacts.list', { filter, limit: PAGE, ...(cursor ? { cursor } : {}) });
      for (const row of page.contacts) if (!excluded.has(row.id)) rows.push(row);
      cursor = page.cursor;
      if (rows.length > MOST) return 'too-many';
    } while (cursor !== null);
    return rows;
  };

  const run = async () => {
    if (!pipelineId || !stageId) return;
    setStep({ name: 'running', done: 0, total: bulk.count });
    let chosen: RecordRow[] | 'too-many';
    try {
      chosen = await contacts();
    } catch (error) {
      setStep({ name: 'failed', message: error instanceof ToolCallError ? error.message : String(error) });
      return;
    }
    if (chosen === 'too-many') {
      setStep({ name: 'failed', message: t('crm.addToPipeline.tooMany', { most: format.number(MOST) }) });
      return;
    }
    const selection = selectionKey();
    const runId = selectionRun(selection);
    const entryIds: string[] = [];
    const skipped: { name: string; reason: string }[] = [];
    let done = 0;
    let next = 0;
    const queue = chosen;
    setStep({ name: 'running', done, total: queue.length });
    const worker = async () => {
      while (alive.current && next < queue.length) {
        const row = queue[next++];
        if (!row) break;
        const name = contactKind.name(row) || t('records.unnamed');
        try {
          const operationId = await operationIdOf('add-to-pipeline', subAccountId, selection, runId, row.id, pipelineId, stageId);
          const made = await api.change('opportunities.create', { name: name.slice(0, 200), pipelineId, stageId, contactId: row.id }, { operationId });
          if (made.entryId !== null) entryIds.push(made.entryId);
        } catch (error) {
          skipped.push({ name, reason: error instanceof ToolCallError ? error.message : String(error) });
        }
        done += 1;
        if (alive.current) setStep({ name: 'running', done, total: queue.length });
      }
    };
    await Promise.all(Array.from({ length: Math.min(AT_ONCE, queue.length) }, worker));
    api.cache.invalidate(...OPPORTUNITY_READS, 'contacts.get');
    if (!alive.current) return;
    setStep({ name: 'done', added: done - skipped.length, entryIds, skipped });
  };

  const close = () => {
    onClose();
    if (step.name === 'done') bulk.clear();
  };

  const undo = async (entryIds: readonly string[]) => {
    try {
      for (const entryId of entryIds) await undoEntry(api, entryId, 'opportunities.create');
      selectionRun(selectionKey(), true);
      api.cache.invalidate(...OPPORTUNITY_READS);
      toast({ message: t('records.undone') });
      onClose();
    } catch (error) {
      toast({ message: error instanceof ToolCallError ? error.message : String(error), tone: 'danger' });
    }
  };

  const where = pipeline ? t('crm.addToPipeline.where', { pipeline: pipeline.name, stage: pipeline.stages.find((s) => s.id === stageId)?.name ?? '' }) : '';
  return (
    <Dialog open={open} onOpenChange={(next) => (next ? undefined : close())}>
      <DialogContent title={t('crm.addToPipeline.title')} closeLabel={t('shell.close')} data-testid="add-to-pipeline-dialog">
        <div className="flex flex-col gap-4">
          {step.name === 'input' ? (
            pipelines.length === 0 ? (
              <p className="text-body text-text-muted">{t('opportunities.noPipelines')}</p>
            ) : (
              <>
                <FieldRow label={t('crm.addToPipeline.pipeline')} htmlFor="add-to-pipeline-pipeline">
                  <PipelinePicker
                    id="add-to-pipeline-pipeline"
                    label={t('crm.addToPipeline.pipeline')}
                    value={pipelineId}
                    onChange={(id) => {
                      setPipelineId(id);
                      setStageId(firstStage(id));
                    }}
                  />
                </FieldRow>
                <FieldRow label={t('crm.addToPipeline.stage')} htmlFor="add-to-pipeline-stage">
                  <StagePicker id="add-to-pipeline-stage" label={t('crm.addToPipeline.stage')} pipelineId={pipelineId} value={stageId} onChange={setStageId} />
                </FieldRow>
                <div className="flex justify-end gap-2">
                  <Button variant="ghost" onClick={onClose}>
                    {t('crm.addToPipeline.cancel')}
                  </Button>
                  <Button variant="primary" disabled={!pipelineId || !stageId} onClick={() => void run()} data-testid="add-to-pipeline-start">
                    {t('crm.addToPipeline.start', { count: format.number(bulk.count) })}
                  </Button>
                </div>
              </>
            )
          ) : null}
          {step.name === 'running' ? (
            <p className="text-body text-text-secondary" role="status" data-testid="add-to-pipeline-progress">
              {t('crm.addToPipeline.running', { done: format.number(step.done), total: format.number(step.total) })}
            </p>
          ) : null}
          {step.name === 'failed' ? <Notice tone="danger" title={t('crm.addToPipeline.failed')} description={step.message} /> : null}
          {step.name === 'done' ? (
            <>
              <p className="text-body text-text" role="status" data-testid="add-to-pipeline-result">
                {t('crm.addToPipeline.added', { count: format.number(step.added), where })}
              </p>
              {step.skipped.length ? (
                <div className="flex flex-col gap-1">
                  <p className="text-body-medium text-text">{t('crm.addToPipeline.skipped', { count: format.number(step.skipped.length) })}</p>
                  <ul className="max-h-48 overflow-y-auto text-small text-text-secondary" data-testid="add-to-pipeline-skipped">
                    {step.skipped.map((s, i) => (
                      <li key={i}>{t('crm.addToPipeline.skippedRow', { name: s.name, reason: s.reason })}</li>
                    ))}
                  </ul>
                </div>
              ) : null}
              <div className="flex flex-wrap justify-end gap-2">
                {step.entryIds.length ? (
                  <Button variant="ghost" onClick={() => void undo(step.entryIds)} data-testid="add-to-pipeline-undo">
                    {t('records.undo')}
                  </Button>
                ) : null}
                {pipeline ? (
                  <Button variant="secondary" asChild>
                    <Link to="/s/$subAccountId/opportunities" params={{ subAccountId }} search={{ pipeline: pipeline.id }}>
                      {t('crm.addToPipeline.open')}
                    </Link>
                  </Button>
                ) : null}
                <Button variant="primary" onClick={close} data-testid="add-to-pipeline-done">
                  {t('crm.import.done')}
                </Button>
              </div>
            </>
          ) : null}
          {step.name === 'failed' ? (
            <div className="flex justify-end">
              <Button variant="primary" onClick={() => setStep({ name: 'input' })}>
                {t('crm.import.back')}
              </Button>
            </div>
          ) : null}
        </div>
      </DialogContent>
    </Dialog>
  );
}
