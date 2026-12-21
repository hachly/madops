// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { useParams } from '@tanstack/react-router';
import { useOptionalApi } from '../api/api-context.tsx';
import { ModulePage } from '../pages/module-page.tsx';
import { SnippetsSection } from './settings/inbox-settings.tsx';

export function SnippetsScreen() {
  const { subAccountId } = useParams({ from: '/s/$subAccountId/conversations/snippets' });
  const api = useOptionalApi();
  if (!api) return <ModulePage module="conversations" />;
  return (
    <div className="px-4 py-4 md:px-6">
      <SnippetsSection key={subAccountId} />
    </div>
  );
}
