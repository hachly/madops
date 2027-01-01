// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, Dialog, DialogContent, EmptyState, Icon, Popover, PopoverContent, PopoverTrigger, Sheet, SheetContent, SheetTrigger, Skeleton, Tooltip, cn } from '@mados/ui';
import { useNavigate, useParams } from '@tanstack/react-router';
import { Bell, Check, CheckCheck, CircleAlert } from 'lucide-react';
import { Fragment, useEffect, useMemo, useRef, useState, type ReactNode } from 'react';
import { forgetUnobservedEverywhere, useApi, useScopedApi, useSession, useToolQuery, type Query } from '../api/api-context.tsx';
import { isSingleBusiness } from '../api/session.ts';
import { errorOf } from '../api/tools.ts';
import { useApp } from '../app-context.tsx';
import { AppLink } from '../account/parts.tsx';
import { pageOfKind } from '../records/routes.ts';
import { mayShow, useMay } from '../shared/may.tsx';
import { ApprovalButtons } from '../shared/workflow-approval.tsx';
import { SelectionOf } from '../shared/approval-selection.tsx';
import { googleFeatureOf } from '../shared/google-disclosure.tsx';
import { META_SIGN_IN, signingInHint, useMetaSignIn, useSocialSignIn, type Waiting } from '../shared/reconnect.tsx';
import type { SignInPhase } from '../shared/sign-in-wait.tsx';
import { useOpenAssistant } from './assistant-panel.tsx';
import { AccountScope, useAccountStaff } from './scope.tsx';
import { useToast } from './toasts.tsx';
import { usePagedList } from '../shared/pages.tsx';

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
  dismissible: boolean;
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

export function pageOfNotification(about: NotificationAbout | null): string | null {
  if (about === null) return null;
  if ((about.kind === 'sites-generation' || about.kind === 'sites-work') && about.page?.startsWith(`/s/${about.subAccountId}/sites`)) return about.page;
  const route = pageOfKind(about.kind);
  return route === null ? null : route.replace('$subAccountId', about.subAccountId).replace('$recordId', about.id);
}

const COUNTED = 'relative max-md:w-control max-md:px-0';
const COUNT = 'max-md:pointer-events-none max-md:absolute max-md:start-1/2 max-md:top-0.5 max-md:h-4 max-md:min-w-4 max-md:px-1 max-md:text-caption';
const counted = (count: number) => (count > 99 ? '99+' : count);

const inputOf = (item: AttentionItem): Record<string, unknown> => (typeof item.fix.input === 'object' && item.fix.input !== null ? (item.fix.input as Record<string, unknown>) : {});

const ONE_TAP: ReadonlySet<string> = new Set([
  'apps.scopes.approve',
  'brands.email-domain.set',
  'channel-accounts.connect',
  'email-campaigns.rss.update',
  'email-domains.verify',
  'grants.confirm',
  'keys.confirm',
  'phone-numbers.link-campaign',
  'reports.schedules.update',
  'routines.takeover',
  'sites.git.disconnect',
  'sites.git.sync',
]);

const RESUME_SENDS = 'records.bulk.resume';
const RELEASE_TEXTS = 'live-ai-agents.texts.release';
const RETRY_SIGNUP = 'client-plans.signups.retry';
const runsAtOnce = (item: AttentionItem, tool: string) => ONE_TAP.has(tool) || (tool === RETRY_SIGNUP && item.about?.kind !== 'plan-signup');

interface FixQuestionProps {
  item: AttentionItem;
  onClose: () => void;
  onRun: () => void;
  onOpen: (href: string) => void;
}

