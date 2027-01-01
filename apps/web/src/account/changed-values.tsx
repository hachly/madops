// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Icon } from '@mados/ui';
import { ArrowRight } from 'lucide-react';
import type { ReactNode } from 'react';
import { useToolQuery } from '../api/api-context.tsx';
import type { ToolOutput } from '../api/tools.generated.ts';
import { useApp } from '../app-context.tsx';
import { contactKind, opportunityKind } from '../records/kinds.ts';
import { useKindConfigs } from '../records/page/links.tsx';
import type { RecordRow } from '../records/types.ts';
import { isEmpty, isMoney, Value, type FieldRef } from '../records/values.tsx';
import { usePeople } from '../shared/people.tsx';
import { plainKey } from '../shared/plain-key.ts';

type Line = ToolOutput<'activity-log.list'>['entries'][number]['lines'][number];
type Side = Record<string, unknown>;
export interface Change {
  key: string;
  before: unknown;
  after: unknown;
}

const NOT_SAID = new Set(['id', 'version', 'kind', 'objectId', 'sharedState', 'createdAt', 'updatedAt', 'lastActivityAt', 'stageEnteredAt', 'stageHistory', 'suggestedAfter']);
const UUID = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/;

const object = (value: unknown): Side => (typeof value === 'object' && value !== null && !Array.isArray(value) ? { ...value } : {});

function sideOf(value: unknown): Side {
  const { fields, data, amountMicros, currency, tagIds, ...rest } = object(value);
  return {
    ...rest,
    ...object(data),
    ...(amountMicros === undefined ? (currency === undefined ? {} : { currency }) : { value: typeof amountMicros === 'number' ? { amountMicros, currency } : null }),
    ...(tagIds === undefined ? {} : { tags: tagIds }),
    ...object(fields),
  };
}

export function changesIn(line: Line): Change[] {
  const [was, now] = [sideOf(line.before), sideOf(line.after)];
  return [...new Set([...Object.keys(was), ...Object.keys(now)])].flatMap((key) => {
    const [before, after] = [was[key], now[key]];
    const same = (isEmpty(before) && isEmpty(after)) || JSON.stringify(before) === JSON.stringify(after);
    return NOT_SAID.has(key) || same ? [] : [{ key, before, after }];
  });
}

export function ChangedValues({ line, changes }: { line: Line; changes: readonly Change[] }) {
  const { t, format } = useApp();
  const { byId } = usePeople();
  const kindOf = useKindConfigs();
  const asks = (key: string) => changes.some((c) => c.key === key);
  const custom = useToolQuery('custom-fields.list', changes.some((c) => UUID.test(c.key)) ? {} : null);
  const tags = useToolQuery('tags.list', asks('tags') ? {} : null);
  const pipelines = useToolQuery('pipelines.list', line.recordKind === 'opportunity' && (asks('stageId') || asks('pipelineId')) ? {} : null);
  const kind = (line.recordKind === 'opportunity' ? opportunityKind(pipelines.data?.pipelines ?? []) : kindOf(line.recordKind)) ?? contactKind;

  const words = (value: unknown): string | null => {
    if (typeof value === 'boolean') return t(value ? 'records.value.yes' : 'records.value.no');
    if (typeof value === 'number') return format.number(value);
    if (typeof value === 'string') {
      if (UUID.test(value)) return byId(value)?.name ?? null;
      if (/^\d{4}-\d{2}-\d{2}T[\d:.]+(Z|[+-]\d{2}:\d{2})$/.test(value)) return format.dateTime(new Date(value));
      return /^\d{4}-\d{2}-\d{2}$/.test(value) ? format.calendarDate(new Date(`${value}T12:00:00Z`)) : value;
    }
    if (isMoney(value)) return format.micros(value.amountMicros, value.currency);
    if (Array.isArray(value)) {
      const each = value.map(words);
      return each.includes(null) ? null : format.list(each.filter((word) => word !== null));
    }
    const held = object(value);
    const named = held['value'] ?? held['name'] ?? held['title'] ?? held['label'] ?? held['description'] ?? null;
    return named === null ? null : words(named);
  };
  const side = (ref: FieldRef | null, key: string, value: unknown): ReactNode => {
    if (isEmpty(value)) return <span className="text-text-muted">{t('activity.nothing')}</span>;
    if (key === 'tags' && Array.isArray(value)) {
      return format.list(value.flatMap((id) => tags.data?.tags.find((tag) => tag.id === id)?.name ?? []));
    }
    if (!ref || (ref.source === 'standard' && ref.field.type === 'records')) return words(value);
    const row: RecordRow = { id: line.recordId, version: 0, ownerId: null, followerIds: [], tags: [], createdAt: '', deletedAt: null, fields: { [key]: value }, [key]: value };
    return <Value of={ref} row={row} />;
  };
  return (
    <dl className="grid grid-cols-3 gap-x-4 md:grid-cols-5 gap-y-1.5 text-body">
      {changes.map(({ key, before, after }) => {
        const own = custom.data?.fields.find((f) => f.id === key);
        const standard = kind.standardFields.find((f) => f.key === key);
        if (UUID.test(key) && !own) return null;
        const ref: FieldRef | null = own ? { source: 'custom', field: own } : standard ? { source: 'standard', field: standard } : null;
        const [was, now] = [side(ref, own?.key ?? key, before), side(ref, own?.key ?? key, after)];
        const made = line.before === null;
        if ((was === null || now === null) && (made || line.after === null)) return null;
        return (
          <div key={key} className="contents" data-testid="activity-change">
            <dt className="truncate text-text-muted">{own ? own.name : standard ? t(standard.label) : plainKey(key)}</dt>
            <dd className="col-span-2 flex min-w-0 md:col-span-4 flex-wrap items-center gap-x-2 wrap-anywhere whitespace-pre-line">
              {made || was === null || now === null ? null : (
                <>
                  <span className="text-text-secondary">{was}</span>
                  <Icon icon={ArrowRight} size="xs" className="shrink-0 text-text-muted rtl:-scale-x-100" />
                </>
              )}
              <span>{was === null || now === null ? t('activity.changed') : now}</span>
            </dd>
          </div>
        );
      })}
    </dl>
  );
}
