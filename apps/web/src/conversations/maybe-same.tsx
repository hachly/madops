// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { useNavigate } from '@tanstack/react-router';
import { useApi } from '../api/api-context.tsx';
import { MaybeSame } from '../crm/maybe-same.tsx';
import { CONVERSATION_READS, type Conversation } from './types.ts';

export function useOpenKept(conversationId: string | undefined) {
  const api = useApi();
  const navigate = useNavigate();
  return async (contactId: string) => {
    api.cache.invalidate(...CONVERSATION_READS, 'contacts.get');
    const found = await api.call('conversations.list', { filter: { contactId }, limit: 1 }).catch(() => null);
    const kept = found?.conversations[0];
    if (kept && kept.id !== conversationId) void navigate({ to: '/s/$subAccountId/conversations/$conversationId', params: { subAccountId: api.subAccountId, conversationId: kept.id } });
  };
}

export function MaybeSameHere({ conversation }: { conversation: Conversation }) {
  const openKept = useOpenKept(conversation.id);
  if (conversation.status === 'spam') return null;
  return (
    <MaybeSame contactId={conversation.contactId} conversationId={conversation.id} onMerged={(keptId) => void openKept(keptId)} className="min-h-9 shrink-0 border-b border-border px-3 py-1 md:px-4" />
  );
}
