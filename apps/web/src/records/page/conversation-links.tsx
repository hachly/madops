// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Card, Icon } from '@mados/ui';
import { Link } from '@tanstack/react-router';
import { MessagesSquare, X } from 'lucide-react';
import { useApi, useToolQuery } from '../../api/api-context.tsx';
import { useApp } from '../../app-context.tsx';
import { mayShow, useMay } from '../../shared/may.tsx';
import { channelText } from '../../conversations/types.ts';
import { ContactName } from '../../money/common.tsx';
import { useChange } from './side-cards.tsx';

interface ConversationLink {
  id: string;
  conversationId: string;
  messageIds: string[] | null;
  recordId: string;
}

export const CONVERSATION_LINK_READS = ['records.conversation-links.list', 'records.timeline.list'] as const;

function LinkedConversation({ link, subAccountId }: { link: ConversationLink; subAccountId: string }) {
  const { t } = useApp();
  const api = useApi();
  const change = useChange();
  const { may, probe } = useMay(['records.conversation-links.remove'], { failedIsNone: true });
  const conversation = useToolQuery('conversations.get', { id: link.conversationId, markRead: false });
  return (
    <li className="flex min-h-row items-center gap-2 rounded-sm px-2 py-1 hover:bg-hover" data-testid="conversation-link" data-conversation={link.conversationId}>
      <span className="flex min-w-0 flex-1 flex-col">
        <Link to="/s/$subAccountId/conversations/$conversationId" params={{ subAccountId, conversationId: link.conversationId }} className="truncate text-body text-text-accent hover:underline">
          {conversation.data ? <ContactName id={conversation.data.contactId} /> : t('records.conversations.one')}
        </Link>
        <span className="truncate text-small text-text-muted">
          {conversation.data ? `${t(channelText(conversation.data.channel))} · ` : ''}
          {link.messageIds === null ? t('records.conversations.whole') : t('records.conversations.messages', { count: link.messageIds.length })}
        </span>
      </span>
      {probe}
      {mayShow(may, 'records.conversation-links.remove') ? (
        <Button
          variant="ghost"
          size="icon-sm"
          aria-label={t('records.conversations.unlink')}
          onClick={() => void change({ tool: 'records.conversation-links.remove', input: { id: link.id }, done: t('records.conversations.unlinked'), after: () => api.cache.invalidate(...CONVERSATION_LINK_READS) })}
          data-testid="conversation-unlink"
        >
          <Icon icon={X} size="sm" />
        </Button>
      ) : null}
    </li>
  );
}

export function ConversationLinksCard({ recordId, subAccountId }: { recordId: string; subAccountId: string }) {
  const { t } = useApp();
  const links = useToolQuery('records.conversation-links.list', { recordId });
  const list = links.data?.links ?? [];
  if (list.length === 0) return null;
  return (
    <Card
      title={
        <span className="flex items-center gap-2">
          <Icon icon={MessagesSquare} size="sm" className="text-text-muted" />
          {t('records.conversations.title')}
        </span>
      }
      data-testid="conversation-links-card"
    >
      <ul className="flex flex-col p-1">
        {list.map((link) => (
          <LinkedConversation key={link.id} link={link} subAccountId={subAccountId} />
        ))}
      </ul>
    </Card>
  );
}
