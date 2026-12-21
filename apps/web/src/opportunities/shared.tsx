// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, DialogContent, Dialog, FieldRow, Notice, Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from '@mados/ui';
import { Link } from '@tanstack/react-router';
import { useEffect, useState } from 'react';
import { useApi, useToolQuery, type Api } from '../api/api-context.tsx';
import type { ToolCallError } from '../api/tools.ts';
import { useApp } from '../app-context.tsx';
import type { OpportunityStatus, PipelineRef } from '../records/kinds.ts';
import { useChange } from '../records/page/side-cards.tsx';
import type { Filter, RecordRow } from '../records/types.ts';
import type { Money } from '../records/values.tsx';
import { useToast } from '../shell/toasts.tsx';

export interface Opportunity extends RecordRow {
  name: string;
  pipelineId: string;
  stageId: string;
  status: OpportunityStatus;
  lostReason?: string | null | undefined;
  value?: Money | undefined;
  contactId: string | null;
  companyId: string | null;
  expectedCloseDate?: string | null | undefined;
  closedOn?: string | null | undefined;
  smartTags?: { id: string; name: string; color: string }[] | undefined;
}

export interface Pipeline extends PipelineRef {
  version: number;
  stages: { id: string; name: string; probability: number | null; position: number }[];
  ownProbability?: boolean | undefined;
}

export interface StageTotal {
  stageId: string;
  count: number;
  total?: Money | undefined;
}

export interface OpportunityPage {
  opportunities: Opportunity[];
  count: number;
  cursor: string | null;
  stages?: StageTotal[];
}

export function usePipelines() {
  return useToolQuery('pipelines.list', {});
}

const STATUS_TONE = { open: 'neutral', won: 'success', lost: 'danger', abandoned: 'warning' } as const;

export function StatusBadge({ status }: { status: OpportunityStatus }) {
  const { t } = useApp();
  return (
    <Badge tone={STATUS_TONE[status]} data-testid="opportunity-status">
      {t(`records.opportunity.status.${status}`)}
    </Badge>
  );
}

export const OPPORTUNITY_READS = ['opportunities.list', 'opportunities.get'] as const;

export interface OneOpen {
  open: { id: string; name: string } | null;
}

export async function oneOpenRefusal(api: Api, error: ToolCallError, contactId: string | null, pipelineId: string, except: string | null): Promise<OneOpen | null> {
  if (error.code !== 'invalid_input' || contactId === null || error.fieldMessage('contactId') === null || !/open Opportunit/i.test(error.message)) return null;
  const filter: Filter = {
    all: [
      { field: 'contactId', op: 'is', value: contactId },
      { field: 'pipelineId', op: 'is', value: pipelineId },
      { field: 'status', op: 'is', value: 'open' },
    ],
  };
  try {
    const page = await api.call('opportunities.list', { filter, limit: 2 });
    const open = page.opportunities.find((o) => o.id !== except) ?? null;
    return { open: open ? { id: open.id, name: open.name } : null };
  } catch {
    return { open: null };
  }
}

export function OneOpenNotice({ refusal, subAccountId }: { refusal: OneOpen; subAccountId: string }) {
  const { t } = useApp();
  return (
    <Notice
      tone="danger"
      data-testid="one-open-refusal"
      title={t('opportunities.oneOpen.title')}
      description={
        <span className="flex flex-col gap-1">
          <span>{t('opportunities.oneOpen.description')}</span>
          {refusal.open ? (
            <Link to="/s/$subAccountId/opportunities/$recordId" params={{ subAccountId, recordId: refusal.open.id }} className="text-text-accent hover:underline" data-testid="one-open-link">
              {t('opportunities.oneOpen.open', { name: refusal.open.name })}
            </Link>
          ) : null}
        </span>
      }
    />
  );
}

export function useOpportunityChanges(after: (result: Opportunity | null) => void) {
  const { t } = useApp();
  const api = useApi();
  const toast = useToast();
  const change = useChange();

  const refresh = (result: Opportunity | null) => {
    api.cache.invalidate(...OPPORTUNITY_READS);
    after(result);
  };

  const move = (opportunity: Opportunity, stage: { id: string; name: string }, pipelineId?: string) =>
    change({
      tool: 'opportunities.move',
      input: { id: opportunity.id, version: opportunity.version, stageId: stage.id, ...(pipelineId && pipelineId !== opportunity.pipelineId ? { pipelineId } : {}) },
      done: t('opportunities.moved', { name: opportunity.name, stage: stage.name }),
      after: refresh,
      onError: () => {
        refresh(null);
        return false;
      },
    });

  const setStatus = (opportunity: Opportunity, status: OpportunityStatus, lostReason?: string, onRefused?: (error: ToolCallError) => boolean) =>
    change({
      tool: 'opportunities.status.set',
      input: { id: opportunity.id, status, ...(lostReason ? { lostReason } : {}) },
      done: t(`opportunities.marked.${status}`, { name: opportunity.name }),
      after: refresh,
      onError: async (error) => {
        if (onRefused?.(error)) return true;
        const oneOpen = await oneOpenRefusal(api, error, opportunity.contactId, opportunity.pipelineId, opportunity.id);
        if (!oneOpen) return false;
        toast({ message: `${t('opportunities.oneOpen.title')}. ${t('opportunities.oneOpen.description')}`, tone: 'danger' });
        return true;
      },
    });

  return { move, setStatus };
}

