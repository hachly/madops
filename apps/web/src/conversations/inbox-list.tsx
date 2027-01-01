// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { dateOf } from '@mados/shared/local-time';
import {
  Badge,
  BulkBar,
  Button,
  Checkbox,
  EmptyState,
  Icon,
  Input,
  Menu,
  MenuContent,
  MenuItem,
  MenuLabel,
  MenuSeparator,
  MenuTrigger,
  Mono,
  Notice,
  Popover,
  PopoverContent,
  PopoverTrigger,
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
  Skeleton,
  Switch,
  cn,
} from '@mados/ui';
import { Link, useNavigate, useRouter } from '@tanstack/react-router';
import { ArrowDownUp, Bookmark, Check, CheckCheck, ChevronDown, CircleAlert, Download, Eye, Inbox, LifeBuoy, ListFilter, Mail, MailOpen, RotateCcw, Search, SearchX, SquarePen, Star, Trash2, UserPlus, Users, X, type LucideIcon } from 'lucide-react';
import { useEffect, useRef, useState, type MouseEvent, type ReactNode, type RefObject } from 'react';
import { today } from '../i18n/format.ts';
import { prepareEmail, prepareEmailCore } from './email-editor.tsx';
import { useIdleScreen, usePrepareOnIntent } from '../routes/intent.ts';
import { prepareOpen } from './open-screen.ts';
import { useListSearch } from '../shared/list-search.ts';
import { useApi, useToolQuery } from '../api/api-context.tsx';
import { errorOf } from '../api/tools.ts';
import { useToast } from '../shell/toasts.tsx';
import { ANY, DEFAULT_INBOX, filterOf, inboxInput, useInboxTotals, type InboxState, type Scope, type StatusView } from './inbox-state.ts';
import { useConversationChange } from './change.ts';
import { useApp } from '../app-context.tsx';
import type { MessageKey } from '../i18n/translator.ts';
import { MessagingPageItems } from '../messaging/pages-menu.tsx';
import { PersonPicker } from '../shared/people.tsx';
import { useContactPage, type ListedContact } from '../shared/contact-page.ts';
import { TagPicker } from '../shared/tag-picker.tsx';
import { clock, isMissed } from '../messaging/phone/types.ts';
import { channelIcon } from './channel-icon.ts';
import { ContactAvatar, ContactLabel, ContactName, ContactPhoto, useSender } from './contact-name.tsx';
import { previewKey } from './message-media.tsx';
import { CHANNELS, channelText, CONVERSATION_READS, STATUSES, type Conversation, type InboxView } from './types.ts';
import { usePagedList } from '../shared/pages.tsx';

export { ContactAvatar, ContactName };

const SCOPES: readonly Scope[] = ['all', 'mine', 'followed', 'unassigned'];
const SCOPE_ICONS: Record<Scope, LucideIcon> = { all: Inbox, mine: UserPlus, followed: Eye, unassigned: Users };

function stateOfView(view: InboxView): InboxState {
  const f = view.filter;
  return {
    viewId: view.id,
    scope: f.assignee === 'me' ? 'mine' : f.assignee === 'nobody' ? 'unassigned' : f.followed === true ? 'followed' : 'all',
    channel: f.channel ?? ANY,
    status: f.status ?? 'any',
    unread: f.unread === true,
    starred: f.starred === true,
    openTicket: f.openTicket === true,
    assignee: f.assignee !== undefined && f.assignee !== 'me' && f.assignee !== 'nobody' ? f.assignee : null,
    tag: f.tags?.[0] ?? null,
    lastDirection: f.lastDirection ?? null,
    sla: f.sla ?? null,
    sort: 'newest',
  };
}

function filtersOn(state: InboxState): number {
  return [state.channel !== ANY, state.status !== DEFAULT_INBOX.status, state.openTicket, state.assignee !== null, state.tag !== null, state.lastDirection !== null, state.sla !== null].filter(Boolean).length;
}

type ListTab = 'unread' | 'all' | 'starred';
const TABS: readonly { id: ListTab; icon: LucideIcon }[] = [
  { id: 'unread', icon: MailOpen },
  { id: 'all', icon: Inbox },
  { id: 'starred', icon: Star },
];
const tabOf = (state: InboxState): ListTab => (state.unread ? 'unread' : state.starred ? 'starred' : 'all');

export function waited(ms: number): string {
  const minutes = Math.max(0, Math.floor(ms / 60_000));
  if (minutes < 60) return `${String(minutes)}m`;
  const hours = Math.floor(minutes / 60);
  if (hours < 48) return `${String(hours)}h ${String(minutes % 60)}m`;
  return `${String(Math.floor(hours / 24))}d ${String(hours % 24)}h`;
}

function MessagePreview({ last }: { last: NonNullable<Conversation['lastMessage']> }) {
  const { t } = useApp();
  const sender = useSender();
  const none = last.body.trim() === '' ? previewKey(last) : null;
  const text = none === null ? last.body : t(none);
  if (last.direction !== 'outbound') return <>{text}</>;
  const { own, name } = sender(last);
  return <>{own ? t('conversations.list.you', { text }) : name ? t('conversations.list.agent', { agent: name, text }) : text}</>;
}

function CallPreview({ last }: { last: NonNullable<Conversation['lastMessage']> }) {
  const { t } = useApp();
  const call = last.call;
  const inbound = (call?.direction ?? last.direction) === 'inbound';
  const missed = call !== null && isMissed(call);
  const what = last.kind === 'voicemail' ? t('conversations.list.voicemail') : missed ? t('conversations.list.callMissed') : inbound ? t('conversations.list.callIn') : t('conversations.list.callOut');
  const seconds = call?.durationSeconds ?? 0;
  return <>{seconds > 0 ? t('conversations.list.callTime', { call: what, time: clock(seconds) }) : what}</>;
}

