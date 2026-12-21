// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { EmptyState, PageHeader } from '@mados/ui';
import { useApp } from '../app-context.tsx';
import { moduleIcons, moduleText, type ModuleId } from '../menu.ts';

export function ModulePage({ module }: { module: ModuleId }) {
  const { t } = useApp();
  const text = moduleText(module);
  return (
    <div data-testid={`module-${module}`}>
      <PageHeader title={t(text.name)} />
      <EmptyState size="page" icon={moduleIcons[module]} title={t('page.emptyTitle')} />
    </div>
  );
}
