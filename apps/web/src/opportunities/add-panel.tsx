// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, Dialog, DialogContent, Icon, Notice, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Skeleton } from '@mados/ui';
import { ArrowDown, ArrowUp, X } from 'lucide-react';
import { useState } from 'react';
import { useToolQuery } from '../api/api-context.tsx';
import type { ToolCallError } from '../api/tools.ts';
import { useApp } from '../app-context.tsx';
import type { MessageKey } from '../i18n/translator.ts';
import type { CustomField } from '../records/types.ts';
import { useSettingsChange } from '../settings/access.tsx';

export interface AddPanel {
  pipelineId: string;
  fields: { key: string; required: boolean }[];
}

export const FIXED = new Set(['name', 'pipelineId', 'stageId', 'contactId']);
export const STANDARD = ['status', 'value', 'ownerId', 'followerIds', 'companyId', 'source', 'expectedCloseDate', 'tags'] as const;
export type StandardKey = (typeof STANDARD)[number];

export const PANEL_READS = ['opportunities.add-panel.get'] as const;

const isStandard = (key: string): key is StandardKey => (STANDARD as readonly string[]).includes(key);

export function useFieldName(custom: readonly CustomField[]): (key: string) => string {
  const { t } = useApp();
  return (key) => (isStandard(key) ? t(`opportunities.panel.field.${key}` as MessageKey) : (custom.find((f) => f.key === key)?.name ?? key));
}

export function usePanel(pipelineId: string | null): { fields: AddPanel['fields']; custom: CustomField[]; loading: boolean } {
  const panel = useToolQuery('opportunities.add-panel.get', pipelineId ? { pipelineId } : null);
  const custom = useToolQuery('custom-fields.list', pipelineId ? { kind: 'opportunity' } : null);
  return { fields: (panel.data?.fields ?? []).filter((f) => !FIXED.has(f.key)), custom: custom.data?.fields ?? [], loading: panel.data === undefined && panel.error === null };
}

export function AddPanelDialog({ pipeline, onClose }: { pipeline: { id: string; name: string }; onClose: () => void }) {
  const { t } = useApp();
  const { change } = useSettingsChange();
  const panel = useToolQuery('opportunities.add-panel.get', { pipelineId: pipeline.id });
  const customRead = useToolQuery('custom-fields.list', { kind: 'opportunity' });
  const custom = customRead.data?.fields ?? [];
  const nameOf = useFieldName(custom);
  const [draft, setDraft] = useState<AddPanel['fields'] | null>(null);
  const [error, setError] = useState<ToolCallError | null>(null);
  const [busy, setBusy] = useState(false);
  const fields = draft ?? (panel.data?.fields ?? []).filter((f) => !FIXED.has(f.key));
  const offered = [...STANDARD, ...custom.filter((f) => f.type !== 'calculated' && f.type !== 'file').map((f) => f.key)].filter((key) => !fields.some((f) => f.key === key));
  const move = (index: number, by: -1 | 1) => {
    const next = [...fields];
    const [item] = next.splice(index, 1);
    if (item) next.splice(index + by, 0, item);
    setDraft(next);
  };
  const save = async () => {
    setError(null);
    setBusy(true);
    const done = await change({
      tool: 'opportunities.add-panel.set',
      input: { pipelineId: pipeline.id, fields: ['name', ...fields.map((f) => f.key)] },
      refresh: PANEL_READS,
      done: () => t('opportunities.panel.saved', { pipeline: pipeline.name }),
      onError: (refused) => {
        setError(refused);
        return true;
      },
    });
    setBusy(false);
    if (done.ok) onClose();
  };
  return (
    <Dialog open onOpenChange={(open) => (open ? null : onClose())}>
      <DialogContent title={t('opportunities.panel.title', { pipeline: pipeline.name })} closeLabel={t('shell.close')} data-testid="add-panel-dialog">
        <div className="flex flex-col gap-3">
          {error ? <Notice tone="danger" title={t('opportunities.panel.refused')} description={error.message} /> : null}
          {panel.error ? <Notice tone="danger" title={t('opportunities.panel.refused')} description={panel.error.message} /> : null}
          {!panel.data && !panel.error ? <Skeleton className="h-24 w-full" /> : null}
          {fields.length === 0 && panel.data ? <p className="text-body text-text-muted">{t('opportunities.panel.none')}</p> : null}
          <ol className="flex flex-col gap-1" aria-label={t('opportunities.panel.fields')}>
            {fields.map((f, i) => (
              <li key={f.key} className="flex h-row items-center gap-2 rounded-sm border border-border px-2" data-testid="panel-field" data-key={f.key}>
                <span className="min-w-0 flex-1 truncate text-body text-text">{nameOf(f.key)}</span>
                {f.required ? <Badge tone="neutral">{t('opportunities.panel.required')}</Badge> : null}
                <Button size="icon-sm" variant="ghost" disabled={i === 0} aria-label={t('opportunities.panel.up', { field: nameOf(f.key) })} onClick={() => move(i, -1)} data-testid="panel-up">
                  <Icon icon={ArrowUp} size="sm" />
                </Button>
                <Button size="icon-sm" variant="ghost" disabled={i === fields.length - 1} aria-label={t('opportunities.panel.down', { field: nameOf(f.key) })} onClick={() => move(i, 1)} data-testid="panel-down">
                  <Icon icon={ArrowDown} size="sm" />
                </Button>
                <Button size="icon-sm" variant="ghost" disabled={f.required} aria-label={t('opportunities.panel.remove', { field: nameOf(f.key) })} onClick={() => setDraft(fields.filter((x) => x.key !== f.key))} data-testid="panel-remove">
                  <Icon icon={X} size="sm" />
                </Button>
              </li>
            ))}
          </ol>
          {offered.length > 0 ? (
            <Select value="" onValueChange={(key) => setDraft([...fields, { key, required: false }])}>
              <SelectTrigger className="sm:w-64" aria-label={t('opportunities.panel.add')} data-testid="panel-add">
                <SelectValue placeholder={t('opportunities.panel.add')} />
              </SelectTrigger>
              <SelectContent>
                {offered.map((key) => (
                  <SelectItem key={key} value={key} data-testid={`panel-add-${key}`}>
                    {nameOf(key)}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
          ) : null}
          <div className="flex justify-end gap-2 pt-2">
            <Button variant="ghost" onClick={onClose}>
              {t('records.cancel')}
            </Button>
            <Button variant="primary" disabled={busy || draft === null} onClick={() => void save()} data-testid="panel-save">
              {t('opportunities.panel.save')}
            </Button>
          </div>
        </div>
      </DialogContent>
    </Dialog>
  );
}
