// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { useToolQuery } from '../api/api-context.tsx';
import { useApp } from '../app-context.tsx';

export function WorkflowUses({ kind, reference }: { kind: 'tag' | 'stage'; reference: string }) {
  const { t } = useApp();
  const uses = useToolQuery('workflows.usage.find', { kind, ref: reference }).data?.uses ?? [];
  if (uses.length === 0) return null;
  const names = [...new Set(uses.map((use) => use.workflowName))].join(', ');
  return (
    <p className="text-small text-warning" data-testid="workflow-uses">
      {t('settings.usedByWorkflows', { names })}
    </p>
  );
}
