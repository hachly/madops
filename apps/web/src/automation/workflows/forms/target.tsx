// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { useMemo } from 'react';
import { useToolQuery } from '../../../api/api-context.tsx';
import { useApp } from '../../../app-context.tsx';
import type { MessageKey } from '../../../i18n/translator.ts';
import { companyKind, contactKind, customObjectKind, opportunityKind, type PipelineRef } from '../../../records/kinds.ts';
import type { RecordKindConfig } from '../../../records/types.ts';
import { Choice, Named, obj, str } from './fields.tsx';

const BUILT_IN = ['contact', 'company', 'opportunity'] as const;
const NO_PIPELINES: readonly PipelineRef[] = [];

export function useRecordKinds(enabled = true): { id: string; name: string }[] {
  const { t } = useApp();
  const objects = useToolQuery('custom-objects.list', enabled ? {} : null).data?.objects ?? [];
  return [...BUILT_IN.map((k) => ({ id: k, name: t(`automation.trigger.value.${k}` as MessageKey) })), ...objects.map((o) => ({ id: o.kind, name: o.singular }))];
}

export function useKindItems(chosen: string, enabled = true): { id: string; name: string }[] | undefined {
  const kinds = useRecordKinds(enabled);
  const custom = enabled && chosen.startsWith('custom:');
  const objects = useToolQuery('custom-objects.list', custom ? {} : null).data;
  return custom && !objects ? undefined : kinds;
}

export function useKindConfig(kind: string | null, pipelines = NO_PIPELINES): RecordKindConfig | null {
  const objects = useToolQuery('custom-objects.list', kind?.startsWith('custom:') ? {} : null).data?.objects;
  return useMemo(() => {
    if (kind === 'opportunity') return opportunityKind(pipelines);
    if (kind === 'company') return companyKind;
    const object = objects?.find((o) => o.kind === kind);
    return kind === 'contact' ? contactKind : object ? customObjectKind(object) : null;
  }, [kind, pipelines, objects]);
}

export function linkedOf(target: unknown): { labelId?: string; kind?: string } | null {
  const linked = obj(target)['linked'];
  if (linked === undefined) return null;
  const l = obj(linked);
  const labelId = str(l['labelId']);
  const kind = str(l['kind']);
  return { ...(labelId ? { labelId } : {}), ...(kind ? { kind } : {}) };
}

const WHICH = ['record', 'linked'] as const;

export function TargetPicker({ value, onChange, readOnly }: { value: unknown; onChange: (target: unknown) => void; readOnly: boolean }) {
  const { t } = useApp();
  const linked = linkedOf(value);
  const labels = useToolQuery('records.link-labels.list', linked ? {} : null).data?.labels;
  const kinds = useKindItems(linked?.kind ?? '', linked !== null);
  const write = (next: { labelId?: string | undefined; kind?: string | undefined }) => {
    const merged = { ...linked, ...next };
    onChange({ linked: { ...(merged.labelId ? { labelId: merged.labelId } : {}), ...(merged.kind ? { kind: merged.kind } : {}) } });
  };
  return (
    <div className="flex flex-col gap-3" data-testid="step-target">
      <Choice
        label={t('automation.panel.target.which')}
        value={linked ? 'linked' : 'record'}
        options={WHICH}
        disabled={readOnly}
        words={(w) => t(`automation.panel.target.${w}` as MessageKey)}
        onChange={(w) => onChange(w === 'record' ? undefined : { linked: {} })}
      />
      {linked ? (
        <>
          <Named
            label={t('automation.panel.target.label')}
            value={linked.labelId ?? ''}
            items={labels?.map((l) => ({ id: l.id, name: l.otherName && l.otherName !== l.name ? `${l.name} / ${l.otherName}` : l.name }))}
            none={t('automation.panel.target.anyLabel')}
            readOnly={readOnly}
            onChange={(labelId) => write({ labelId })}
          />
          <Named label={t('automation.panel.target.kind')} value={linked.kind ?? ''} items={kinds} none={t('automation.panel.target.anyKind')} readOnly={readOnly} onChange={(kind) => write({ kind })} />
        </>
      ) : null}
    </div>
  );
}
