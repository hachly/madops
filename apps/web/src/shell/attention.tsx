// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, EmptyState, Icon, Popover, PopoverContent, PopoverTrigger, Sheet, SheetContent, SheetTrigger, Skeleton, Tooltip, cn } from '@mados/ui';
import { useNavigate, useParams } from '@tanstack/react-router';
import { Bell, CheckCheck, CircleAlert } from 'lucide-react';
import { useMemo, useRef, useState } from 'react';
import { forgetUnobservedEverywhere, useApi, useSession, useToolQuery, type Query } from '../api/api-context.tsx';
import { ToolCallError } from '../api/tools.ts';
import { useApp } from '../app-context.tsx';
import { AppLink } from '../account/parts.tsx';
import { routeOfKind } from '../records/routes.ts';
import { IfMay } from '../shared/may.tsx';
import { SelectionOf } from '../shared/approval-selection.tsx';
import { googleFeatureOf } from '../shared/google-disclosure.tsx';
import { META_SIGN_IN, useMetaSignIn, useSocialSignIn, type Waiting } from '../shared/reconnect.tsx';
import { useToast } from './toasts.tsx';

export interface AttentionItem {
  id: string;
  kind: string;
  title: string;
  detail: string;
  subAccountId: string | null;
  about: { kind: string; id: string } | null;
  fix: { label: string; tool: string | null; input: unknown; url: string | null };
  createdAt: string;
  deadline: string | null;
}

interface NotificationAbout {
  page?: string;
  kind: string;
  id: string;
  name: string;
  subAccountId: string;
}

interface Notification {
  id: string;
  ids: string[];
  count: number;
  kind: string;
  recordId: string | null;
  subAccountId: string | null;
  about: NotificationAbout | null;
  url: string | null;
  at: string;
  title: string;
  body: string;
  read: boolean;
}

const OTHER_PAGES: Readonly<Record<string, string>> = {
  conversation: '/s/$subAccountId/conversations/$recordId',
  ticket: '/s/$subAccountId/conversations/tickets/$recordId',
  'team-chat': '/s/$subAccountId/conversations/internal-chat?chat=$recordId',
  prospect: '/s/$subAccountId/marketing/prospects/$recordId',
};

export function pageOfNotification(about: NotificationAbout | null): string | null {
  if (about === null) return null;
  if ((about.kind === 'sites-generation' || about.kind === 'sites-work') && about.page?.startsWith(`/s/${about.subAccountId}/sites`)) return about.page;
  const route = routeOfKind(about.kind) ?? OTHER_PAGES[about.kind] ?? null;
  return route === null ? null : route.replace('$subAccountId', about.subAccountId).replace('$recordId', about.id);
}

const COUNTED = 'relative max-md:w-control max-md:px-0';
const COUNT = 'max-md:pointer-events-none max-md:absolute max-md:-end-0.5 max-md:top-0.5';

const errorOf = (caught: unknown) => (caught instanceof ToolCallError ? caught : new ToolCallError({ code: 'internal', message: String(caught) }));

const inputOf = (item: AttentionItem): Record<string, unknown> => (typeof item.fix.input === 'object' && item.fix.input !== null ? (item.fix.input as Record<string, unknown>) : {});

