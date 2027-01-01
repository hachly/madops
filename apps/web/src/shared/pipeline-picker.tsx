// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Combobox, Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from '@mados/ui';
import { useMemo, type ReactNode } from 'react';
import { useToolQuery } from '../api/api-context.tsx';
import { useApp } from '../app-context.tsx';

export interface PickedPipeline {
  id: string;
  name: string;
  stages: { id: string; name: string; position: number }[];
}

export function usePipelines(wanted: readonly string[] = [], enabled = true) {
  const live = useToolQuery('pipelines.list', enabled ? {} : null);
  const pipelines = useMemo(() => [...(live.data?.pipelines ?? [])].sort((a, b) => a.position - b.position), [live.data]);
  const missing = live.data !== undefined && wanted.some((id) => id !== '' && !pipelines.some((p) => p.id === id));
  const trash = useToolQuery('pipelines.list', missing ? { trash: true } : null).data?.pipelines ?? [];
  const find = (id: string): (PickedPipeline & { deleted: boolean }) | null => {
    const found = pipelines.find((p) => p.id === id);
    if (found) return { ...found, deleted: false };
    const gone = trash.find((p) => p.id === id);
    return gone ? { ...gone, deleted: true } : null;
  };
  return { pipelines, find, loading: live.loading, read: live.data !== undefined };
}

interface Common {
  label: string;
  placeholder?: string;
  disabled?: boolean;
  id?: string;
  className?: string;
}

export function PipelinePicker({ value, onChange, label, placeholder, disabled, id, className, clearable = false, footer }: Common & { value: string | null; onChange: (id: string | null) => void; clearable?: boolean; footer?: ReactNode }) {
  const { t } = useApp();
  const { pipelines, find, loading, read } = usePipelines(value ? [value] : []);
  const saved = value ? find(value) : null;
  const shown = saved?.deleted ? t('shared.pipelines.deleted', { name: saved.name }) : value && !saved && read ? t('shared.pipelines.unknown') : undefined;
  return (
    <Combobox
      {...(id ? { id } : {})}
      {...(className ? { className } : {})}
      options={pipelines.map((p) => ({ id: p.id, label: p.name }))}
      value={value}
      {...(shown ? { valueLabel: shown } : {})}
      loading={loading}
      {...(disabled ? { disabled } : {})}
      onValueChange={(next) => (next === null && !clearable ? undefined : onChange(next))}
      {...(footer ? { footer } : {})}
      text={{ label, placeholder: placeholder ?? t('shared.pipelines.pick'), search: t('shared.pipelines.search'), empty: t('shared.pipelines.none'), ...(clearable ? { clear: t('shared.pipelines.clear') } : {}) }}
    />
  );
}

const NONE = '\u0000none';

export function StagePicker({ pipelineId, value, onChange, label, placeholder, disabled, id, className, none }: Common & { pipelineId: string | null; value: string | null; onChange: (id: string | null) => void; none?: string }) {
  const { t } = useApp();
  const { find } = usePipelines(pipelineId ? [pipelineId] : []);
  const pipeline = pipelineId ? find(pipelineId) : null;
  const stages = [...(pipeline?.stages ?? [])].sort((a, b) => a.position - b.position);
  const kept = value !== null && pipeline !== null && !stages.some((s) => s.id === value);
  return (
    <Select value={value ?? (none ? NONE : '')} disabled={disabled === true || pipeline === null} onValueChange={(v) => onChange(v === NONE ? null : v)}>
      <SelectTrigger {...(id ? { id } : {})} aria-label={label} className={className} data-testid="stage-picker">
        <SelectValue placeholder={placeholder ?? t('shared.pipelines.pickStage')} />
      </SelectTrigger>
      <SelectContent>
        {none ? <SelectItem value={NONE}>{none}</SelectItem> : null}
        {kept ? <SelectItem value={value ?? ''}>{t('shared.pipelines.stageGone')}</SelectItem> : null}
        {stages.map((s) => (
          <SelectItem key={s.id} value={s.id}>
            {s.name}
          </SelectItem>
        ))}
      </SelectContent>
    </Select>
  );
}