function LastLine({ last }: { last: Conversation['lastMessage'] }) {
  const { t } = useApp();
  return last ? last.kind === 'call' || last.kind === 'voicemail' ? <CallPreview last={last} /> : <MessagePreview last={last} /> : t('conversations.list.noMessages');
}

const UNSENT: Readonly<Record<string, MessageKey>> = { blocked: 'conversations.state.blockedTitle', failed: 'conversations.state.failed', undelivered: 'conversations.state.undelivered' };

function Row({
  conversation,
  contact,
  loadingContact,
  subAccountId,
  current,
  picked,
  onPick,
}: {
  conversation: Conversation;
  contact: ListedContact | undefined;
  loadingContact: boolean;
  subAccountId: string;
  current: boolean;
  picked: boolean;
  onPick: (event: { shiftKey: boolean }, on: boolean) => void;
}) {
  const { t, format, prefs } = useApp();
  const run = useConversationChange();
  const email = conversation.channel === 'email' || conversation.channel === 'feedback';
  const intent = usePrepareOnIntent(email && !current ? prepareEmail : null, 25);
  const unread = conversation.unreadCount > 0;
  const star = (event: MouseEvent) => {
    event.preventDefault();
    event.stopPropagation();
    void run('conversations.update', { id: conversation.id, starred: !conversation.starred }, conversation.starred ? t('conversations.unstarred') : t('conversations.starred'));
  };
  const last = conversation.lastMessage;
  const unsent = last?.direction === 'outbound' && last.status ? UNSENT[last.status] : undefined;
  const followedUp = last?.direction === 'outbound' && !unsent && !unread;
  const at = new Date(conversation.lastActivityAt);
  const isToday = dateOf(at.getTime(), prefs.timeZone) === today(prefs.timeZone);
  const late = conversation.sla === 'due-soon' || conversation.sla === 'overdue';
  const badges = (conversation.status === 'snoozed' && conversation.snoozedUntil !== null) || conversation.openTicketId !== null || Boolean(conversation.draft) || late;
  return (
    <li
      className={cn(
        'group relative flex border-b border-border transition-colors hover:bg-hover',
        current && 'bg-hover',
        picked && 'bg-selected hover:bg-selected',
      )}
    >
      <span className={cn('absolute start-3 top-3 z-10 flex size-8 items-center justify-center rounded-full bg-surface opacity-0 transition-opacity focus-within:opacity-100 group-hover:opacity-100 pointer-coarse:static pointer-coarse:size-auto pointer-coarse:items-start pointer-coarse:bg-transparent pointer-coarse:ps-3 pointer-coarse:pt-3.5 pointer-coarse:opacity-100', picked && 'opacity-100')}>
        <Checkbox
          checked={picked}
          aria-label={t('conversations.bulk.pick')}
          onClick={(e) => {
            e.preventDefault();
            onPick({ shiftKey: e.shiftKey }, !picked);
          }}
          data-testid="conversation-pick"
        />
      </span>
      <Link
        to="/s/$subAccountId/conversations/$conversationId"
        params={{ subAccountId, conversationId: conversation.id }}
        aria-current={current ? 'page' : undefined}
        className="flex min-w-0 flex-1 gap-3 px-3 py-2.5"
        {...intent}
        data-testid="conversation-row"
        data-unread={unread ? 'true' : 'false'}
      >
        <span className="relative h-fit shrink-0">
          <ContactPhoto row={contact} size={32} />
        </span>
        <span className="flex min-w-0 flex-1 flex-col gap-0.5">
          <span className="flex items-center gap-2">
            <ContactLabel row={contact} loading={loadingContact} className={cn('min-w-0 flex-1 truncate', unread ? 'text-body-strong text-text' : 'text-body-medium text-text')} />
            <span className={cn('shrink-0 font-mono text-mono-meta', unread ? 'text-text' : 'text-text-muted')}>{isToday ? format.time(at) : format.date(at)}</span>
          </span>
          <span className="flex items-center gap-2 pe-7 pointer-coarse:pe-9">
            <span className={cn('min-w-0 flex-1 truncate text-body', unread ? 'text-text-secondary' : 'text-text-muted')}>
              <LastLine last={last} />
            </span>
            {unread ? (
              <Badge tone="accent" aria-label={t('conversations.list.unread', { count: format.number(conversation.unreadCount) })} data-testid="unread-count">
                {format.number(conversation.unreadCount)}
              </Badge>
            ) : null}
          </span>
          <span className="flex items-center gap-1.5 font-mono text-mono-meta text-text-muted">
            <Icon icon={channelIcon(conversation.channel)} size="xs" />
            <span>{t(channelText(conversation.channel))}</span>
            {unsent ? (
              <span className="inline-flex items-center gap-1 text-danger" data-testid="conversation-not-sent">
                <Icon icon={CircleAlert} size="xs" />
                {t(unsent)}
              </span>
            ) : null}
            {!late && !followedUp && conversation.waitingSince ? <span>{t('conversations.list.waiting', { time: waited(Date.now() - Date.parse(conversation.waitingSince)) })}</span> : null}
          </span>
          {badges ? (
            <span className="flex flex-wrap items-center gap-1 pt-0.5 text-caption text-text-muted">
              {conversation.status === 'snoozed' && conversation.snoozedUntil ? <Badge>{t('conversations.snoozedUntil', { time: format.dateTime(new Date(conversation.snoozedUntil)) })}</Badge> : null}
              {late && conversation.waitingSince ? (
                <Badge tone={conversation.sla === 'overdue' ? 'danger' : 'warning'} data-testid="sla-badge" data-sla={conversation.sla}>
                  {t(`conversations.sla.badge.${conversation.sla}` as MessageKey, { time: waited(Date.now() - Date.parse(conversation.waitingSince)) })}
                </Badge>
              ) : null}
              {conversation.openTicketId ? <Badge tone="warning">{t('conversations.ticket.badge')}</Badge> : null}
              {conversation.draft ? <span>{conversation.draft.suggested ? t('conversations.list.suggested') : t('conversations.list.draft')}</span> : null}
            </span>
          ) : null}
        </span>
      </Link>
      <button
        type="button"
        aria-label={conversation.starred ? t('conversations.unstar') : t('conversations.star')}
        aria-pressed={conversation.starred}
        onClick={star}
        className={cn(
          'absolute end-2 top-7 inline-flex size-control-sm items-center justify-center rounded-sm hover:bg-hover pointer-coarse:end-1 pointer-coarse:top-6 pointer-coarse:size-control',
          conversation.starred ? 'text-warning' : 'text-text-muted opacity-0 focus-visible:opacity-100 group-hover:opacity-100 pointer-coarse:opacity-100',
        )}
        data-testid="conversation-star"
      >
        <Icon icon={Star} size="sm" className={conversation.starred ? 'fill-current' : ''} />
      </button>
    </li>
  );
}

