// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { RowCheckbox, Skeleton } from '@mados/ui';
import { Link } from '@tanstack/react-router';
import type { ReactNode } from 'react';
import { useApp } from '../../app-context.tsx';
import type { RecordKindConfig, RecordRow } from '../types.ts';
import { isEmpty, Value, valueOf, type FieldRef } from '../values.tsx';

const CARD_COLUMNS = 3;

export interface RowCardsProps {
  kind: RecordKindConfig;
  subAccountId: string;
  label: string;
  rows: readonly RecordRow[];
  loading: boolean;
  shown: readonly FieldRef[];
  isSelected: (row: RecordRow) => boolean;
  onToggle: (row: RecordRow) => void;
  rowLead?: ((row: RecordRow) => ReactNode) | undefined;
  reasonOf: (id: string) => string | null;
}

export function RowCards({ kind, subAccountId, label, rows, loading, shown, isSelected, onToggle, rowLead, reasonOf }: RowCardsProps) {
  const { t } = useApp();
  if (loading) {
    return (
      <ul aria-label={label} aria-busy className="flex flex-col">
        {Array.from({ length: 6 }, (_, i) => (
          <li key={i} className="flex flex-col gap-2 border-b border-border bg-surface px-3 py-3 last:border-b-0" data-testid="row-loading">
            <Skeleton className="w-40" />
            <Skeleton className="w-24" />
          </li>
        ))}
      </ul>
    );
  }
  return (
    <ul aria-label={label} className="flex flex-col" data-testid="record-cards">
      {rows.map((row) => {
        const name = kind.name(row) || t('records.unnamed');
        const selected = isSelected(row);
        const reason = reasonOf(row.id);
        const named = kind.nameFields?.(row) ?? [kind.nameField];
        const lines = shown.filter((ref) => !named.includes(ref.field.key) && !isEmpty(valueOf(row, ref))).slice(0, CARD_COLUMNS);
        return (
          <li
            key={row.id}
            aria-selected={selected || undefined}
            className="relative flex items-start gap-3 border-b border-border bg-surface px-3 py-2.5 last:border-b-0 aria-selected:bg-accent-soft"
            data-testid="record-card"
          >
            <span className="relative z-10 flex h-control items-center">
              <RowCheckbox checked={selected} onCheckedChange={() => onToggle(row)} aria-label={t('records.bulk.selectOne', { name })} />
            </span>
            <div className="flex min-w-0 flex-1 flex-col gap-0.5 py-1.5">
              <span className="flex min-w-0 items-center gap-2">
                {rowLead ? <span className="relative z-10 flex shrink-0 items-center">{rowLead(row)}</span> : null}
                <Link to={kind.route} params={{ subAccountId, recordId: row.id }} className="truncate text-body-medium text-text after:absolute after:inset-0">
                  {name}
                </Link>
              </span>
              {reason ? <span className="min-w-0 truncate text-small text-text-secondary">{reason}</span> : null}
              {lines.map((ref) => (
                <span key={ref.field.key} className="min-w-0 truncate text-small text-text-secondary">
                  <Value of={ref} row={row} />
                </span>
              ))}
            </div>
          </li>
        );
      })}
    </ul>
  );
}