function FixQuestion({ item, onClose, onRun, onOpen }: FixQuestionProps) {
  const { t } = useApp();
  const { tool, label } = item.fix;
  const erases = tool === 'erasure-requests.complete';
  const workflowId = tool === 'workflows.publish' && item.about?.kind === 'workflow' ? item.about.id : null;
  const workflow = useToolQuery('workflows.get', workflowId ? { id: workflowId } : null);
  const reading = workflowId !== null && !workflow.data && !workflow.error;
  const unpublished = workflowId !== null && workflow.data?.hasDraftChanges !== false;
  const more = workflowId ? t('shell.needsAttention.goesLive') : tool === RETRY_SIGNUP ? t('shell.needsAttention.invites') : null;
  const description = erases ? t('privacy.erasure.eraseDescription') : item.detail;
  const danger = erases || /\.(erase|delete)$/.test(tool ?? '');
  return (
    <Dialog open onOpenChange={(open) => (open ? null : onClose())}>
      <DialogContent title={erases ? t('privacy.erasure.eraseTitle') : item.title} {...(description ? { description } : {})} closeLabel={t('shell.close')} data-testid="attention-ask">
        <div className="flex flex-col gap-3">
          {erases ? <p className="text-body-medium wrap-anywhere text-text">{item.title}</p> : null}
          {more ? <p className="text-body text-text">{more}</p> : null}
          <div className="flex flex-wrap justify-end gap-2 pt-2">
            <Button variant="ghost" onClick={onClose}>
              {t('records.cancel')}
            </Button>
            <Button variant={danger ? 'danger' : unpublished ? 'secondary' : 'primary'} className="max-w-full" disabled={reading} onClick={onRun} data-testid="attention-ask-confirm">
              <span className="truncate">{label}</span>
            </Button>
            {unpublished && !reading ? (
              <Button variant="primary" onClick={() => onOpen(`${item.subAccountId ? `/s/${item.subAccountId}/automation` : '/agency'}/workflows/${workflowId}`)} data-testid="attention-ask-open">
                {t('shell.needsAttention.openWorkflow')}
              </Button>
            ) : null}
          </div>
        </div>
      </DialogContent>
    </Dialog>
  );
}

export function useAttentionFix(onNavigate?: () => void): { busy: string | null; fix: (item: AttentionItem) => Promise<void>; question: ReactNode; signingIn: { item: string; waiting: Waiting; phase: SignInPhase | null; busy: boolean } | null } {
  const api = useApi();
  const toast = useToast();
  const { t } = useApp();
  const navigate = useNavigate();
  const { subAccountId } = useParams({ strict: false });
  const openAssistant = useOpenAssistant();
  const elsewhere = useRef<string | null>(null);
  const meta = useMetaSignIn(() => {
    if (elsewhere.current) void navigate({ href: elsewhere.current });
  });
  const social = useSocialSignIn();
  const [busy, setBusy] = useState<string | null>(null);
  const [active, setActive] = useState<string | null>(null);
  const [asking, setAsking] = useState<AttentionItem | null>(null);
  const client = asking?.fix.tool === RESUME_SENDS ? asking.subAccountId : null;
  const place = useScopedApi(api.session, client ?? (api.accountScope ? null : api.subAccountId));
  const run = async (item: AttentionItem, tool: string) => {
    setBusy(item.id);
    try {
      let done = await place.changeNamed<{ skipped?: unknown; left?: number }>(tool, inputOf(item));
      api.cache.invalidate('needs-attention.list', 'approvals.list');
      for (let left = Infinity; tool === RELEASE_TEXTS && done.data.left && done.data.left < left; ) {
        left = done.data.left;
        done = await place.changeNamed(tool, inputOf(item));
        api.cache.invalidate('needs-attention.list');
      }
      const skipped = tool === RESUME_SENDS && typeof done.data.skipped === 'number' ? done.data.skipped : 0;
      toast({ message: skipped > 0 ? t('shell.needsAttention.leftAsItWas', { label: item.fix.label, count: skipped }) : item.fix.label });
    } catch (caught) {
      const error = errorOf(caught);
      toast({ message: error.message, tone: 'danger', reason: error.body.reason });
    } finally {
      setBusy(null);
    }
  };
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
      social.cancel();
      meta.start(input['channel']);
    } else if (here && item.kind === 'social-account-reconnect' && typeof input['network'] === 'string' && googleFeatureOf(input['network']) === null) {
      setActive(item.id);
      meta.cancel();
      social.start(input['network'], go);
    } else if (here && item.about?.kind === 'assistant-chat' && openAssistant) {
      onNavigate?.();
      openAssistant({ chatId: item.about.id });
    } else if (item.fix.url) {
      onNavigate?.();
      if (/^https?:\/\//.test(item.fix.url)) window.open(item.fix.url, '_blank', 'noopener');
      else void navigate({ href: item.fix.url });
    } else if (item.fix.tool) {
      if (runsAtOnce(item, item.fix.tool)) await run(item, item.fix.tool);
      else setAsking(item);
    }
  };
  const question = asking ? (
    <FixQuestion
      item={asking}
      onClose={() => setAsking(null)}
      onRun={() => {
        setAsking(null);
        if (asking.fix.tool) void run(asking, asking.fix.tool);
      }}
      onOpen={(href) => {
        setAsking(null);
        onNavigate?.();
        void navigate({ href });
      }}
    />
  ) : null;
  const waiting = meta.waiting ?? social.waiting;
  return { busy, fix, question, signingIn: waiting && active ? { item: active, waiting, phase: meta.waiting ? meta.phase : social.phase, busy: meta.busy || social.busy } : null };
}

const putAway = new Set<string>();
const raisedAt = (item: AttentionItem) => `${item.id} ${item.createdAt}`;

