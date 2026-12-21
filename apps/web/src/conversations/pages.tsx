// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { useParams, useSearch } from '@tanstack/react-router';
import { useOptionalApi } from '../api/api-context.tsx';
import { ConversationsPage } from './conversations-page.tsx';
import { ModulePage } from '../pages/module-page.tsx';

export function ConversationsScreen() {
  const { subAccountId } = useParams({ from: '/s/$subAccountId/conversations' });
  const { to } = useSearch({ from: '/s/$subAccountId/conversations' });
  const selected = useParams({ from: '/s/$subAccountId/conversations/$conversationId', shouldThrow: false });
  const api = useOptionalApi();
  if (!api) return <ModulePage module="conversations" />;
  return <ConversationsPage key={subAccountId} subAccountId={subAccountId} conversationId={selected?.conversationId ?? null} newFor={selected ? null : to ?? null} />;
}
