// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Icon, MenuItem, MenuLabel, MenuTrigger, cn } from '@mados/ui';
import { Link } from '@tanstack/react-router';
import { BookOpen, Check, ChevronDown, LifeBuoy, MessageSquareQuote, MessagesSquare, ListTodo, Phone, type LucideIcon } from 'lucide-react';
import { useApp } from '../app-context.tsx';
import type { MessageKey } from '../i18n/translator.ts';
import { UnreadBadge, useTeamChatUnread } from './inbox-rail.tsx';

export type MessagingPage = 'inbox' | 'calls' | 'tickets' | 'articles' | 'snippets' | 'manual-actions' | 'internal-chat';

export const MESSAGING_PAGES = [
  { id: 'inbox', to: '/s/$subAccountId/conversations', label: 'messaging.tab.inbox', icon: MessagesSquare },
  { id: 'calls', to: '/s/$subAccountId/conversations/calls', label: 'messaging.tab.calls', icon: Phone },
  { id: 'tickets', to: '/s/$subAccountId/conversations/tickets', label: 'messaging.tab.tickets', icon: LifeBuoy },
  { id: 'articles', to: '/s/$subAccountId/conversations/articles', label: 'messaging.tab.articles', icon: BookOpen },
  { id: 'manual-actions', to: '/s/$subAccountId/conversations/manual-actions', label: 'messaging.tab.manualActions', icon: ListTodo },
  { id: 'internal-chat', to: '/s/$subAccountId/conversations/internal-chat', label: 'messaging.tab.internalChat', icon: MessagesSquare },
  { id: 'snippets', to: '/s/$subAccountId/conversations/snippets', label: 'messaging.tab.snippets', icon: MessageSquareQuote },
] as const satisfies readonly { id: MessagingPage; to: string; label: MessageKey; icon: LucideIcon }[];

export function MessagingPageItems({ subAccountId, current, skipInbox = false }: { subAccountId: string; current: MessagingPage | null; skipInbox?: boolean }) {
  const { t } = useApp();
  const chatUnread = useTeamChatUnread();
  return (
    <>
      <MenuLabel>{t('messaging.tabs')}</MenuLabel>
      {MESSAGING_PAGES.filter((page) => !(skipInbox && page.id === 'inbox')).map((page) => (
        <MenuItem key={page.id} asChild data-testid={`messaging-page-${page.id}`}>
          <Link to={page.to} params={{ subAccountId }} aria-current={page.id === current ? 'page' : undefined}>
            <Icon icon={page.icon} size="sm" className="text-text-muted" />
            <span className="flex-1">{t(page.label)}</span>
            {page.id === 'internal-chat' ? <UnreadBadge count={chatUnread} testId="messaging-page-internal-chat-unread" /> : null}
            {page.id === current ? <Icon icon={Check} size="sm" className="text-text-accent" /> : null}
          </Link>
        </MenuItem>
      ))}
    </>
  );
}

export function MenuTriggerButton({ icon, label, testId, className }: { icon: LucideIcon; label: string; testId: string; className?: string }) {
  return (
    <MenuTrigger asChild>
      <Button variant="ghost" size="sm" className={cn('min-w-0 gap-1.5 px-2', className)} data-testid={testId}>
        <Icon icon={icon} size="sm" className="shrink-0 text-text-muted" />
        <span className="truncate text-body-medium text-text">{label}</span>
        <Icon icon={ChevronDown} size="sm" className="shrink-0 text-text-muted" />
      </Button>
    </MenuTrigger>
  );
}