export function LostDialog({ opportunity, onClose, setStatus }: { opportunity: Opportunity | null; onClose: () => void; setStatus: ReturnType<typeof useOpportunityChanges>['setStatus'] }) {
  const { t } = useApp();
  const [reason, setReason] = useState(NO_REASON);
  const [busy, setBusy] = useState(false);
  const reasons = useToolQuery('opportunities.lost-reasons.list', opportunity ? {} : null).data?.reasons ?? [];

  const save = async () => {
    if (!opportunity) return;
    setBusy(true);
    await setStatus(opportunity, 'lost', reason === NO_REASON ? undefined : reason);
    setBusy(false);
    setReason(NO_REASON);
    onClose();
  };

  return (
    <Dialog open={opportunity !== null} onOpenChange={(open) => (open ? undefined : onClose())}>
      {opportunity ? (
        <DialogContent title={t('opportunities.lost.title', { name: opportunity.name })} closeLabel={t('shell.close')}>
          <form
            className="flex flex-col gap-3"
            data-testid="lost-dialog"
            onSubmit={(e) => {
              e.preventDefault();
              void save();
            }}
          >
            <FieldRow label={t('records.opportunity.field.lostReason')} htmlFor="lost-reason">
              <Select value={reason} onValueChange={setReason}>
                <SelectTrigger id="lost-reason" data-testid="lost-reason">
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  <SelectItem value={NO_REASON}>{t('opportunities.lost.noReason')}</SelectItem>
                  {reasons.map((r) => (
                    <SelectItem key={r} value={r}>
                      {r}
                    </SelectItem>
                  ))}
                </SelectContent>
              </Select>
            </FieldRow>
            <div className="flex justify-end gap-2">
              <Button type="button" variant="ghost" onClick={onClose}>
                {t('records.cancel')}
              </Button>
              <Button type="submit" variant="primary" disabled={busy} data-testid="lost-confirm">
                {t('opportunities.lost.confirm')}
              </Button>
            </div>
          </form>
        </DialogContent>
      ) : null}
    </Dialog>
  );
}

const NO_REASON = '__none__';

export function StatusButtons({ opportunity, onLost, setStatus }: { opportunity: Opportunity; onLost: () => void; setStatus: ReturnType<typeof useOpportunityChanges>['setStatus'] }) {
  const { t } = useApp();
  if (opportunity.status !== 'open') {
    return (
      <Button onClick={() => void setStatus(opportunity, 'open')} data-testid="reopen">
        {t('opportunities.reopen')}
      </Button>
    );
  }
  return (
    <>
      <Button variant="primary" onClick={() => void setStatus(opportunity, 'won')} data-testid="mark-won">
        {t('opportunities.won')}
      </Button>
      <Button onClick={onLost} data-testid="mark-lost">
        {t('opportunities.lost')}
      </Button>
    </>
  );
}

export function BulkLostReason({ field, value, onChange }: { field: string; value: unknown; onChange: (sent: unknown) => void }) {
  const { t } = useApp();
  const [reason, setReason] = useState(NO_REASON);
  const lost = field === 'status' && value === 'lost';
  const reasons = useToolQuery('opportunities.lost-reasons.list', lost ? {} : null).data?.reasons ?? [];
  useEffect(() => {
    onChange(lost && reason !== NO_REASON ? { status: 'lost', lostReason: reason } : undefined);
  }, [lost, reason, onChange]);
  if (!lost) return null;
  return (
    <FieldRow label={t('records.opportunity.field.lostReason')} htmlFor="bulk-lost-reason">
      <Select value={reason} onValueChange={setReason}>
        <SelectTrigger id="bulk-lost-reason" data-testid="bulk-lost-reason">
          <SelectValue />
        </SelectTrigger>
        <SelectContent>
          <SelectItem value={NO_REASON}>{t('opportunities.lost.noReason')}</SelectItem>
          {reasons.map((r) => (
            <SelectItem key={r} value={r}>
              {r}
            </SelectItem>
          ))}
        </SelectContent>
      </Select>
    </FieldRow>
  );
}