export function useAttentionFix(onNavigate?: () => void): { busy: string | null; fix: (item: AttentionItem) => Promise<void>; signingIn: { item: string; waiting: Waiting } | null } {
  const api = useApi();
  const toast = useToast();
  const { t } = useApp();
  const navigate = useNavigate();
  const { subAccountId } = useParams({ strict: false });
  const elsewhere = useRef<string | null>(null);
  const meta = useMetaSignIn(() => {
    if (elsewhere.current) void navigate({ href: elsewhere.current });
  });
  const social = useSocialSignIn();
  const [busy, setBusy] = useState<string | null>(null);
  const [active, setActive] = useState<string | null>(null);
  const fix = async (item: AttentionItem) => {
    const here = item.subAccountId !== null && item.subAccountId === subAccountId;
    const input = inputOf(item);
    const go = () => {
      onNavigate?.();
      if (item.fix.url) void navigate({ href: item.fix.url });
    };
    if (here && typeof input['channelAccountId'] === 'string' && typeof input['channel'] === 'string' && META_SIGN_IN.has(input['channel'])) {
      elsewhere.current = item.fix.url;
      setActive(item.id);
      meta.start(input['channel']);
    } else if (here && item.kind === 'social-account-reconnect' && typeof input['network'] === 'string' && googleFeatureOf(input['network']) === null) {
      setActive(item.id);
      social.start(input['network'], go);
    } else if (item.fix.url) {
      onNavigate?.();
      if (/^https?:\/\//.test(item.fix.url)) window.open(item.fix.url, '_blank', 'noopener');
      else void navigate({ href: item.fix.url });
    } else if (item.fix.tool) {
      setBusy(item.id);
      try {
        const done = await api.changeNamed<{ skipped?: unknown }>(item.fix.tool, typeof item.fix.input === 'object' && item.fix.input !== null ? item.fix.input : {});
        api.cache.invalidate('needs-attention.list');
        const skipped = item.fix.tool === 'records.bulk.resume' && typeof done.data.skipped === 'number' ? done.data.skipped : 0;
        toast({ message: skipped > 0 ? t('shell.needsAttention.leftAsItWas', { label: item.fix.label, count: skipped }) : item.fix.label });
      } catch (caught) {
        toast({ message: errorOf(caught).message, tone: 'danger' });
      } finally {
        setBusy(null);
      }
    }
  };
  const waiting = meta.waiting ?? social.waiting;
  return { busy, fix, signingIn: waiting && active ? { item: active, waiting } : null };
}

export function AttentionList({ items, compact = false, names, onNavigate }: { items: readonly AttentionItem[]; compact?: boolean; names?: ReadonlyMap<string, string>; onNavigate?: () => void }) {
  const { t, format } = useApp();
  const { busy, fix, signingIn } = useAttentionFix(onNavigate);
  const metaOf = (item: AttentionItem) =>
    [item.subAccountId ? names?.get(item.subAccountId) : undefined, item.deadline ? t('shell.needsAttention.decideBy', { date: format.dateTime(new Date(item.deadline)) }) : undefined].filter((part) => part !== undefined).join(' · ');
  return (
    <ul className="flex flex-col divide-y divide-border" data-testid="needs-attention-list">
      {items.map((item) => (
        <li key={item.id} className="flex items-start gap-3 py-2.5" data-kind={item.kind}>
          <Icon icon={CircleAlert} size="sm" className="mt-0.5 shrink-0 text-warning" />
          <div className="flex min-w-0 flex-1 flex-col gap-0.5">
            <span className="text-body-medium text-text">{item.title}</span>
            {item.detail ? <span className={compact ? 'line-clamp-2 text-small text-text-muted' : 'text-small text-text-muted'}>{item.detail}</span> : null}
            {item.about?.kind === 'approval' ? <SelectionOf id={item.about.id} fallbackAction={item.title} compact /> : null}
            {signingIn?.item === item.id ? (
              <span className={signingIn.waiting.problem ? 'text-small text-danger' : 'text-small text-text-muted'} data-testid="attention-signing-in">
                {signingIn.waiting.problem ?? t('messaging.channels.signingInHint')}
              </span>
            ) : null}
            {metaOf(item) ? <span className="text-small text-text-muted">{metaOf(item)}</span> : null}
          </div>
          {item.fix.tool || item.fix.url ? (
            <Button size="sm" variant="secondary" className="pointer-coarse:h-control" disabled={busy === item.id} onClick={() => void fix(item)}>
              {item.fix.label}
            </Button>
          ) : null}
        </li>
      ))}
    </ul>
  );
}

type Shown<T> = Pick<Query<T>, 'data' | 'loading' | 'error'>;
const NOTHING = { data: undefined, loading: false, error: null } as const;

export function NeedsAttentionButton({ live, wholeAccount = false }: { live: boolean; wholeAccount?: boolean }) {
  return live ? <LiveNeedsAttention wholeAccount={wholeAccount} /> : <NeedsAttentionPopover list={NOTHING} decided={null} />;
}

function LiveNeedsAttention({ wholeAccount }: { wholeAccount: boolean }) {
  const list = useToolQuery('needs-attention.list', wholeAccount ? { wholeAccount: true } : {});
  const { session } = useSession();
  const names = useMemo(() => (wholeAccount && session ? new Map(session.subAccounts.map((s) => [s.id, s.name])) : undefined), [wholeAccount, session]);
  const { subAccountId } = useParams({ strict: false });
  const decided = wholeAccount ? '/agency/approvals' : subAccountId ? `/s/${subAccountId}/approvals` : null;
  return <NeedsAttentionPopover list={list} decided={decided} {...(names ? { names } : {})} />;
}

function NeedsAttentionPopover({ list, names, decided }: { list: Shown<{ items: AttentionItem[] }>; names?: ReadonlyMap<string, string>; decided: string | null }) {
  const { t } = useApp();
  const items = list.data?.items ?? [];
  const [open, setOpen] = useState(false);
  return (
    <Popover open={open} onOpenChange={setOpen}>
      <Tooltip label={t('shell.needsAttention.label')}>
        <PopoverTrigger asChild>
          <Button variant="ghost" size={items.length ? 'sm' : 'icon'} className={cn('h-control rounded-full px-2', COUNTED)} aria-label={t('shell.needsAttention.count', { count: items.length })} data-testid="needs-attention">
            <Icon icon={CircleAlert} />
            {items.length ? (
              <Badge tone="warning" className={COUNT}>
                {items.length}
              </Badge>
            ) : null}
          </Button>
        </PopoverTrigger>
      </Tooltip>
      <PopoverContent aria-label={t('shell.needsAttention.label')} className="w-96">
        <h2 className="pb-1 text-title-sm text-text">{t('shell.needsAttention.label')}</h2>
        {list.loading ? (
          <div className="flex flex-col gap-2 py-3">
            <Skeleton className="w-2/3" />
            <Skeleton className="w-1/2" />
          </div>
        ) : list.error ? (
          <p className="py-3 text-body text-danger">{list.error.message}</p>
        ) : items.length === 0 ? (
          <EmptyState className="py-6" icon={CircleAlert} title={t('shell.needsAttention.emptyTitle')} />
        ) : (
          <div className="max-h-96 overflow-y-auto">
            <AttentionList items={items} compact onNavigate={() => setOpen(false)} {...(names ? { names } : {})} />
          </div>
        )}
        {decided ? (
          <IfMay tool="approvals.list">
            <div className="-mx-1 mt-1 border-t border-border pt-1">
              <AppLink href={decided} onClick={() => setOpen(false)} className="flex h-control items-center rounded-sm px-1 text-body text-text-secondary hover:bg-hover hover:text-text" data-testid="needs-attention-decided">
                {t('shell.needsAttention.decided')}
              </AppLink>
            </div>
          </IfMay>
        ) : null}
      </PopoverContent>
    </Popover>
  );
}

interface NotificationsPage {
  notifications: Notification[];
  unread: number;
  cursor: string | null;
}

type MarkRead = (input: { ids: string[] } | { all: true }) => Promise<void>;

export function NotificationsButton({ live }: { live: boolean }) {
  return live ? <LiveNotifications /> : <NotificationsSheet list={NOTHING} />;
}

function LiveNotifications() {
  const api = useApi();
  const toast = useToast();
  const list = useToolQuery('notifications.list', { limit: 50 });
  const { session } = useSession();
  const { subAccountId } = useParams({ strict: false });
  const places = useMemo(() => (subAccountId || !session ? undefined : new Map(session.subAccounts.map((s) => [s.id, s.name]))), [subAccountId, session]);
  const markRead: MarkRead = async (input) => {
    try {
      await api.change('notifications.read', input);
      api.cache.invalidate('notifications.list');
      forgetUnobservedEverywhere('notifications.list');
    } catch (caught) {
      toast({ message: errorOf(caught).message, tone: 'danger' });
    }
  };
  return <NotificationsSheet list={list} onRead={markRead} {...(places ? { places } : {})} />;
}

function NotificationsSheet({ list, onRead, places }: { list: Shown<NotificationsPage>; onRead?: MarkRead; places?: ReadonlyMap<string, string> }) {
  const { t, format } = useApp();
  const navigate = useNavigate();
  const [open, setOpen] = useState(false);
  const unread = list.data?.unread ?? 0;
  const notifications = list.data?.notifications ?? [];
  const openOne = (n: Notification, page: string | null) => {
    if (!n.read) void onRead?.({ ids: n.ids.length > 0 ? n.ids : [n.id] });
    if (page === null) return;
    setOpen(false);
    void navigate({ href: page });
  };
  return (
    <Sheet open={open} onOpenChange={setOpen}>
      <Tooltip label={t('shell.notifications.label')}>
        <SheetTrigger asChild>
          <Button variant="ghost" size={unread ? 'sm' : 'icon'} className={cn('h-control rounded-full', COUNTED)} aria-label={t('shell.notifications.count', { count: unread })} data-testid="notifications">
            <Icon icon={Bell} />
            {unread ? (
              <Badge tone="accent" className={COUNT}>
                {unread}
              </Badge>
            ) : null}
          </Button>
        </SheetTrigger>
      </Tooltip>
      <SheetContent title={t('shell.notifications.label')} closeLabel={t('shell.close')}>
        {unread ? (
          <div className="flex justify-end pb-2">
            <Button size="sm" variant="ghost" className="pointer-coarse:h-control" onClick={() => void onRead?.({ all: true })} data-testid="notifications-read-all">
              <Icon icon={CheckCheck} size="sm" />
              {t('shell.notifications.readAll')}
            </Button>
          </div>
        ) : null}
        {list.loading ? (
          <div className="flex flex-col gap-2">
            <Skeleton className="w-2/3" />
            <Skeleton className="w-1/2" />
          </div>
        ) : list.error ? (
          <p className="text-body text-danger">{list.error.message}</p>
        ) : notifications.length === 0 ? (
          <EmptyState icon={Bell} title={t('shell.notifications.emptyTitle')} />
        ) : (
          <ul className="flex flex-col divide-y divide-border" data-testid="notifications-list">
            {notifications.map((n) => {
              const page = pageOfNotification(n.about) ?? n.url;
              const place = n.subAccountId ? places?.get(n.subAccountId) : undefined;
              return (
                <li key={n.id} data-testid="notification" data-about={n.about?.kind} data-page={page ?? undefined} data-count={n.count}>
                  <button
                    type="button"
                    className="flex w-full items-start gap-2 py-2.5 text-start hover:bg-hover"
                    onClick={() => openOne(n, page)}
                    aria-label={n.read ? n.title : t('shell.notifications.unreadItem', { title: n.title })}
                  >
                    <span className={n.read ? 'mt-1.5 size-2 shrink-0' : 'mt-1.5 size-2 shrink-0 rounded-full bg-accent'} />
                    <span className="flex min-w-0 flex-1 flex-col gap-0.5">
                      <span className={n.read ? 'text-body text-text' : 'text-body-medium text-text'}>{n.title}</span>
                      {n.about?.name && !n.title.includes(n.about.name) ? (
                        <span className="truncate text-small text-text" data-testid="notification-about">
                          {n.about.name}
                        </span>
                      ) : null}
                      {n.body ? <span className="text-small text-text-muted">{n.body}</span> : null}
                      <span className="text-small text-text-muted">
                        {place ? `${place} · ` : ''}
                        {format.dateTime(new Date(n.at))}
                        {n.count > 1 ? ` · ${t('shell.notifications.times', { count: format.number(n.count) })}` : ''}
                      </span>
                      {n.kind === 'grant.revoked' && page ? (
                        <span className="text-small text-text-accent" data-testid="notification-action">
                          {t('shell.notifications.reconnect')}
                        </span>
                      ) : null}
                    </span>
                  </button>
                </li>
              );
            })}
          </ul>
        )}
      </SheetContent>
    </Sheet>
  );
}