export function AttentionList({ items, compact = false, names, onNavigate }: { items: readonly AttentionItem[]; compact?: boolean; names?: ReadonlyMap<string, string>; onNavigate?: () => void }) {
  const { t, format } = useApp();
  const api = useApi();
  const toast = useToast();
  const { busy, fix, question, signingIn } = useAttentionFix(onNavigate);
  const show = () => api.cache.update<{ items: AttentionItem[] }>('needs-attention.list', (data) => ({ ...data }));
  const done = async (item: AttentionItem) => {
    putAway.add(raisedAt(item));
    show();
    try {
      await api.change('needs-attention.dismiss', { id: item.id });
    } catch (caught) {
      putAway.delete(raisedAt(item));
      show();
      toast({ message: errorOf(caught).message, tone: 'danger' });
    }
  };
  const metaOf = (item: AttentionItem) =>
    [item.subAccountId ? names?.get(item.subAccountId) : undefined, item.deadline ? t('shell.needsAttention.decideBy', { date: format.dateTime(new Date(item.deadline)) }) : undefined].filter((part) => part !== undefined).join(' · ');
  return (
    <ul className="flex flex-col divide-y divide-border" data-testid="needs-attention-list">
      {items.map((item) => (
        <li key={item.id} className="flex items-start gap-3 py-2.5" data-kind={item.kind}>
          <Icon icon={CircleAlert} size="sm" className="mt-0.5 shrink-0 text-warning" />
          <div className="flex min-w-0 flex-1 flex-wrap items-start gap-x-3 gap-y-2">
            <div className="flex min-w-0 flex-1 basis-48 flex-col gap-0.5 wrap-anywhere">
              <span className="text-body-medium text-text">{item.title}</span>
              {item.detail ? <span className={compact ? 'line-clamp-2 text-small text-text-muted' : 'text-small text-text-muted'}>{item.detail}</span> : null}
              {item.about?.kind === 'approval' ? <SelectionOf id={item.about.id} said={item.title} compact /> : null}
              {signingIn?.item === item.id ? (
                <span className={signingIn.waiting.problem ? 'text-small text-danger' : 'text-small text-text-muted'} data-testid="attention-signing-in">
                  {signingIn.waiting.problem ?? signingInHint(t, signingIn.phase)}
                </span>
              ) : null}
              {metaOf(item) ? <span className="text-small text-text-muted">{metaOf(item)}</span> : null}
            </div>
            {item.fix.tool || item.fix.url ? (
              <Button size="sm" variant="secondary" className="max-w-full pointer-coarse:h-control" disabled={busy === item.id || (signingIn?.item === item.id && signingIn.busy)} onClick={() => void fix(item)}>
                <span className="truncate">{item.fix.label}</span>
              </Button>
            ) : null}
            {item.about?.kind === 'workflow-approval-request' && item.subAccountId ? <ApprovalButtons id={item.about.id} seen={(item.fix.input as { seen: string }).seen} subAccountId={item.subAccountId} /> : null}
          </div>
          {item.dismissible ? (
            <Tooltip label={t('shell.needsAttention.done')}>
              <Button size="icon-sm" variant="ghost" className="pointer-coarse:size-control" aria-label={`${t('shell.needsAttention.done')}: ${item.title}`} onClick={() => void done(item)} data-testid="attention-done">
                <Icon icon={Check} size="sm" />
              </Button>
            </Tooltip>
          ) : null}
        </li>
      ))}
      {question}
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
  const [account, setAccount] = useState<AccountRead | null>(null);
  const here = list.data?.items;
  const ofAccount = useMemo(() => (account?.items ?? []).filter((item) => item.subAccountId === null && here?.some((shown) => shown.id === item.id) !== true), [account, here]);
  return (
    <>
      {!wholeAccount && isSingleBusiness(session) ? (
        <AccountScope>
          <AccountAttention onRead={setAccount} />
        </AccountScope>
      ) : null}
      <NeedsAttentionPopover list={list} ofAccount={ofAccount} decided={decided} {...(account ? { onOpen: account.refresh } : {})} {...(names ? { names } : {})} />
    </>
  );
}

interface AccountRead {
  items: AttentionItem[];
  refresh: () => Promise<void>;
}

function AccountAttention({ onRead }: { onRead: (read: AccountRead) => void }) {
  const { data, refresh } = useToolQuery('needs-attention.list', useAccountStaff() === true ? {} : null);
  useEffect(() => {
    if (data) onRead({ items: data.items, refresh });
  }, [data, refresh, onRead]);
  return null;
}

function NeedsAttentionPopover({ list, ofAccount = [], names, decided, onOpen }: { list: Shown<{ items: AttentionItem[] }>; ofAccount?: readonly AttentionItem[]; names?: ReadonlyMap<string, string>; decided: string | null; onOpen?: () => Promise<void> }) {
  const { t } = useApp();
  const shown = (item: AttentionItem) => !putAway.has(raisedAt(item));
  const own = (list.data?.items ?? []).filter(shown);
  const account = ofAccount.filter(shown);
  const count = own.length + account.length;
  const [open, setOpen] = useState(false);
  const opened = (next: boolean) => {
    setOpen(next);
    if (next) void onOpen?.();
  };
  const Decided = onOpen ? AccountScope : Fragment;
  const listed = { compact: true, onNavigate: () => setOpen(false), ...(names ? { names } : {}) };
  return (
    <Popover open={open} onOpenChange={opened}>
      <Tooltip label={t('shell.needsAttention.label')}>
        <PopoverTrigger asChild>
          <Button variant="ghost" size={count ? 'sm' : 'icon'} className={cn('h-control rounded-full px-2', COUNTED)} aria-label={t('shell.needsAttention.count', { count })} data-testid="needs-attention">
            <Icon icon={CircleAlert} />
            {count ? (
              <Badge tone="warning" className={COUNT}>
                {counted(count)}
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
        ) : count === 0 ? (
          <EmptyState className="py-6" icon={CircleAlert} title={t('shell.needsAttention.emptyTitle')} />
        ) : (
          <div className="flex max-h-96 flex-col divide-y divide-border overflow-y-auto">
            {account.length ? (
              <AccountScope>
                <AttentionList items={account} {...listed} />
              </AccountScope>
            ) : null}
            {own.length ? <AttentionList items={own} {...listed} /> : null}
          </div>
        )}
        {decided ? (
          <Decided>
            <DecidedEarlier href={decided} onOpen={() => setOpen(false)} />
          </Decided>
        ) : null}
      </PopoverContent>
    </Popover>
  );
}

const DECIDED = ['approvals.list', 'workflows.approvals.list'] as const;

function DecidedEarlier({ href, onOpen }: { href: string; onOpen: () => void }) {
  const { t } = useApp();
  const { may, probe } = useMay(DECIDED);
  const asked = useToolQuery('approvals.list', may !== undefined && mayShow(may, DECIDED[0]) ? { limit: 100 } : null).data?.approvals;
  const steps = useToolQuery('workflows.approvals.list', may !== undefined && mayShow(may, DECIDED[1]) ? { limit: 20 } : null).data?.requests;
  if (![...(asked ?? []), ...(steps ?? [])].some((approval) => approval.decidedAt !== null)) return probe;
  return (
    <div className="-mx-1 mt-1 border-t border-border pt-1">
      <AppLink href={href} onClick={onOpen} className="flex h-control items-center rounded-sm px-1 text-body text-text-secondary hover:bg-hover hover:text-text" data-testid="needs-attention-decided">
        {t('shell.needsAttention.decided')}
      </AppLink>
    </div>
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
  const list = usePagedList('notifications.list', { limit: 50 });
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
  return <NotificationsSheet list={list} pager={list.pager} onRead={markRead} {...(places ? { places } : {})} />;
}

function NotificationsSheet({ list, pager, onRead, places }: { list: Shown<NotificationsPage>; pager?: ReactNode; onRead?: MarkRead; places?: ReadonlyMap<string, string> }) {
  const { t, format } = useApp();
  const navigate = useNavigate();
  const [open, setOpen] = useState(false);
  const unread = list.data?.unread ?? 0;
  const notifications = list.data?.notifications ?? [];
  const openOne = (n: Notification, page: string | null) => {
    if (!n.read) void onRead?.({ ids: n.ids.length > 0 ? n.ids : [n.id] });
    if (page === null) return;
    setOpen(false);
    if (/^https?:\/\//.test(page)) window.open(page, '_blank', 'noopener');
    else void navigate({ href: page });
  };
  return (
    <Sheet open={open} onOpenChange={setOpen}>
      <Tooltip label={t('shell.notifications.label')}>
        <SheetTrigger asChild>
          <Button variant="ghost" size={unread ? 'sm' : 'icon'} className={cn('h-control rounded-full', COUNTED)} aria-label={t('shell.notifications.count', { count: unread })} data-testid="notifications">
            <Icon icon={Bell} />
            {unread ? (
              <Badge tone="accent" className={COUNT}>
                {counted(unread)}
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
                    <span className="flex min-w-0 flex-1 flex-col gap-0.5 wrap-anywhere">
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
        {pager}
      </SheetContent>
    </Sheet>
  );
}
