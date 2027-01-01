// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { useApp } from '../../../app-context.tsx';
import { plainKey } from '../../../shared/plain-key.ts';
import type { Branch } from '../types.ts';

interface AiOutput {
  answer?: string | null;
  branch?: string | null;
  reason?: string | null;
  values?: Record<string, unknown> | null;
  problems?: string[];
  file?: { name: string } | null;
}

export function AiAnswer({ output: given, branches, failed }: { output: unknown; branches: Branch[]; failed: boolean }) {
  const output = given as AiOutput | null;
  const { t } = useApp();
  const said = (value: unknown): string => {
    if (value === null || value === undefined || value === '') return t('automation.panel.testNotFound');
    if (typeof value === 'string') return value;
    return typeof value === 'object' ? Object.values(value).map(said).join(', ') : JSON.stringify(value);
  };
  const chosen = output?.branch ? (branches.find((b) => b.id === output.branch)?.name ?? output.branch) : null;
  const values = Object.entries(output?.values ?? {});
  const lines = [output?.answer, output?.file?.name, failed || !chosen ? null : output?.reason, ...(output?.problems ?? [])].filter((line) => line);
  if (!chosen && lines.length === 0 && values.length === 0) return failed ? null : <p className="text-caption text-text-secondary">{t('automation.panel.testNoAnswer')}</p>;
  return (
    <div className="flex max-h-60 flex-col gap-2 overflow-auto rounded-md bg-surface-subtle p-2 text-body text-text" data-testid="test-step-answer">
      {chosen ? <p className="text-body-medium">{t('automation.panel.testChose', { name: chosen })}</p> : null}
      {lines.map((line, i) => (
        <p key={i} className="whitespace-pre-wrap wrap-anywhere">
          {line}
        </p>
      ))}
      {values.length > 0 ? (
        <dl className="flex flex-col gap-1">
          {values.map(([name, value]) => (
            <div key={name} className="flex flex-col">
              <dt className="text-caption text-text-secondary">{plainKey(name)}</dt>
              <dd className="wrap-anywhere">{said(value)}</dd>
            </div>
          ))}
        </dl>
      ) : null}
    </div>
  );
}
