// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Avatar, Badge, Button, EmptyState, Notice, Skeleton } from '@mados/ui';
import { useNavigate, useParams } from '@tanstack/react-router';
import type { LucideIcon } from 'lucide-react';
import type { ReactNode } from 'react';
import { useApi, useToolQuery, type Query } from '../../api/api-context.tsx';
import { useApp } from '../../app-context.tsx';
import { useLocalDate } from '../../money/common.tsx';
import type { JoinQuestion } from '../types.ts';

export interface MemberHome {
  portal: { id: string; name: string; url: string | null };
  member: { contactId: string; name: string | null };
  parts: string[];
  courses: { id: string; name: string; description: string; coverUrl: string | null; lessons: number; completed: number; nextLessonId: string | null }[];
  communities: { id: string; name: string; coverUrl: string | null }[];
  groupsToJoin: { id: string; name: string; description: string; coverUrl: string | null; joinPolicy: 'invite' | 'request' | 'open'; joinsAtOnce: boolean; questions: string[]; fields: JoinQuestion[]; requested: boolean }[];
  pages: { id: string; name: string }[];
  events: { id: string; name: string; startsAt: string | null }[];
  offers: { id: string; name: string }[];
  paused: { id: string; name: string; until: string | null }[];
  homePage: { id: string; name: string; url: string; expiresAt: string } | null;
  booking: boolean;
  readOnly: boolean;
}

export function useSlug(): string {
  const { slug } = useParams({ strict: false });
  return slug ?? '';
}

export const useHome = (): Query<MemberHome> => useToolQuery('memberships.portal.home', {});

export function useMe(): string {
  return useApi().session.userId;
}

export function PortalLink({ to, className, children, testId }: { to: string; className?: string; children: ReactNode; testId?: string }) {
  const href = usePortalHref()(to);
  const navigate = useNavigate();
  return (
    <a
      href={href}
      className={className}
      data-testid={testId}
      onClick={(e) => {
        if (e.metaKey || e.ctrlKey || e.shiftKey || e.button !== 0) return;
        e.preventDefault();
        void navigate({ href });
      }}
    >
      {children}
    </a>
  );
}

export function usePortalHref(): (to: string) => string {
  const slug = useSlug();
  return (to) => (to ? `/portal/${slug}/${to}` : `/portal/${slug}`);
}

export function MemberTitle({ title, description, actions }: { title: string; description?: string; actions?: ReactNode }) {
  return (
    <div className="flex flex-wrap items-start justify-between gap-3 pb-4">
      <div className="flex min-w-0 flex-col gap-0.5">
        <h1 className="text-title-md text-text">{title}</h1>
        {description ? <p className="text-body text-text-muted">{description}</p> : null}
      </div>
      {actions ? <div className="flex flex-wrap items-center gap-2">{actions}</div> : null}
    </div>
  );
}

export function PausedOffers() {
  const { t } = useApp();
  const localDate = useLocalDate();
  const home = useHome().data;
  return home?.paused.map((o) => (
    <div key={o.id} className="pb-4">
      <Notice
        tone="warning"
        title={o.until ? t('portal.m.pausedOfferUntil', { name: o.name, date: localDate(o.until) }) : t('portal.m.pausedOffer', { name: o.name })}
        {...(home.parts.includes('invoices') ? { action: <PortalLink to="billing" className="text-body-medium text-accent">{t('portal.m.billing')}</PortalLink> } : {})}
        data-testid="member-home-paused"
      />
    </div>
  ));
}

export function MemberRead<T>({ query, empty, icon, emptyTitle, children }: { query: Query<T>; empty: (data: T) => boolean; icon: LucideIcon; emptyTitle: string; children: (data: T) => ReactNode }) {
  const { t } = useApp();
  if (query.error && query.data === undefined)
    return (
      <Notice
        tone="danger"
        title={query.error.message}
        action={
          <Button size="sm" onClick={() => void query.refresh()}>
            {t('records.retry')}
          </Button>
        }
      />
    );
  if (query.data === undefined)
    return (
      <div className="flex flex-col gap-2" aria-busy="true">
        <Skeleton className="h-20 w-full" />
        <Skeleton className="h-20 w-full" />
      </div>
    );
  if (empty(query.data)) return <EmptyState icon={icon} title={emptyTitle} />;
  return <>{children(query.data)}</>;
}

export interface Shown {
  kind: 'member' | 'user';
  id: string;
  name: string | null;
  badges?: { id: string; name: string; icon: string | null }[];
}

export function useShownName(): (who: Shown) => string {
  const { t } = useApp();
  const me = useMe();
  return (who) => (who.kind === 'member' && who.id === me ? t('member.you') : (who.name ?? (who.kind === 'user' ? t('portal.m.host') : t('portal.member'))));
}

export function PersonLine({ who, sub, size = 28 }: { who: Shown; sub?: ReactNode; size?: 22 | 28 | 34 }) {
  const name = useShownName()(who);
  const { t } = useApp();
  return (
    <span className="flex min-w-0 items-center gap-2" data-testid="member-person">
      <Avatar name={who.name ?? name} size={size} />
      <span className="flex min-w-0 flex-col">
        <span className="flex min-w-0 flex-wrap items-center gap-1.5">
          <span className="truncate text-body-medium text-text">{name}</span>
          {who.kind === 'user' ? <Badge tone="accent">{t('portal.m.host')}</Badge> : null}
          {(who.badges ?? []).map((b) => (
            <Badge key={b.id} tone="neutral">
              {b.icon ? `${b.icon} ` : ''}
              {b.name}
            </Badge>
          ))}
        </span>
        {sub ? <span className="text-small text-text-muted">{sub}</span> : null}
      </span>
    </span>
  );
}