function Matched({ text, q }: { text: string; q: string }) {
  const words = q.split(/\s+/).filter((w) => w.length > 1).sort((a, b) => b.length - a.length).map((w) => w.replace(/[.*+?^${}()|[\]\\]/g, '\\$&'));
  if (!words.length) return text;
  const pattern = new RegExp(`(${words.join('|')})`, 'gi');
  return text.split(pattern).map((part, i) => (i % 2 ? <strong key={i} className="text-small-medium text-text" data-testid="search-match">{part}</strong> : part));
}

function SearchResults({ q, subAccountId }: { q: string; subAccountId: string }) {
  const { t, format } = useApp();
  const found = usePagedList('conversations.search', { q, limit: 50 });
  const people = found.data?.conversations ?? [];
  const contacts = useContactPage([...people, ...(found.data?.hits ?? [])].map((x) => x.contactId));
  if (found.error) return <Notice tone="danger" className="m-4" title={t('conversations.search.error')} description={found.error.message} />;
  if (!found.data) return <Skeleton className="m-4 w-40" />;
  if (people.length + found.data.hits.length === 0) return <EmptyState icon={SearchX} title={t('conversations.search.none', { q })} />;
  const row = (conversationId: string | null, contactId: string, at: string, line: ReactNode) => (
    <Link
      {...(conversationId ? { to: '/s/$subAccountId/conversations/$conversationId', params: { subAccountId, conversationId } } : { to: '/s/$subAccountId/contacts/$recordId', params: { subAccountId, recordId: contactId } })}
      className="flex flex-col gap-0.5 border-b border-border px-4 py-list-item-padding-y hover:bg-hover"
    >
      <div className="flex items-center gap-2">
        <ContactLabel row={contacts.rows.get(contactId)} loading={contacts.loading} className="min-w-0 flex-1 truncate text-body-medium text-text" />
        <Mono className="text-mono-meta text-text-muted">{format.date(new Date(at))}</Mono>
      </div>
      <span className="truncate text-small text-text-secondary">{line}</span>
    </Link>
  );
  return (
    <>
      {people.length ? (
        <>
          <h3 className="px-4 pt-3 pb-1 text-small-medium text-text-muted">{t('conversations.search.people')}</h3>
          <ul aria-label={t('conversations.search.people')} data-testid="search-people">
            {people.map((c) => (
              <li key={c.id}>{row(c.id, c.contactId, c.lastActivityAt, <LastLine last={c.lastMessage} />)}</li>
            ))}
          </ul>
          {found.data.hits.length ? <h3 className="px-4 pt-3 pb-1 text-small-medium text-text-muted">{t('conversations.search.messages')}</h3> : null}
        </>
      ) : null}
      {found.data.hits.length ? (
        <ul aria-label={t('conversations.search.results', { count: format.number(found.data.count) })} data-testid="search-results">
          {found.data.hits.map((hit) => (
            <li key={hit.messageId}>{row(hit.conversationId, hit.contactId, hit.at, <Matched text={hit.snippet} q={q} />)}</li>
          ))}
        </ul>
      ) : null}
      {found.pager}
    </>
  );
}

export function useExport(): (ids: string[], format: 'csv' | 'pdf') => Promise<boolean> {
  const api = useApi();
  const toast = useToast();
  return async (ids, format) => {
    const tab = format === 'pdf' ? window.open('', '_blank') : null;
    if (tab) tab.opener = null;
    try {
      const made = await api.call('conversations.export', { conversationIds: ids, format });
      if (tab) tab.location.href = made.url;
      else window.open(made.url, '_blank', 'noopener');
      return true;
    } catch (error) {
      tab?.close();
      toast({ message: errorOf(error).message, tone: 'danger' });
      return false;
    }
  };
}

const TAP = 'pointer-coarse:size-control';

