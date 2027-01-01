// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { ToolOutput } from '../api/tools.generated.ts';

export type ActionDetail = ToolOutput<'approvals.describe'>['described'][number]['details'][number];

export function ActionDetails({ details }: { details: readonly ActionDetail[] }) {
  return details.map((detail, i) => (
    <div key={`${detail.label}-${i}`} className="contents">
      <dt className="text-text-muted">{detail.label}</dt>
      <dd data-testid="action-detail" className="max-h-48 min-w-0 overflow-y-auto whitespace-pre-wrap text-text wrap-anywhere sm:col-span-3">{detail.value}</dd>
    </div>
  ));
}
