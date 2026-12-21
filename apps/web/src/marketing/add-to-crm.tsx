// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Dialog, DialogContent, Label, Notice, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Switch } from '@mados/ui';
import { useState } from 'react';
import { useApi, useToolQuery } from '../api/api-context.tsx';
import { useApp } from '../app-context.tsx';
import { errorOf } from '../money/common.tsx';
import { useToast } from '../shell/toasts.tsx';
import { PROSPECT_READS } from './prospecting.tsx';

const PER_CALL = 100;
const FIRST = 'first';

export interface AddToCrmProps {
  open: boolean;
  prospects: readonly { id: string; name: string }[];
  onClose: () => void;
  onDone?: (contacts: ReadonlyMap<string, string | null>) => void;
}

export function AddToCrmDialog({ open, prospects, onClose, onDone }: AddToCrmProps) {
  const { t, format } = useApp();
  const api = useApi();
  const toast = useToast();
  const pipelines = useToolQuery('pipelines.list', open ? {} : null);
  const list = pipelines.data?.pipelines ?? [];
  const [withOpportunity, setWithOpportunity] = useState(false);
  const [pipelineId, setPipelineId] = useState('');
  const [stageId, setStageId] = useState(FIRST);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [skipped, setSkipped] = useState<string[]>([]);
  const [added, setAdded] = useState<ReadonlyMap<string, string | null> | null>(null);
  const pipeline = list.find((p) => p.id === pipelineId);
  const names = new Map(prospects.map((p) => [p.id, p.name]));
  const close = (contacts: ReadonlyMap<string, string | null> | null) => {
    if (contacts !== null) onDone?.(contacts);
    setSkipped([]);
    setAdded(null);
    setError(null);
    onClose();
  };

  const add = async () => {
    setBusy(true);
    setError(null);
    setSkipped([]);
    const counts = { added: 0, already: 0, skipped: 0 };
    const why: string[] = [];
    const contacts = new Map<string, string | null>();
    const opportunity = withOpportunity && pipelineId ? { pipelineId, ...(stageId === FIRST ? {} : { stageId }) } : undefined;
    try {
      for (let i = 0; i < prospects.length; i += PER_CALL) {
        const prospectIds = prospects.slice(i, i + PER_CALL).map((p) => p.id);
        const { data } = await api.change('prospects.add-to-crm', { prospectIds, ...(opportunity ? { opportunity } : {}) });
        for (const r of data.results) {
          contacts.set(r.prospectId, r.contactId);
          if (r.outcome === 'created' || r.outcome === 'matched') counts.added += 1;
          else if (r.outcome === 'already') counts.already += 1;
          else {
            counts.skipped += 1;
            why.push(t('marketing.prospects.crm.skippedWhy', { name: names.get(r.prospectId) ?? r.prospectId, reason: r.reason ?? '' }));
          }
        }
      }
    } catch (caught) {
      setError(errorOf(caught).message);
      setBusy(false);
      api.cache.invalidate(...PROSPECT_READS);
      return;
    }
    setBusy(false);
    api.cache.invalidate(...PROSPECT_READS);
    toast({ message: t('marketing.prospects.crm.done', { added: format.number(counts.added), already: format.number(counts.already), skipped: format.number(counts.skipped) }) });
    if (why.length === 0) {
      close(contacts);
      return;
    }
    setSkipped(why);
    setAdded(contacts);
  };

  return (
    <Dialog open={open} onOpenChange={(o) => (o ? null : close(added))}>
      <DialogContent title={t('marketing.prospects.crm.title', { count: format.number(prospects.length) })} closeLabel={t('shell.close')} data-testid="add-to-crm-dialog">
        <form
          className="flex flex-col gap-3"
          onSubmit={(e) => {
            e.preventDefault();
            void add();
          }}
        >
          <label className="flex items-center gap-2 text-body text-text">
            <Switch checked={withOpportunity} onCheckedChange={setWithOpportunity} data-testid="add-to-crm-opportunity" />
            {t('marketing.prospects.crm.withOpportunity')}
          </label>
          {withOpportunity ? (
            <div className="grid gap-3 sm:grid-cols-2">
              <div className="flex flex-col gap-1">
                <Label htmlFor="add-to-crm-pipeline">{t('marketing.prospects.crm.pipeline')}</Label>
                <Select
                  value={pipelineId}
                  onValueChange={(v) => {
                    setPipelineId(v);
                    setStageId(FIRST);
                  }}
                >
                  <SelectTrigger id="add-to-crm-pipeline" data-testid="add-to-crm-pipeline">
                    <SelectValue placeholder={t('marketing.prospects.crm.pickPipeline')} />
                  </SelectTrigger>
                  <SelectContent>
                    {list.map((p) => (
                      <SelectItem key={p.id} value={p.id}>
                        {p.name}
                      </SelectItem>
                    ))}
                  </SelectContent>
                </Select>
              </div>
              <div className="flex flex-col gap-1">
                <Label htmlFor="add-to-crm-stage">{t('marketing.prospects.crm.stage')}</Label>
                <Select value={stageId} onValueChange={setStageId} disabled={!pipeline}>
                  <SelectTrigger id="add-to-crm-stage" data-testid="add-to-crm-stage">
                    <SelectValue />
                  </SelectTrigger>
                  <SelectContent>
                    <SelectItem value={FIRST}>{t('marketing.prospects.crm.firstStage')}</SelectItem>
                    {(pipeline?.stages ?? []).map((s) => (
                      <SelectItem key={s.id} value={s.id}>
                        {s.name}
                      </SelectItem>
                    ))}
                  </SelectContent>
                </Select>
              </div>
            </div>
          ) : null}
          {error ? <Notice tone="danger" title={error} data-testid="add-to-crm-error" /> : null}
          {skipped.length > 0 ? (
            <div className="flex flex-col gap-2" data-testid="add-to-crm-skipped">
              <Notice tone="warning" title={t('marketing.prospects.crm.skipped')} />
              <ul className="flex max-h-48 flex-col gap-1 overflow-y-auto text-body text-text-secondary">
                {skipped.map((line) => (
                  <li key={line}>{line}</li>
                ))}
              </ul>
            </div>
          ) : null}
          <div className="flex justify-end gap-2">
            {skipped.length > 0 ? (
              <Button type="button" onClick={() => close(added)} data-testid="add-to-crm-close">
                {t('shell.close')}
              </Button>
            ) : (
              <Button variant="primary" type="submit" disabled={busy || prospects.length === 0 || (withOpportunity && !pipelineId)} data-testid="add-to-crm-run">
                {t('marketing.prospects.crm.add')}
              </Button>
            )}
          </div>
        </form>
      </DialogContent>
    </Dialog>
  );
}
