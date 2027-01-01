// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Combobox, type ComboboxOption } from '@mados/ui';
import { useMemo, useState, type ReactNode } from 'react';
import { useNamedToolQuery } from '../api/api-context.tsx';
import { useApp } from '../app-context.tsx';
import { searchFilter } from './list-search.ts';
import { MoreToFind, usePickerSearch } from './listed-picker.tsx';
import type { RecordKindConfig, RecordRow } from '../records/types.ts';

export interface RecordPickerProps {
  kind: RecordKindConfig;
  value: string | null;
  onChange: (recordId: string | null, row: RecordRow | null) => void;
  label: string;
  valueLabel?: string;
  hint?: (row: RecordRow) => string | undefined;
  clearable?: boolean;
  disabled?: boolean;
  id?: string;
  placeholder?: string;
  footer?: ReactNode;
  first?: ComboboxOption | null;
}

const PAGE = 20;

export function RecordPicker({ kind, value, onChange, label, valueLabel, hint, clearable = false, disabled, id, placeholder, footer, first }: RecordPickerProps) {
  const { t } = useApp();
  const search = usePickerSearch();
  const [picked, setPicked] = useState<ComboboxOption>();
  const filter = searchFilter(search.query);
  const found = useNamedToolQuery<Record<string, unknown>>(kind.tools.list, search.opened ? { ...kind.scope, limit: PAGE, ...(filter ? { filter } : {}) } : null);
  const rows = useMemo(() => {
    const list = found.data?.[kind.rowsKey];
    return Array.isArray(list) ? (list as RecordRow[]) : [];
  }, [found.data, kind.rowsKey]);
  const options = useMemo<ComboboxOption[]>(() => {
    const list = rows.map((row) => {
      const extra = kind.about?.(row) || hint?.(row);
      return { id: row.id, label: kind.name(row) || t('shared.record.unnamed'), ...(extra ? { hint: extra } : {}) };
    });
    return first && !filter ? [first, ...list.filter((o) => o.id !== first.id)] : list;
  }, [rows, kind, hint, t, first, filter]);
  const listed = options.find((o) => o.id === value)?.label;
  const own = useNamedToolQuery<RecordRow>(kind.tools.get, value !== null && listed === undefined && valueLabel === undefined ? { id: value } : null);
  const ownName = own.data ? kind.name(own.data) || t('shared.record.unnamed') : undefined;
  const retainPick = own.loading || own.error?.code === 'network' || own.error?.code === 'internal';
  const chosen = listed ?? valueLabel ?? ownName ?? (retainPick && picked?.id === value ? picked.label : undefined);
  return (
    <Combobox
      {...(id ? { id } : {})}
      {...search.bind}
      options={options}
      footer={footer ?? (found.data?.['cursor'] ? <MoreToFind /> : undefined)}
      value={value}
      onValueChange={(next) => {
        setPicked(options.find((option) => option.id === next));
        onChange(next, rows.find((r) => r.id === next) ?? null);
      }}
      loading={found.loading || search.typing}
      {...(chosen ? { valueLabel: chosen } : {})}
      {...(disabled !== undefined ? { disabled } : {})}
      text={{
        label,
        placeholder: placeholder ?? t('shared.record.placeholder', { kind: t(kind.words.many) }),
        search: t('shared.record.search'),
        empty: t('shared.record.empty'),
        loading: t('shared.loading'),
        ...(clearable ? { clear: t('shared.record.clear') } : {}),
      }}
    />
  );
}
