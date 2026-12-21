// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { ReportsList } from './moderation.tsx';

export function ReportsPart() {
  return (
    <div className="flex flex-col gap-3" data-testid="reports-part">
      <ReportsList />
    </div>
  );
}
