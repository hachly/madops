// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { addressLines, type PostalAddress } from '@mados/shared';
import type { ReactNode } from 'react';
import { useToolQuery } from '../../api/api-context.tsx';
import type { ToolOutput } from '../../api/tools.generated.ts';
import { useCountryName } from '../../shared/country-picker.tsx';

export type LoggedChange = ToolOutput<'activity-log.list'>['entries'][number];

export function useChanges(id: string | null): readonly LoggedChange[] | null {
  const read = useToolQuery('activity-log.list', id === null ? null : { recordId: id, limit: 50 });
  return read.data?.entries ?? null;
}

function statusIn(value: unknown): unknown {
  if (value === null || typeof value !== 'object') return undefined;
  const data = (value as Record<string, unknown>)['data'];
  if (data !== null && typeof data === 'object' && 'status' in data) return (data as Record<string, unknown>)['status'];
  return (value as Record<string, unknown>)['status'];
}

export function lastDecision(changes: readonly LoggedChange[] | null, id: string, decided: readonly string[]): string | null {
  for (const change of changes ?? []) {
    if (change.undoOf !== null) continue;
    for (const line of change.lines) {
      if (line.recordId !== id) continue;
      const after = statusIn(line.after);
      if (typeof after === 'string' && decided.includes(after) && after !== statusIn(line.before)) return change.at;
    }
  }
  return null;
}

export function DetailText({ label, children, testId }: { label: string; children: ReactNode; testId?: string }) {
  return (
    <div className="flex flex-col gap-1 border-b border-border py-2 last:border-b-0" data-testid={testId}>
      <dt className="text-body text-text-muted">{label}</dt>
      <dd className="text-body whitespace-pre-wrap text-text">{children}</dd>
    </div>
  );
}

export function AddressText({ address }: { address: PostalAddress }) {
  const countryName = useCountryName();
  return (
    <>
      {addressLines(address, countryName).map((line, i) => (
        <span key={`${i}-${line}`} className="block">
          <bdi>{line}</bdi>
        </span>
      ))}
    </>
  );
}