function Bulk({ ids, trash, onDone }: { ids: string[]; trash: boolean; onDone: () => void }) {
  const { t, format } = useApp();
  const api = useApi();
  const toast = useToast();
  const exportAs = useExport();
  const [busy, setBusy] = useState(false);
  const run = async (tool: string, input: (id: string) => object, done: string, many = false) => {
    setBusy(true);
    try {
      if (many) await api.changeNamed(tool, { ids });
      else for (const id of ids) await api.changeNamed(tool, input(id));
      toast({ message: done });
    } catch (error) {
      toast({ message: (error as Error).message, tone: 'danger' });
    } finally {
      api.cache.invalidate(...CONVERSATION_READS);
      setBusy(false);
      onDone();
    }
  };
  const count = format.number(ids.length);
  return (
    <BulkBar
      className="min-h-0 min-w-0 flex-1 flex-nowrap rounded-none border-0 bg-transparent p-0 max-sm:flex-wrap max-sm:gap-x-1"
      actionsClassName="max-sm:gap-0"
      label={t('conversations.bulk.picked', { count })}
      data-testid="bulk-bar"
      actions={
        <>
          {trash ? (
            <Button size="sm" variant="ghost" className="pointer-coarse:h-control" disabled={busy} onClick={() => void run('conversations.restore', (id) => ({ id }), t('conversations.bulk.restored', { count }))} data-testid="bulk-restore">
              <Icon icon={RotateCcw} size="sm" />
              {t('conversations.restore')}
            </Button>
          ) : (
            <>
              <Button size="icon-sm" variant="ghost" className={TAP} aria-label={t('conversations.markRead')} disabled={busy} onClick={() => void run('conversations.mark-read', () => ({}), t('conversations.bulk.read', { count }), true)} data-testid="bulk-read">
                <Icon icon={CheckCheck} size="sm" />
              </Button>
              <Button size="icon-sm" variant="ghost" className={TAP} aria-label={t('conversations.markUnread')} disabled={busy} onClick={() => void run('conversations.mark-unread', () => ({}), t('conversations.bulk.unread', { count }), true)} data-testid="bulk-unread">
                <Icon icon={Mail} size="sm" />
              </Button>
              <Button
                size="icon-sm"
                variant="ghost"
                className={TAP}
                aria-label={t('conversations.assign.me')}
                disabled={busy}
                onClick={() => void run('conversations.assign', (id) => ({ id, assigneeId: api.session.userId }), t('conversations.bulk.assigned', { count }))}
                data-testid="bulk-assign"
              >
                <Icon icon={UserPlus} size="sm" />
              </Button>
              <Menu>
                <MenuTriggerIcon label={t('conversations.export.button')} disabled={busy} />
                <MenuContent align="end">
                  <MenuItem onSelect={() => void exportAs(ids, 'csv').then((ok) => ok && onDone())} data-testid="bulk-export-csv">
                    {t('conversations.export.csv')}
                  </MenuItem>
                  <MenuItem onSelect={() => void exportAs(ids, 'pdf').then((ok) => ok && onDone())} data-testid="bulk-export-pdf">
                    {t('conversations.export.pdf')}
                  </MenuItem>
                </MenuContent>
              </Menu>
              <Button size="icon-sm" variant="ghost" className={TAP} aria-label={t('conversations.delete')} disabled={busy} onClick={() => void run('conversations.delete', () => ({}), t('conversations.bulk.deleted', { count }), true)} data-testid="bulk-delete">
                <Icon icon={Trash2} size="sm" />
              </Button>
            </>
          )}
          <Button size="icon-sm" variant="ghost" className={TAP} aria-label={t('conversations.bulk.clear')} onClick={onDone}>
            <Icon icon={X} size="sm" />
          </Button>
        </>
      }
    />
  );
}

function MenuTriggerIcon({ label, disabled }: { label: string; disabled: boolean }) {
  return (
    <MenuTrigger asChild>
      <Button size="icon-sm" variant="ghost" className={TAP} aria-label={label} disabled={disabled} data-testid="bulk-export">
        <Icon icon={Download} size="sm" />
      </Button>
    </MenuTrigger>
  );
}

function ViewList({ subAccountId, state, views, unreadTotal, onState }: { subAccountId: string; state: InboxState; views: readonly InboxView[]; unreadTotal: number | null; onState: (next: InboxState) => void }) {
  const { t, format } = useApp();
  const open = views.find((v) => v.id === state.viewId) ?? null;
  const label = open ? open.name : t(`conversations.view.${state.scope}` as MessageKey);
  return (
    <Menu>
      <MenuTrigger asChild>
        <Button variant="ghost" size="sm" className="-ms-2 min-w-0 max-w-full gap-1.5 px-2 pointer-coarse:h-control" data-testid="inbox-views">
          <span className="truncate text-heading font-semibold text-text">{label}</span>
          <Icon icon={ChevronDown} size="sm" className="shrink-0 text-text-muted" />
        </Button>
      </MenuTrigger>
      <MenuContent align="start" className="max-h-96 w-72 overflow-y-auto" aria-label={t('conversations.view.list')}>
        <MenuLabel>{t('module.conversations')}</MenuLabel>
        {SCOPES.map((scope) => (
          <MenuItem key={scope} onSelect={() => onState({ ...(state.viewId ? { ...DEFAULT_INBOX, sort: state.sort } : state), viewId: null, scope })} aria-current={!open && state.scope === scope ? 'true' : undefined} data-testid={`scope-${scope}`}>
            <Icon icon={SCOPE_ICONS[scope]} size="sm" className="text-text-muted" />
            <span className="flex-1">{t(`conversations.view.${scope}` as MessageKey)}</span>
            {scope === 'all' && unreadTotal ? <Mono className="text-mono-meta text-text-muted">{format.number(unreadTotal)}</Mono> : null}
            {!open && state.scope === scope ? <Icon icon={Check} size="sm" className="text-text-accent" /> : null}
          </MenuItem>
        ))}
        {views.length ? (
          <>
            <MenuSeparator />
            <MenuLabel>{t('conversations.view.saved')}</MenuLabel>
            {views.map((view) => (
              <MenuItem key={view.id} onSelect={() => onState({ ...stateOfView(view), sort: state.sort })} aria-current={open?.id === view.id ? 'true' : undefined} data-testid="saved-view">
                <Icon icon={view.sharedWith === 'nobody' ? Bookmark : Users} size="sm" className="text-text-muted" />
                <span className="min-w-0 flex-1 truncate">{view.name}</span>
                {view.unreadCount ? (
                  <Badge tone="accent" aria-label={t('conversations.list.unread', { count: format.number(view.unreadCount) })}>
                    {format.number(view.unreadCount)}
                  </Badge>
                ) : null}
                {open?.id === view.id ? <Icon icon={Check} size="sm" className="text-text-accent" /> : null}
              </MenuItem>
            ))}
          </>
        ) : null}
        <MenuSeparator />
        <MessagingPageItems subAccountId={subAccountId} current="inbox" skipInbox />
      </MenuContent>
    </Menu>
  );
}

