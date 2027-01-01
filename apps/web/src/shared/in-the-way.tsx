// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { ToolCallError } from '../api/tools.ts';
import { useApp } from '../app-context.tsx';
import { ConfirmDialog } from '../money/payments/list-parts.tsx';

export function inTheWay(error: ToolCallError, path: string): string[] | null {
  const lines = (error.body.fields ?? []).filter((f) => f.path === path).map((f) => f.message);
  return lines.length ? lines : null;
}

export function InTheWayList({ lines, changed }: { lines: readonly string[]; changed?: boolean | undefined }) {
  const { t } = useApp();
  return (
    <>
      {changed ? <p className="text-body text-text" role="status">{t('shared.inTheWay.changed')}</p> : null}
      <ul className="flex max-h-72 flex-col gap-1 overflow-y-auto text-body text-text" data-testid="in-the-way">
        {lines.map((line, i) => (
          <li key={i} className="first-letter:uppercase">{line}</li>
        ))}
      </ul>
    </>
  );
}

export function InTheWayDialog({ lines, changed, ...rest }: { lines: readonly string[] | null; changed?: boolean | undefined } & Omit<Parameters<typeof ConfirmDialog>[0], 'open' | 'children'>) {
  return (
    <ConfirmDialog open={lines !== null} {...rest}>
      <InTheWayList lines={lines ?? []} changed={changed} />
    </ConfirmDialog>
  );
}
