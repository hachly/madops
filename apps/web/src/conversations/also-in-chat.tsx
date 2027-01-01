// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Icon } from '@mados/ui';
import { Link } from '@tanstack/react-router';
import { MessageSquareText, MessagesSquare } from 'lucide-react';
import { useApi, useToolQuery } from '../api/api-context.tsx';
import { useApp } from '../app-context.tsx';
import { threadInput, type Conversation } from './types.ts';

export function AlsoInChat({ conversation }: { conversation: Conversation }) {
  const { t } = useApp();
  const { subAccountId } = useApi();
  const inChat = !conversation.contactVerified && conversation.channel === 'live-chat';
  const threads = useToolQuery('conversations.list', conversation.contactVerified || inChat ? { filter: { contactId: conversation.contactId }, limit: 20 } : null);
  const chat = threads.data?.conversations.find((c) => c.contactVerified === inChat);
  const said = useToolQuery('conversations.messages.list', chat && !inChat ? threadInput(chat.id) : null);
  const question = said.data?.messages.find((m) => m.kind === 'message' && m.direction === 'inbound' && m.body.trim() !== '')?.body;
  if (!chat || !(question || inChat)) return null;
  return (
    <Link
      to="/s/$subAccountId/conversations/$conversationId"
      params={{ subAccountId, conversationId: chat.id }}
      className="flex min-h-9 shrink-0 items-center gap-2 border-b border-border px-3 py-1 text-small text-text-secondary hover:text-text md:px-4"
      data-testid="also-in-chat"
    >
      <Icon icon={inChat ? MessagesSquare : MessageSquareText} size="xs" className="shrink-0 text-text-accent" />
      <span className="truncate">{question ? t('conversations.contact.alsoInChat', { question }) : t('conversations.contact.notInChat')}</span>
    </Link>
  );
}