function TagFilter({ value, onChange }: { value: string | null; onChange: (tag: string | null) => void }) {
  const { t } = useApp();
  return (
    <div data-testid="filter-tag">
      <TagPicker value={value} onChange={onChange} clearable text={{ label: t('conversations.filter.tag'), placeholder: t('conversations.filter.anyTag'), clear: t('conversations.filter.anyTag') }} />
    </div>
  );
}

function Filters({ state, views, onState }: { state: InboxState; views: readonly InboxView[]; onState: (next: InboxState) => void }) {
  const { t, format } = useApp();
  const api = useApi();
  const run = useConversationChange();
  const [name, setName] = useState('');
  const on = filtersOn(state);
  useToolQuery('users.list', state.scope === 'all' && state.assignee ? { limit: 200 } : null, false);
  const open = views.find((v) => v.id === state.viewId) ?? null;
  const mine = open !== null && open.ownerId === api.session.userId;
  const change = (next: Partial<InboxState>) => onState({ ...state, ...next, viewId: null });
  const save = async () => {
    const saved = await run('conversations.views.save', { name: name.trim(), filter: filterOf(state) }, t('conversations.view.savedDone', { name: name.trim() }));
    if (saved) {
      setName('');
      onState({ ...stateOfView(saved), sort: state.sort });
    }
  };
  return (
    <Popover>
      <PopoverTrigger asChild>
        <Button variant={on ? 'secondary' : 'ghost'} size={on ? 'sm' : 'icon-sm'} className={cn('shrink-0', on ? 'pointer-coarse:h-control' : TAP)} aria-label={t('conversations.filter.button')} data-testid="inbox-filters">
          <Icon icon={ListFilter} size="sm" />
          {on ? <Badge tone="accent">{format.number(on)}</Badge> : null}
        </Button>
      </PopoverTrigger>
      <PopoverContent align="end" className="flex w-96 flex-col gap-3" aria-label={t('conversations.filter.button')}>
        <div className="grid grid-cols-2 gap-2">
          <Select value={state.channel} onValueChange={(channel) => change({ channel })}>
            <SelectTrigger aria-label={t('conversations.filter.channel')} data-testid="filter-channel">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              <SelectItem value={ANY}>{t('conversations.filter.anyChannel')}</SelectItem>
              {CHANNELS.map((channel) => (
                <SelectItem key={channel} value={channel}>
                  {t(channelText(channel))}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
          <Select value={state.status} onValueChange={(status) => change({ status: status as StatusView })}>
            <SelectTrigger aria-label={t('conversations.filter.status')} data-testid="filter-status">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              <SelectItem value="any">{t('conversations.status.any')}</SelectItem>
              {STATUSES.map((status) => (
                <SelectItem key={status} value={status}>
                  {t(`conversations.status.${status}` as MessageKey)}
                </SelectItem>
              ))}
              <SelectItem value="trash">{t('conversations.status.trash')}</SelectItem>
            </SelectContent>
          </Select>
        </div>
        {state.scope === 'all' ? (
          <PersonPicker
            value={state.assignee}
            onChange={(assignee) => change({ assignee })}
            label={t('conversations.filter.assignee')}
            placeholder={t('conversations.filter.anyAssignee')}
            unresolvedValueLabel={t('conversations.filter.selectedAssignee')}
            clearable
            withLeft
          />
        ) : null}
        <div className="grid grid-cols-2 gap-2">
          <TagFilter value={state.tag} onChange={(tag) => change({ tag })} />
          <Select value={state.lastDirection ?? ANY} onValueChange={(v) => change({ lastDirection: v === ANY ? null : (v as 'inbound' | 'outbound') })}>
            <SelectTrigger aria-label={t('conversations.filter.lastDirection')} data-testid="filter-last-direction">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              <SelectItem value={ANY}>{t('conversations.filter.anyDirection')}</SelectItem>
              <SelectItem value="inbound">{t('conversations.filter.fromContact')}</SelectItem>
              <SelectItem value="outbound">{t('conversations.filter.fromUs')}</SelectItem>
            </SelectContent>
          </Select>
        </div>
        <Select value={state.sla ?? ANY} onValueChange={(v) => change({ sla: v === ANY ? null : (v as 'waiting' | 'due-soon' | 'overdue') })}>
          <SelectTrigger aria-label={t('conversations.filter.sla')} data-testid="filter-sla">
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            <SelectItem value={ANY}>{t('conversations.filter.anySla')}</SelectItem>
            <SelectItem value="waiting">{t('conversations.sla.waiting')}</SelectItem>
            <SelectItem value="due-soon">{t('conversations.sla.due-soon')}</SelectItem>
            <SelectItem value="overdue">{t('conversations.sla.overdue')}</SelectItem>
          </SelectContent>
        </Select>
        <div className="flex flex-wrap items-center gap-2">
          <Button size="sm" variant={state.openTicket ? 'secondary' : 'ghost'} className="pointer-coarse:h-control" aria-pressed={state.openTicket} onClick={() => change({ openTicket: !state.openTicket })} data-testid="filter-ticket">
            <Icon icon={LifeBuoy} size="sm" />
            {t('conversations.filter.openTicket')}
          </Button>
          {on ? (
            <Button size="sm" variant="ghost" className="ms-auto pointer-coarse:h-control" onClick={() => onState({ ...DEFAULT_INBOX, scope: state.scope, unread: state.unread, starred: state.starred, sort: state.sort })} data-testid="filter-clear">
              {t('conversations.filter.clear')}
            </Button>
          ) : null}
        </div>
        {open ? (
          <div className="flex flex-col gap-2 border-t border-border pt-3" data-testid="view-settings">
            {mine ? (
              <label className="flex items-center gap-2 text-small text-text-secondary">
                <Switch
                  checked={open.sharedWith !== 'nobody'}
                  onCheckedChange={(shared) => void run('conversations.views.share', { id: open.id, with: shared ? 'sub-account' : 'nobody' }, shared ? t('conversations.view.shared') : t('conversations.view.unshared'))}
                  data-testid="view-share"
                />
                {t('conversations.view.share')}
              </label>
            ) : null}
            <Button
              size="sm"
              variant="ghost"
              className="w-fit text-danger pointer-coarse:h-control"
              onClick={() => void run('conversations.views.delete', { id: open.id }, t('conversations.view.deleted', { name: open.name })).then((gone) => gone && onState({ ...DEFAULT_INBOX }))}
              data-testid="view-delete"
            >
              <Icon icon={Trash2} size="sm" />
              {t('conversations.view.delete')}
            </Button>
          </div>
        ) : state.status === 'trash' ? null : (
          <div className="flex items-end gap-2 border-t border-border pt-3">
            <label className="flex min-w-0 flex-1 flex-col gap-1 text-small text-text-secondary">
              {t('conversations.view.saveAs')}
              <Input value={name} onChange={(e) => setName(e.target.value)} placeholder={t('conversations.view.namePlaceholder')} data-testid="view-name" />
            </label>
            <Button size="sm" variant="primary" className="pointer-coarse:h-control" disabled={!name.trim()} onClick={() => void save()} data-testid="view-save">
              {t('conversations.view.save')}
            </Button>
          </div>
        )}
      </PopoverContent>
    </Popover>
  );
}

const typing = (target: EventTarget | null): boolean =>
  target instanceof HTMLElement && (target.isContentEditable || ['INPUT', 'TEXTAREA', 'SELECT'].includes(target.tagName));

const arrowKeys = (target: EventTarget | null): boolean =>
  target instanceof HTMLElement && target.closest('[role="tab"], [role="slider"], [role="option"], [role="menuitem"], [role="radio"]') !== null;

const ownKeys = (target: EventTarget | null): boolean =>
  target instanceof HTMLElement && target.closest('a, button, summary, [role="button"], [role="tab"], [role="checkbox"], [role="option"], [role="menuitem"], [role="slider"], [role="switch"]') !== null;

function InboxKeys({ rows, currentId, subAccountId, search }: {
  rows: readonly Conversation[];
  currentId: string | null;
  subAccountId: string;
  search: RefObject<HTMLInputElement | null>;
}) {
  const { t } = useApp();
  const navigate = useNavigate();
  const router = useRouter();
  const run = useConversationChange();
  const opened = useToolQuery('conversations.get', currentId ? { id: currentId } : null, false);
  const shown = opened.data;
  const statusSet = useRef(new Map<string, string>());
  useEffect(() => {
    const copies = [...rows, ...(shown ? [shown] : [])];
    for (const [id, status] of statusSet.current) {
      const of = copies.filter((row) => row.id === id);
      if (of.length > 0 && of.every((row) => row.status === status)) statusSet.current.delete(id);
    }
  }, [rows, shown]);
  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      if (event.defaultPrevented || typing(event.target) || event.metaKey || event.ctrlKey || document.querySelector('[role="dialog"], [role="menu"], [role="listbox"]')) return;
      const selected = router.latestLocation.pathname.replace(/\/$/, '').split('/').at(-1);
      const openAt = rows.findIndex((r) => r.id === selected);
      const current = (openAt >= 0 ? rows[openAt] : undefined) ?? (shown?.id === selected ? shown : undefined);
      const open = (row: Conversation | undefined) => {
        if (row) void navigate({ to: '/s/$subAccountId/conversations/$conversationId', params: { subAccountId, conversationId: row.id } });
      };
      if (!event.altKey && event.key === 'Enter' && ownKeys(event.target)) return;
      if (!event.altKey && event.key.startsWith('Arrow') && arrowKeys(event.target)) return;
      if (!event.altKey && (event.key === 'ArrowDown' || event.key === 'ArrowUp')) {
        event.preventDefault();
        const focusedRow = event.target instanceof HTMLElement ? event.target.closest('a[data-testid="conversation-row"]') : null;
        const fromFocus = focusedRow?.getAttribute('href')?.split('/').at(-1);
        const focusAt = fromFocus ? rows.findIndex((r) => r.id === fromFocus) : -1;
        const at = focusAt >= 0 ? focusAt : openAt;
        const next = at < 0 ? 0 : event.key === 'ArrowDown' ? Math.min(rows.length - 1, at + 1) : Math.max(0, at - 1);
        if (focusAt >= 0) focusedRow?.closest('ul')?.children.item(next)?.querySelector<HTMLAnchorElement>('a[data-testid="conversation-row"]')?.focus();
        open(rows[next]);
      } else if (!event.altKey && event.key === '/') {
        event.preventDefault();
        search.current?.focus();
      } else if (!event.altKey && event.key === 'Enter' && currentId) {
        const box = document.querySelector<HTMLTextAreaElement>('[data-testid="composer-body"]');
        if (box) {
          event.preventDefault();
          box.focus();
        }
      } else if (event.altKey && current) {
        const id = current.id;
        if (event.code === 'KeyS') void run('conversations.update', { id, starred: !current.starred }, current.starred ? t('conversations.unstarred') : t('conversations.starred'));
        else if (event.code === 'KeyR') void run('conversations.mark-read', { ids: [id] }, t('conversations.markedRead'));
        else if (event.code === 'KeyU')
          void navigate({ to: '/s/$subAccountId/conversations', params: { subAccountId } }).then(() => run('conversations.mark-unread', { ids: [id] }, t('conversations.markedUnread')));
        else if (event.code === 'KeyE') {
          const closed = (statusSet.current.get(id) ?? current.status) === 'closed';
          statusSet.current.set(id, closed ? 'open' : 'closed');
          void run('conversations.update', { id, status: closed ? 'open' : 'closed' }, closed ? t('conversations.reopened') : t('conversations.closed')).then((done) => {
            if (!done) statusSet.current.delete(id);
          });
        }
        else return;
        event.preventDefault();
      }
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, [rows, shown, currentId, subAccountId, search, navigate, router, run, t]);
  return null;
}

export function InboxList({
  subAccountId,
  currentId,
  state,
  onState,
  onNew,
  onRows,
  className,
}: {
  subAccountId: string;
  currentId: string | null;
  state: InboxState;
  onState: (next: InboxState) => void;
  onNew: () => void;
  onRows?: (rows: readonly Conversation[]) => void;
  className?: string;
}) {
  const { t, format } = useApp();
  const { query, input: searchInput, clear } = useListSearch();
  const q = query.trim();
  const [picked, setPicked] = useState<string[]>([]);
  const [anchor, setAnchor] = useState<string | null>(null);
  const inThread = currentId !== null;
  const previous = useRef(inThread);
  useEffect(() => {
    if (previous.current === inThread) return;
    previous.current = inThread;
    if (searchInput.ref.current?.value) clear();
    if (picked.length) setPicked([]);
    setAnchor(null);
  }, [inThread, clear, picked.length, searchInput.ref]);
  const trash = state.viewId === null && state.status === 'trash';
  const list = useToolQuery('conversations.list', inboxInput(state));
  const rows = list.data?.conversations ?? [];
  useIdleScreen(currentId === null && rows.length > 0, prepareOpen);
  useIdleScreen(currentId === null && rows.some((row) => row.channel === 'email' || row.channel === 'feedback'), prepareEmailCore);
  const contacts = useContactPage(q ? [] : rows.map(row => row.contactId));
  const firstRun = JSON.stringify(state) === JSON.stringify(DEFAULT_INBOX);
  const anyAtAll = useInboxTotals(firstRun && list.data?.conversations.length === 0);
  const [views, setViews] = useState<readonly InboxView[]>([]);
  const openView = views.find((v) => v.id === state.viewId) ?? null;
  const unreadHere = !list.data ? null : openView ? openView.unreadCount : state.scope === 'all' && !state.starred && filtersOn(state) === 0 ? list.data.unreadTotal : null;
  useEffect(() => {
    if (list.data) setViews(list.data.views);
    if (list.data) onRows?.(list.data.conversations);
  }, [list.data, onRows]);
  const change = (next: InboxState) => {
    setPicked([]);
    onState(next);
  };
  const pick = (id: string, event: { shiftKey: boolean }, on: boolean) => {
    if (event.shiftKey && anchor) {
      const ids = rows.map((r) => r.id);
      const [a, b] = [ids.indexOf(anchor), ids.indexOf(id)].sort((x, y) => x - y);
      if (a !== undefined && b !== undefined && a >= 0) {
        const run = ids.slice(a, b + 1);
        setPicked((now) => (on ? [...new Set([...now, ...run])] : now.filter((x) => !run.includes(x))));
        return;
      }
    }
    setAnchor(id);
    setPicked((now) => (on ? [...now, id] : now.filter((x) => x !== id)));
  };

  const tab = tabOf(state);
  const toTab = (next: ListTab) => change({ ...state, viewId: null, unread: next === 'unread', starred: next === 'starred' });
  const allPicked = rows.length > 0 && rows.every((r) => picked.includes(r.id));
  const searchBox = searchInput.ref;

  return (
    <section aria-label={t('module.conversations')} className={cn('flex-col bg-surface md:w-72 md:shrink-0 md:border-e md:border-border xl:w-84 2xl:w-96', className)} data-testid="inbox-list">
      <InboxKeys rows={rows} currentId={currentId} subAccountId={subAccountId} search={searchBox} />
      <div className="flex flex-col gap-2 px-3 pt-3 pb-2">
        <h2 className="sr-only">{t('module.conversations')}</h2>
        <div className="flex items-center gap-1">
          <div className="flex min-w-0 flex-1">
            <ViewList subAccountId={subAccountId} state={state} views={views} unreadTotal={list.data?.unreadTotal ?? null} onState={change} />
          </div>
          {unreadHere ? (
            <span className="shrink-0 px-1 font-mono text-caption text-text-muted" data-testid="unread-total">
              {t('conversations.list.unreadTotal', { count: format.number(unreadHere) })}
            </span>
          ) : null}
          <Menu>
            <MenuTrigger asChild>
              <Button size="icon-sm" variant={state.sort === 'oldest' ? 'secondary' : 'ghost'} className={cn('shrink-0', TAP)} aria-label={t('conversations.sort.button')} title={t('conversations.sort.button')} data-testid="inbox-sort">
                <Icon icon={ArrowDownUp} size="sm" />
              </Button>
            </MenuTrigger>
            <MenuContent align="end" aria-label={t('conversations.sort.button')}>
              {(['newest', 'oldest', 'waiting'] as const).map((sort) => (
                <MenuItem key={sort} onSelect={() => change({ ...state, sort })} aria-current={state.sort === sort ? 'true' : undefined} data-testid={`sort-${sort}`}>
                  <span className="flex-1">{t(`conversations.sort.${sort}` as MessageKey)}</span>
                  {state.sort === sort ? <Icon icon={Check} size="sm" className="text-text-accent" /> : null}
                </MenuItem>
              ))}
            </MenuContent>
          </Menu>
          <Filters state={state} views={views} onState={change} />
          <Button size="icon-sm" variant="ghost" className={TAP} aria-label={t('conversations.new.title')} title={t('conversations.new.title')} onClick={onNew} data-testid="new-message-open">
            <Icon icon={SquarePen} size="sm" />
          </Button>
        </div>
        <div className="relative">
          <Icon icon={Search} size="sm" className="pointer-events-none absolute start-2.5 top-1/2 -translate-y-1/2 text-text-muted" />
          <Input
            type="search"
            className="ps-8"
            aria-label={t('conversations.search.label')}
            placeholder={t('conversations.search.label')}
            {...searchInput}
            data-testid="inbox-search"
          />
        </div>
      </div>
      {q ? null : (
        <>
          <div role="group" aria-label={t('conversations.tabs.label')} className="flex shrink-0 border-b border-border px-1">
            {TABS.map(({ id, icon }) => (
              <button
                key={id}
                type="button"
                aria-pressed={tab === id}
                onClick={() => toTab(id)}
                className={cn(
                  '-mb-px flex h-control-lg flex-1 items-center justify-center gap-1.5 border-b-2 text-body-medium transition-colors',
                  tab === id ? 'border-text text-text' : 'border-transparent text-text-secondary hover:text-text',
                )}
                data-testid={`inbox-tab-${id}`}
              >
                <Icon icon={icon} size="sm" />
                {t(`conversations.tabs.${id}` as MessageKey)}
              </button>
            ))}
          </div>
          {rows.length ? (
            <div className={cn('flex min-h-10 shrink-0 items-center gap-3 border-b border-border px-3 pointer-coarse:gap-4 max-sm:pointer-coarse:box-content max-sm:pointer-coarse:min-h-control', picked.length > 0 && 'bg-accent-soft')}>
              <Checkbox
                checked={allPicked ? true : picked.length > 0 ? 'indeterminate' : false}
                onCheckedChange={(on) => setPicked(on === true ? rows.map((r) => r.id) : [])}
                id="inbox-pick-all"
                aria-label={t('conversations.bulk.pickAll')}
                data-testid="inbox-pick-all"
              />
              {picked.length > 0 ? (
                <Bulk ids={picked} trash={trash} onDone={() => setPicked([])} />
              ) : (
                <label htmlFor="inbox-pick-all" className="flex h-full flex-1 cursor-pointer items-center text-small-medium text-text-secondary">
                  {t('conversations.bulk.pickAll')}
                </label>
              )}
            </div>
          ) : null}
        </>
      )}

      <div className="min-h-0 flex-1 overflow-y-auto" aria-busy={list.loading || list.refreshing}>
        {q ? (
          <SearchResults q={q} subAccountId={subAccountId} />
        ) : list.error ? (
          <Notice
            tone="danger"
            className="m-4"
            title={t('conversations.list.error')}
            description={list.error.message}
            action={
              <Button size="sm" onClick={() => (state.viewId ? change({ ...DEFAULT_INBOX }) : void list.refresh())}>
                {state.viewId ? t('conversations.view.all') : t('records.retry')}
              </Button>
            }
          />
        ) : list.loading ? (
          <div className="flex flex-col gap-3 p-4">
            {Array.from({ length: 6 }, (_, i) => (
              <Skeleton key={i} className="w-full" />
            ))}
          </div>
        ) : rows.length === 0 ? (
          trash ? (
            <EmptyState icon={Trash2} title={t('conversations.list.trashEmpty')} />
          ) : firstRun && anyAtAll.data?.count === 0 ? (
            <EmptyState
              icon={Inbox}
              title={t('conversations.list.none')}
              data-testid="inbox-none"
              action={
                <div className="flex flex-col items-center gap-2">
                  <Button variant="primary" onClick={onNew}>
                    <Icon icon={SquarePen} size="sm" />
                    {t('conversations.new.title')}
                  </Button>
                  <Button variant="ghost" asChild>
                    <Link to="/s/$subAccountId/settings/$section" params={{ subAccountId, section: 'channels' }}>
                      {t('conversations.list.connect')}
                    </Link>
                  </Button>
                </div>
              }
            />
          ) : (
            <EmptyState icon={Inbox} title={t('conversations.list.empty')} />
          )
        ) : (
          <ul aria-label={t('conversations.list.label', { count: format.number(list.data?.count ?? 0) })}>
            {rows.map((conversation) => (
              <Row
                key={conversation.id}
                conversation={conversation}
                contact={contacts.rows.get(conversation.contactId)}
                loadingContact={contacts.loading}
                subAccountId={subAccountId}
                current={conversation.id === currentId}
                picked={picked.includes(conversation.id)}
                onPick={(event, on) => pick(conversation.id, event, on)}
              />
            ))}
          </ul>
        )}
      </div>
    </section>
  );
}
