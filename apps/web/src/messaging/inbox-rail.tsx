// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Icon, Tooltip, cn } from '@mados/ui';
import { Link } from '@tanstack/react-router';
import { Inbox, MessagesSquare, type LucideIcon } from 'lucide-react';
import { useToolQuery, useEvery } from '../api/api-context.tsx';
import { useApp } from '../app-context.tsx';

const POLL_MS = 15_000;

export function useTeamChatUnread(): number {
  const read = useToolQuery('conversations.team-chats.list', {});
  useEvery(true, read.refresh, POLL_MS);
  return read.data?.unreadTotal ?? 0;
}

export function UnreadBadge({ count, testId }: { count: number; testId: string }) {
  if (count === 0) return null;
  return (
    <Badge tone="accent" data-testid={testId}>
      {count > 99 ? '99+' : count}
    </Badge>
  );
}

function RailLink({ to, subAccountId, icon, label, active, count, testId }: { to: '/s/$subAccountId/conversations' | '/s/$subAccountId/conversations/internal-chat'; subAccountId: string; icon: LucideIcon; label: string; active: boolean; count: number; testId: string }) {
  return (
    <Tooltip label={label}>
      <Link
        to={to}
        params={{ subAccountId }}
        activeOptions={{ exact: true }}
        aria-label={count > 0 ? `${label} (${String(count)})` : label}
        aria-current={active ? 'page' : undefined}
        className={cn('relative flex size-control items-center justify-center rounded-sm text-text-muted transition-colors hover:bg-hover hover:text-text', active && 'bg-chip text-text hover:bg-chip')}
        data-testid={testId}
      >
        <Icon icon={icon} size="md" />
        {count > 0 ? (
          <span className="absolute -end-1 -top-1">
            <UnreadBadge count={count} testId={`${testId}-unread`} />
          </span>
        ) : null}
      </Link>
    </Tooltip>
  );
}

export function InboxRail({ subAccountId, current }: { subAccountId: string; current: 'inbox' | 'internal-chat' }) {
  const { t } = useApp();
  const unread = useTeamChatUnread();
  return (
    <nav aria-label={t('messaging.rail.label')} className="hidden w-12 shrink-0 flex-col items-center gap-1 border-e border-border py-2 md:flex" data-testid="inbox-rail">
      <RailLink to="/s/$subAccountId/conversations" subAccountId={subAccountId} icon={Inbox} label={t('messaging.rail.inbox')} active={current === 'inbox'} count={0} testId="rail-inbox" />
      <RailLink to="/s/$subAccountId/conversations/internal-chat" subAccountId={subAccountId} icon={MessagesSquare} label={t('messaging.tab.internalChat')} active={current === 'internal-chat'} count={unread} testId="rail-internal-chat" />
    </nav>
  );
}
