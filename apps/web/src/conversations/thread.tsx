// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { UNREAD_FILE, UNREAD_SENT_FILE, isWalletStop } from '@mados/shared';
import { Avatar, Badge, Button, Dialog, DialogContent, Icon, Input, Menu, MenuContent, MenuItem, MenuSeparator, MenuTrigger, Mono, Notice, Popover, PopoverContent, PopoverTrigger, Skeleton, Tooltip, cn } from '@mados/ui';
import { Link, useNavigate } from '@tanstack/react-router';
import { AlarmClock, ArrowLeft, Ban, CalendarClock, CalendarDays, Check, CircleAlert, Copy, CreditCard, ExternalLink, FileText, ListChecks, MessageSquareQuote, Newspaper, NotebookPen, Play, type LucideIcon, CheckCheck, Clock, Download, EyeOff, Eye, Link2, Mail, MoreHorizontal, Phone, PhoneIncoming, PhoneMissed, PhoneOutgoing, Reply, RotateCcw, Send, ShieldAlert, Sparkles, Star, Trash2, UserMinus, UserPlus, UserRound, Voicemail, X } from 'lucide-react';
import { Fragment, memo, useEffect, useMemo, useRef, useState, type PointerEvent } from 'react';
import { useApi, useToolQuery } from '../api/api-context.tsx';
import type { ToolOutput } from '../api/tools.generated.ts';
import { useApp } from '../app-context.tsx';
import { usePrepareOnIntent } from '../routes/intent.ts';
import { contactPanel } from '../routes/screens.ts';
import { channelIcon } from './channel-icon.ts';
import { ChatText } from './chat-text.tsx';
import { EmailBody } from './email-body.tsx';
import { LinkToRecordDialog } from './link-dialog.tsx';
import { isMediaShare, MessageChanges, MessageFiles, Reactions, SharedCard } from './message-media.tsx';
import { fromZonedInput } from '../i18n/format.ts';
import type { MessageKey } from '../i18n/translator.ts';
import { RecordingPlayer, TranscriptButton } from '../messaging/phone/recording.tsx';
import { useDial } from '../messaging/phone/dial.ts';
import { DropDialog } from '../messaging/phone/voicemail-drop.tsx';
import { clock } from '../messaging/phone/types.ts';
import { photoOf } from '../shared/contact-avatar.tsx';
import { ProfileHandle } from './social-profile.tsx';
import { ContactAvatar, ContactName, useExport } from './inbox-list.tsx';
import { useToast } from '../shell/toasts.tsx';
import { contactKind } from '../records/kinds.ts';
import { SendAgainButton, TopUpLink } from './not-sent.tsx';
import { channelText, NOT_SENT, type Conversation, type Message, type MessageStatus } from './types.ts';
import { ReadNotice } from '../settings/access.tsx';
import { PersonPicker, usePeople } from '../shared/people.tsx';

import { useConversationChange } from './change.ts';

function placeMessage(api: ReturnType<typeof useApi>, message: ToolOutput<'social-comments.hide'>): void {
  api.cache.update<ToolOutput<'conversations.messages.list'>>('conversations.messages.list', (data) => ({
    ...data,
    messages: data.messages.map((m) => (m.id === message.id ? message : m)),
  }));
}

function assigneeText(t: ReturnType<typeof useApp>['t'], assigneeId: string | null, me: string, nameOf: (id: string) => string | undefined, namesLoading: boolean): string | null {
  if (assigneeId === null) return null;
  if (assigneeId === me) return t('conversations.assignee.you');
  const name = nameOf(assigneeId);
  if (name !== undefined) return t('conversations.assignee.named', { name });
  return namesLoading ? null : t('conversations.assignee.someone');
}

function snoozeTimes(now: Date): { key: MessageKey; at: Date }[] {
  const later = new Date(now.getTime() + 3 * 3_600_000);
  const tomorrow = new Date(now);
  tomorrow.setDate(now.getDate() + 1);
  tomorrow.setHours(9, 0, 0, 0);
  const week = new Date(now);
  week.setDate(now.getDate() + ((8 - now.getDay()) % 7 || 7));
  week.setHours(9, 0, 0, 0);
  return [
    { key: 'conversations.snooze.later', at: later },
    { key: 'conversations.snooze.tomorrow', at: tomorrow },
    { key: 'conversations.snooze.nextWeek', at: week },
  ];
}

const TAP = 'pointer-coarse:size-control';
const TAP_LABELLED = 'pointer-coarse:h-control pointer-coarse:min-w-control';

function SnoozeMenu({ conversation }: { conversation: Conversation }) {
  const { t, format, prefs } = useApp();
  const run = useConversationChange();
  const [when, setWhen] = useState('');
  const [open, setOpen] = useState(false);
  const snoozed = conversation.status === 'snoozed';
  const snooze = (at: string | null) => {
    setOpen(false);
    void run('conversations.update', { id: conversation.id, snoozeUntil: at }, at ? t('conversations.snooze.done', { time: format.dateTime(new Date(at)) }) : t('conversations.snooze.cleared'));
  };
  const custom = when ? fromZonedInput(when, prefs.timeZone) : null;
  return (
    <Popover open={open} onOpenChange={setOpen}>
      <PopoverTrigger asChild>
        <Button size="sm" variant={snoozed ? 'secondary' : 'ghost'} className={TAP_LABELLED} aria-label={t('conversations.snooze.button')} data-testid="snooze">
          <Icon icon={AlarmClock} size="sm" />
          <span className="hidden max-w-40 truncate @3xl/thread:inline">
            {snoozed && conversation.snoozedUntil ? t('conversations.snoozedUntil', { time: format.dateTime(new Date(conversation.snoozedUntil)) }) : t('conversations.snooze.button')}
          </span>
        </Button>
      </PopoverTrigger>
      <PopoverContent align="end" className="flex w-72 max-w-full flex-col gap-1" aria-label={t('conversations.snooze.button')}>
        {snoozeTimes(new Date()).map((option) => (
          <Button key={option.key} variant="ghost" size="sm" className="justify-between pointer-coarse:h-control" onClick={() => snooze(option.at.toISOString())} data-testid="snooze-option">
            {t(option.key)}
            <Mono className="text-mono-meta text-text-muted">{format.dateTime(option.at)}</Mono>
          </Button>
        ))}
        <label className="mt-2 flex flex-col gap-1 text-small text-text-secondary">
          {t('conversations.snooze.until', { zone: prefs.timeZone })}
          <Input type="datetime-local" value={when} onChange={(e) => setWhen(e.target.value)} />
        </label>
        <Button size="sm" variant="primary" className="pointer-coarse:h-control" disabled={!custom} onClick={() => snooze(custom)}>
          {t('conversations.snooze.button')}
        </Button>
        {snoozed ? (
          <Button size="sm" variant="ghost" className="pointer-coarse:h-control" onClick={() => snooze(null)} data-testid="unsnooze">
            {t('conversations.snooze.wake')}
          </Button>
        ) : null}
      </PopoverContent>
    </Popover>
  );
}

function BackToList() {
  const { t } = useApp();
  const api = useApi();
  return (
    <Button asChild size="icon-sm" variant="ghost" className={cn('md:hidden', TAP)} aria-label={t('conversations.back')}>
      <Link to="/s/$subAccountId/conversations" params={{ subAccountId: api.subAccountId }} data-testid="thread-back">
        <Icon icon={ArrowLeft} size="sm" className="rtl:-scale-x-100" />
      </Link>
    </Button>
  );
}

export function ThreadHeader({ conversation, onContact }: { conversation: Conversation | null; onContact?: () => void }) {
  const { t } = useApp();
  const api = useApi();
  const run = useConversationChange();
  const navigate = useNavigate();
  const dial = useDial();
  const exportAs = useExport();
  const contactIntent = usePrepareOnIntent(onContact ? contactPanel.prepare : null);
  const [dropping, setDropping] = useState(false);
  const [linking, setLinking] = useState(false);
  const [assigning, setAssigning] = useState(false);
  const { people, byId, namesLoading } = usePeople();
  if (!conversation) {
    return (
      <header className="flex h-pane-header shrink-0 items-center gap-2 border-b border-border px-2 md:hidden" data-testid="thread-header">
        <BackToList />
      </header>
    );
  }
  const me = api.session.userId;
  const mine = conversation.assigneeId === me;
  const spam = conversation.status === 'spam';
  const closed = conversation.status === 'closed';
  const star = () => void run('conversations.update', { id: conversation.id, starred: !conversation.starred }, conversation.starred ? t('conversations.unstarred') : t('conversations.starred'));
  const nameOf = (id: string) => byId(id)?.name;
  const assignment = assigneeText(t, conversation.assigneeId, me, nameOf, namesLoading);
  const assignTo = (assigneeId: string | null) => {
    if (assigneeId === conversation.assigneeId) return;
    const name = assigneeId === null ? undefined : nameOf(assigneeId);
    const done = assigneeId === null ? t('conversations.assign.cleared') : assigneeId === me || name === undefined ? t('conversations.assign.done') : t('conversations.assign.doneTo', { name });
    void run('conversations.assign', { id: conversation.id, assigneeId }, done);
  };
  const assign = () => assignTo(mine ? null : me);

  return (
    <header className="flex h-pane-header shrink-0 items-center justify-between gap-3 border-b border-border ps-2 pe-2 pointer-coarse:gap-1 pointer-coarse:ps-1 pointer-coarse:pe-1 md:ps-4" data-testid="thread-header">
      <BackToList />
      <span className="hidden shrink-0 @md/thread:inline-flex">
        <ContactAvatar contactId={conversation.contactId} size={32} />
      </span>
      <div className="flex min-w-16 flex-1 flex-col">
        <ContactName contactId={conversation.contactId} className="truncate text-heading text-text" />
        <div className="flex min-w-0 items-center gap-2 text-caption text-text-muted">
          <Icon icon={channelIcon(conversation.channel)} size="xs" className="hidden shrink-0 max-sm:inline" aria-hidden />
          <span className="truncate max-sm:sr-only">{t(channelText(conversation.channel))}</span>
          <ProfileHandle conversation={conversation} />
          {conversation.status === 'open' ? null : (
            <span className={cn('shrink-0', spam && 'text-danger')} data-testid="conversation-status">
              {t(`conversations.status.${conversation.status}` as MessageKey)}
            </span>
          )}
          {assignment !== null ? <span className="hidden truncate sm:inline" data-testid="conversation-assignee">{assignment}</span> : null}
        </div>
      </div>
      <div className="flex shrink-0 items-center gap-0.5 pointer-coarse:gap-0">
        <Tooltip label={t('conversations.callContact')}>
          <Button size="icon-sm" variant="ghost" className={TAP} aria-label={t('conversations.callContact')} onClick={() => dial({ contactId: conversation.contactId })} data-testid="call-contact">
            <Icon icon={Phone} size="sm" />
          </Button>
        </Tooltip>
        <Button
          size="icon-sm"
          variant="ghost"
          className={cn('hidden @lg/thread:inline-flex', TAP)}
          aria-label={conversation.starred ? t('conversations.unstar') : t('conversations.star')}
          aria-pressed={conversation.starred}
          onClick={star}
          data-testid="star"
        >
          <Icon icon={Star} size="sm" className={conversation.starred ? 'fill-current text-warning' : ''} />
        </Button>
        {spam || closed ? null : <SnoozeMenu conversation={conversation} />}
        <div className="hidden max-w-40 md:block" data-testid="assign">
          <PersonPicker
            label={t('conversations.assign.label')}
            placeholder={t('conversations.assign.button')}
            value={conversation.assigneeId}
            onChange={assignTo}
            clearable
            className="h-control w-auto max-w-24 border-transparent bg-transparent px-2 text-control-sm hover:border-transparent hover:bg-hover @lg/thread:max-w-40"
          />
        </div>
        {spam ? null : (
          <Button
            size="sm"
            variant="ghost"
            className={TAP_LABELLED}
            data-testid="close-conversation"
            aria-label={closed ? t('conversations.reopen') : t('conversations.close')}
            onClick={() =>
              void run('conversations.update', { id: conversation.id, status: closed ? 'open' : 'closed' }, closed ? t('conversations.reopened') : t('conversations.closed'))
            }
          >
            <Icon icon={closed ? RotateCcw : CheckCheck} size="sm" />
            <span className="hidden @3xl/thread:inline">{closed ? t('conversations.reopen') : t('conversations.close')}</span>
          </Button>
        )}
        {onContact ? (
          <Button size="icon-sm" variant="ghost" className={cn('xl:hidden', TAP)} aria-label={t('conversations.contact.label')} {...contactIntent} onClick={onContact} data-testid="contact-open-panel">
            <Icon icon={UserRound} size="sm" />
          </Button>
        ) : null}
        <Menu>
          <MenuTrigger asChild>
            <Button variant="ghost" size="icon-sm" className={TAP} aria-label={t('conversations.actions')} data-testid="conversation-actions">
              <Icon icon={MoreHorizontal} size="sm" />
            </Button>
          </MenuTrigger>
          <MenuContent align="end">
            <MenuItem onSelect={star} data-testid="menu-star">
              <Icon icon={Star} size="sm" />
              {conversation.starred ? t('conversations.unstar') : t('conversations.star')}
            </MenuItem>
            <MenuItem className="2xl:hidden" onSelect={assign} data-testid="menu-assign">
              <Icon icon={mine ? UserMinus : UserPlus} size="sm" />
              {mine ? t('conversations.assign.clear') : t('conversations.assign.me')}
            </MenuItem>
            <MenuItem className="h-auto min-h-control py-1 md:hidden" onSelect={() => setAssigning(true)} data-testid="menu-assign-to">
              <Icon icon={UserRound} size="sm" />
              <span className="flex min-w-0 flex-1 flex-col">
                {t('conversations.assign.someone')}
                {assignment !== null ? <span className="truncate text-small text-text-muted">{assignment}</span> : null}
              </span>
            </MenuItem>
            <MenuItem
              data-testid="mark-unread"
              onSelect={() => {
                void navigate({ to: '/s/$subAccountId/conversations', params: { subAccountId: api.subAccountId } }).then(() =>
                  run('conversations.mark-unread', { ids: [conversation.id] }, t('conversations.markedUnread')),
                );
              }}
            >
              <Icon icon={Mail} size="sm" />
              {t('conversations.markUnread')}
            </MenuItem>
            <MenuItem onSelect={() => setDropping(true)} data-testid="voicemail-drop">
              <Icon icon={Voicemail} size="sm" />
              {t('messaging.drop.title')}
            </MenuItem>
            <MenuItem onSelect={() => void exportAs([conversation.id], 'pdf')} data-testid="export-conversation">
              <Icon icon={Download} size="sm" />
              {t('conversations.export.one')}
            </MenuItem>
            <MenuItem onSelect={() => setLinking(true)} data-testid="link-conversation">
              <Icon icon={Link2} size="sm" />
              {t('conversations.link.title')}
            </MenuItem>
            <MenuSeparator />
            {spam ? (
              <MenuItem data-testid="mark-not-spam" onSelect={() => void run('conversations.mark-not-spam', { id: conversation.id }, t('conversations.markedNotSpam'))}>
                <Icon icon={ShieldAlert} size="sm" />
                {t('conversations.markNotSpam')}
              </MenuItem>
            ) : (
              <MenuItem className="text-danger" data-testid="mark-spam" onSelect={() => void run('conversations.mark-spam', { id: conversation.id }, t('conversations.markedSpam'))}>
                <Icon icon={Ban} size="sm" />
                {t('conversations.markSpam')}
              </MenuItem>
            )}
            <MenuItem
              className="text-danger"
              data-testid="delete-conversation"
              onSelect={() => {
                void navigate({ to: '/s/$subAccountId/conversations', params: { subAccountId: api.subAccountId } }).then(() =>
                  run('conversations.delete', { ids: [conversation.id] }, t('conversations.deleted')),
                );
              }}
            >
              <Icon icon={Trash2} size="sm" />
              {t('conversations.delete')}
            </MenuItem>
          </MenuContent>
        </Menu>
      </div>
      {dropping ? <DropDialog contactId={conversation.contactId} open onClose={() => setDropping(false)} /> : null}
      {linking ? <LinkToRecordDialog conversationId={conversation.id} messageId={null} onClose={() => setLinking(false)} /> : null}
      <Dialog open={assigning} onOpenChange={setAssigning}>
        <DialogContent title={t('conversations.assign.someone')} closeLabel={t('shell.close')} data-testid="assign-dialog">
          <ul aria-label={t('conversations.assign.label')} className="-mx-2 flex flex-col">
            {people
              .filter((person) => person.status === 'active')
              .map((person) => (
                <li key={person.id}>
                  <button
                    type="button"
                    aria-pressed={conversation.assigneeId === person.id}
                    onClick={() => {
                      setAssigning(false);
                      assignTo(person.id);
                    }}
                    className="flex min-h-control w-full items-center gap-3 rounded-sm px-2 text-start text-body text-text hover:bg-hover"
                    data-testid="assign-person"
                  >
                    <Avatar name={person.name} size={28} />
                    <span className="min-w-0 flex-1 truncate">{person.id === me ? t('shared.person.youNamed', { name: person.name }) : person.name}</span>
                    {conversation.assigneeId === person.id ? <Icon icon={Check} size="sm" className="text-text-accent" /> : null}
                  </button>
                </li>
              ))}
            {conversation.assigneeId ? (
              <li className="mt-1 border-t border-border pt-1">
                <button
                  type="button"
                  onClick={() => {
                    setAssigning(false);
                    assignTo(null);
                  }}
                  className="flex min-h-control w-full items-center gap-3 rounded-sm px-2 text-start text-body text-text-secondary hover:bg-hover"
                  data-testid="assign-clear"
                >
                  <Icon icon={UserMinus} size="sm" />
                  {t('conversations.assign.clear')}
                </button>
              </li>
            ) : null}
          </ul>
        </DialogContent>
      </Dialog>
    </header>
  );
}

const handedOver = (message: Pick<Message, 'status' | 'statusReason'>): boolean => message.status === 'queued' && message.statusReason === 'awaiting-provider';

const MARKS: Partial<Record<MessageStatus, LucideIcon>> = { queued: Clock, scheduled: Clock, sent: Check, delivered: CheckCheck, read: CheckCheck };
const NOT_REACHED: ReadonlySet<MessageStatus> = new Set(['failed', 'undelivered', 'blocked', 'complained']);

function StatusMark({ message }: { message: Message }) {
  const { t, format } = useApp();
  if (message.direction !== 'outbound') return null;
  const failed = NOT_REACHED.has(message.status);
  const mark = failed ? CircleAlert : MARKS[message.status];
  if (!mark) return null;
  const words =
    message.status === 'scheduled' && message.scheduledFor
      ? t('conversations.state.scheduledFor', { time: format.dateTime(new Date(message.scheduledFor)) })
      : handedOver(message)
        ? t('conversations.state.sending')
        : message.status === 'blocked'
          ? t('conversations.state.blockedTitle')
          : t(`conversations.state.${message.status}` as MessageKey);
  const detail = message.status === 'queued' ? (message.statusDetail ?? t('conversations.state.queuedHint')) : (message.statusDetail ?? words);
  return (
    <span role="img" aria-label={words} title={detail} className={cn('inline-flex shrink-0', failed ? 'text-danger' : message.status === 'read' && 'text-text-accent')} data-testid="message-state" data-status={message.status}>
      <Icon icon={mark} size="xs" />
    </span>
  );
}

function MessageProblems({ message }: { message: Message }) {
  const { t, format } = useApp();
  const api = useApi();
  const run = useConversationChange();
  if (message.direction !== 'outbound') return null;
  if (message.status === 'blocked') {
    const reason = message.statusReason ?? null;
    const words = reason === null ? undefined : NOT_SENT[reason];
    const olderTexting = reason === null && (message.channel === 'sms' || message.channel === 'mms') && /\bA2P\b/.test(message.statusDetail ?? '');
    return (
      <Notice
        tone="danger"
        className="mt-1"
        data-testid="message-blocked"
        title={t('conversations.state.blockedTitle')}
        description={words ? t(words) : olderTexting ? t('conversations.notSent.texting') : message.statusDetail ? message.statusDetail.replace(/^Not sent[:.]\s*/i, '') : t('conversations.state.blocked')}
        action={
          isWalletStop(reason) ? (
            <span className="flex max-w-80 flex-wrap items-center gap-2">
              <TopUpLink reason={reason} detail={message.statusDetail} />
              <SendAgainButton messageId={message.id} />
            </span>
          ) : reason === 'texting-held' || olderTexting ? (
            <span className="flex flex-wrap items-center gap-2">
              <Button asChild size="sm" variant="secondary" className="pointer-coarse:h-control">
                <Link to="/s/$subAccountId/settings/$section" params={{ subAccountId: api.subAccountId, section: 'phone-registration' }} data-testid="message-register">
                  {t('conversations.notSent.register')}
                </Link>
              </Button>
              <SendAgainButton messageId={message.id} />
            </span>
          ) : undefined
        }
      />
    );
  }
  if (NOT_REACHED.has(message.status)) {
    return (
      <span className="text-caption text-danger" data-testid="message-failed">
        {message.statusDetail ?? t(`conversations.state.${message.status}` as MessageKey)}
      </span>
    );
  }
  if (message.status === 'scheduled') {
    return (
      <span className="flex items-center gap-1 text-caption text-text-muted" data-testid="message-scheduled">
        {message.scheduledFor ? t('conversations.state.scheduledFor', { time: format.dateTime(new Date(message.scheduledFor)) }) : t('conversations.state.scheduled')}
        <Button size="sm" variant="ghost" className="pointer-coarse:h-control" data-testid="cancel-scheduled" onClick={() => void run('conversations.scheduled.cancel', { messageId: message.id }, t('conversations.scheduled.cancelled'))}>
          <Icon icon={X} size="sm" />
          {t('conversations.scheduled.cancel')}
        </Button>
      </span>
    );
  }
  return null;
}

function MessageActions({ message, onReply, onLink, wanted }: { message: Message; onReply: (message: Message) => void; onLink: () => void; wanted: boolean }) {
  const { t } = useApp();
  const api = useApi();
  const run = useConversationChange();
  const toast = useToast();
  const [hiding, setHiding] = useState(false);
  const comment = message.direction === 'inbound' ? message.comment : null;
  const hide = (hidden: boolean) => {
    setHiding(true);
    void run(hidden ? 'social-comments.unhide' : 'social-comments.hide', { messageId: message.id }, hidden ? t('conversations.comment.shown') : t('conversations.comment.hiddenDone'), (changed) =>
      placeMessage(api, changed),
    ).finally(() => setHiding(false));
  };
  const copy = () =>
    void navigator.clipboard.writeText(message.body).then(
      () => toast({ message: t('conversations.message.copied') }),
      () => toast({ message: t('conversations.message.copyFailed'), tone: 'danger' }),
    );
  return (
    <div
      role="toolbar"
      aria-label={t('conversations.message.actions')}
      className={cn(
        'flex shrink-0 items-center gap-0.5 self-center opacity-0 transition-opacity group-hover/message:opacity-100 group-focus-within/message:opacity-100',
        'pointer-coarse:hidden pointer-coarse:group-focus-within/message:flex',
        comment && wanted && 'opacity-100 pointer-coarse:flex',
      )}
      data-testid={comment ? 'comment-actions' : 'message-actions'}
    >
      {comment ? (
        <Button
          size="icon-sm"
          variant="ghost"
          className={cn(TAP, wanted && 'bg-accent-soft text-text-accent hover:bg-accent-soft')}
          aria-label={t('conversations.comment.reply')}
          title={t('conversations.comment.reply')}
          data-testid="comment-reply"
          data-wanted={wanted ? 'true' : undefined}
          onClick={() => onReply(message)}
        >
          <Icon icon={Reply} size="sm" className="rtl:-scale-x-100" />
        </Button>
      ) : null}
      {comment ? (
        <Button
          size="icon-sm"
          variant="ghost"
          className={TAP}
          aria-label={comment.hidden ? t('conversations.comment.show') : t('conversations.comment.hide')}
          title={comment.hidden ? t('conversations.comment.show') : t('conversations.comment.hide')}
          data-testid={comment.hidden ? 'unhide-comment' : 'hide-comment'}
          disabled={hiding}
          aria-busy={hiding || undefined}
          onClick={() => hide(comment.hidden)}
        >
          <Icon icon={comment.hidden ? Eye : EyeOff} size="sm" />
        </Button>
      ) : null}
      {comment ? <OpenOnFacebook message={message} /> : null}
      {message.body.trim() ? (
        <Button size="icon-sm" variant="ghost" className={TAP} aria-label={t('conversations.message.copy')} title={t('conversations.message.copy')} data-testid="copy-message" onClick={copy}>
          <Icon icon={Copy} size="sm" />
        </Button>
      ) : null}
      <Button size="icon-sm" variant="ghost" className={TAP} aria-label={t('conversations.link.message')} title={t('conversations.link.message')} onClick={onLink} data-testid="link-message">
        <Icon icon={Link2} size="sm" />
      </Button>
    </div>
  );
}

const SWIPE = 56;

function useSwipeToReply(onReply: () => void) {
  const start = useRef<{ x: number; y: number } | null>(null);
  return {
    onPointerDown: (event: PointerEvent<HTMLElement>) => {
      start.current = event.pointerType === 'touch' ? { x: event.clientX, y: event.clientY } : null;
    },
    onPointerUp: (event: PointerEvent<HTMLElement>) => {
      const from = start.current;
      start.current = null;
      if (!from) return;
      const rtl = getComputedStyle(event.currentTarget).direction === 'rtl';
      const across = (event.clientX - from.x) * (rtl ? 1 : -1);
      if (across >= SWIPE && Math.abs(event.clientY - from.y) < SWIPE / 2) onReply();
    },
    onPointerCancel: () => {
      start.current = null;
    },
  };
}

function OpenOnFacebook({ message }: { message: Message }) {
  const { t } = useApp();
  const post = usePost(message);
  if (message.channel !== 'facebook') return null;
  if (post.loading) return <span aria-hidden className="size-control-sm shrink-0 pointer-coarse:size-control" />;
  const url = post.data?.commentUrl ?? null;
  if (url === null) return null;
  return (
    <Button asChild size="icon-sm" variant="ghost" className={TAP}>
      <a href={url} target="_blank" rel="noopener noreferrer" aria-label={t('conversations.comment.openOnFacebook')} title={t('conversations.comment.openOnFacebook')} data-testid="open-on-facebook">
        <Icon icon={ExternalLink} size="sm" />
      </a>
    </Button>
  );
}

const POST_CHANNELS: ReadonlySet<string> = new Set(['facebook', 'instagram']);

function usePost(message: Pick<Message, 'id' | 'channel'>) {
  return useToolQuery('social-comments.post.get', POST_CHANNELS.has(message.channel) ? { messageId: message.id } : null, false);
}

const QUOTE = 'flex h-12 w-72 max-w-full min-w-0 items-center gap-2 rounded-sm border-s-2 border-accent bg-accent-soft py-1 ps-2 pe-2 text-start';

function CommentPostQuote({ message }: { message: Pick<Message, 'id' | 'channel'> }) {
  const { t } = useApp();
  const post = usePost(message);
  const src = post.data?.found ? post.data.imageUrl : null;
  const [thumbnail, setThumbnail] = useState<{ src: string; state: 'ready' | 'failed' | 'slow' } | null>(null);
  const waiting = src !== null && thumbnail?.src !== src;
  useEffect(() => {
    if (!waiting) return;
    const timer = setTimeout(() => setThumbnail({ src, state: 'slow' }), 150);
    return () => clearTimeout(timer);
  }, [src, waiting]);
  const label = <span className="truncate text-caption-medium text-text-accent">{t('conversations.comment.onPost')}</span>;
  if (!POST_CHANNELS.has(message.channel) || post.error) return <span className="flex min-w-0">{label}</span>;
  const placeholder = (
    <span className="flex min-w-0 flex-1 flex-col gap-1.5">
      <Skeleton className="w-24" />
      <Skeleton className="w-full" />
    </span>
  );
  if (!post.data) {
    return (
      <span className={QUOTE} role="status" aria-label={t('conversations.comment.post.loading')} data-testid="comment-post-loading">
        <Skeleton className="size-9 shrink-0 rounded-xs" />
        {placeholder}
      </span>
    );
  }
  const { found, text, video, url } = post.data;
  const network = t(channelText(message.channel));
  if (!found) {
    return (
      <span className="flex min-w-0 items-center gap-2">
        {label}
        {url ? <PostLink url={url} network={network} /> : null}
      </span>
    );
  }
  const picture = src !== null && (thumbnail?.src !== src || thumbnail.state !== 'failed');
  const state = waiting ? 'comment-post-loading' : 'comment-post';
  const body = (
    <>
      <span className="relative flex size-9 shrink-0 items-center justify-center overflow-hidden rounded-xs bg-chip text-text-muted">
        {picture ? (
          <img
            key={src}
            src={src}
            alt=""
            loading="lazy"
            referrerPolicy="no-referrer"
            className="size-full object-cover"
            onLoad={() => setThumbnail({ src, state: 'ready' })}
            onError={() => setThumbnail({ src, state: 'failed' })}
            data-testid="comment-post-image"
          />
        ) : <Icon icon={Newspaper} size="sm" />}
        {waiting ? <Skeleton className="absolute inset-0 size-full" /> : null}
        {video && !waiting ? (
          <span className="glass absolute inset-0 m-auto flex size-4 items-center justify-center rounded-full text-text" data-testid="comment-post-video">
            <Icon icon={Play} size="xs" />
          </span>
        ) : null}
      </span>
      {waiting ? placeholder : (
        <span className="flex min-w-0 flex-1 flex-col">
          {label}
          <span className="truncate text-small text-text-secondary" data-testid="comment-post-text">
            {text ?? t('conversations.comment.post.open')}
          </span>
        </span>
      )}
    </>
  );
  return url ? (
    <a href={url} target="_blank" rel="noopener noreferrer" className={cn(QUOTE, 'transition-colors hover:bg-hover')} aria-label={t('conversations.comment.post.openOn', { network })} aria-busy={waiting || undefined} data-testid={state}>
      {body}
    </a>
  ) : (
    <span className={QUOTE} aria-busy={waiting || undefined} data-testid={state}>
      {body}
    </span>
  );
}

export function PostThumb({ message }: { message: Pick<Message, 'id' | 'channel'> }) {
  const post = usePost(message);
  const [broken, setBroken] = useState(false);
  const imageUrl = post.data?.found ? post.data.imageUrl : null;
  return (
    <span aria-hidden className="flex size-8 shrink-0 items-center justify-center overflow-hidden rounded-sm bg-chip text-text-muted" data-testid="reply-to-post">
      {imageUrl !== null && !broken ? <img src={imageUrl} alt="" loading="lazy" referrerPolicy="no-referrer" className="size-full object-cover" onError={() => setBroken(true)} /> : <Icon icon={Newspaper} size="sm" />}
    </span>
  );
}

function PostLink({ url, network }: { url: string; network: string }) {
  const { t } = useApp();
  return (
    <a href={url} target="_blank" rel="noopener noreferrer" className="inline-flex items-center gap-1 text-caption-medium underline underline-offset-2 hover:no-underline" aria-label={t('conversations.comment.post.openOn', { network })} data-testid="comment-post-link">
      {t('conversations.comment.post.open')}
      <Icon icon={ExternalLink} size="xs" />
    </a>
  );
}

function ReplyQuote({ message, name, messages }: { message: Message; name: string; messages: readonly Message[] }) {
  const { t } = useApp();
  const post = usePost(message);
  const answered = messages.find((m) => m.id === post.data?.commentMessageId) ?? null;
  return (
    <span className={cn(QUOTE, 'h-auto w-auto flex-col items-stretch justify-center gap-0')} data-testid="comment-reply-label" data-reply="public">
      <span className="truncate text-caption-medium text-text-accent">{answered && name ? name : t('conversations.comment.replyOnPost')}</span>
      <span className="truncate text-small text-text-secondary">{answered ? firstLine(answered.body) : t('conversations.comment.onThePost')}</span>
    </span>
  );
}

const firstLine = (text: string) => text.trim().split('\n')[0] ?? '';

const CALL_RESULTS = ['answered', 'missed', 'voicemail', 'busy', 'failed', 'rejected', 'forwarded', 'completed', 'blocked', 'no-answer'] as const;

function CallBody({ message }: { message: Message }) {
  const { t } = useApp();
  const call = message.call;
  const voicemail = message.kind === 'voicemail';
  const missed = call?.direction === 'inbound' && call.result !== 'answered';
  const result = call && (CALL_RESULTS as readonly string[]).includes(call.result) ? t(`conversations.call.result.${call.result}` as MessageKey) : (call?.result ?? '');
  const icon = voicemail ? Voicemail : missed ? PhoneMissed : call?.direction === 'inbound' ? PhoneIncoming : PhoneOutgoing;
  const talkedOn = (call?.durationSeconds ?? 0) > 0;
  const agent = call?.byAiAgent ?? talkedOn;
  const words = call !== null && (agent || call.transcript !== null || call.transcriptNote !== null);
  return (
    <div className="flex flex-col gap-1" data-testid="call-entry">
      <span className="flex items-center gap-2 text-message">
        <Icon icon={icon} size="sm" className={missed ? 'text-danger' : ''} />
        {t(voicemail ? 'conversations.call.voicemail' : call?.direction === 'inbound' ? 'conversations.call.inbound' : 'conversations.call.outbound', { result })}
        {call?.durationSeconds ? (
          <>
            <span aria-hidden className="text-text-muted">
              ·
            </span>
            <Mono className="text-mono-meta">{clock(call.durationSeconds)}</Mono>
          </>
        ) : null}
        {call?.logged ? <Badge>{t('conversations.call.logged')}</Badge> : null}
      </span>
      {call?.outcome ? <span className="text-caption">{t('conversations.call.outcome', { outcome: call.outcome })}</span> : null}
      {call?.recordingUnavailable || call?.recordingState === 'failed' ? <span className="text-caption">{t('conversations.call.recordingFailed')}</span> : null}
      {call?.recordingState === 'not-consented' ? <span className="text-caption">{t('conversations.call.notConsented')}</span> : null}
      {call && (call.recording || words) ? (
        <span className="flex flex-wrap items-center gap-2 pt-1">
          {call.recording ? <RecordingPlayer callId={call.callId} /> : null}
          {words ? <TranscriptButton callId={call.callId} /> : null}
        </span>
      ) : null}
      {voicemail && message.body ? <p className="whitespace-pre-wrap text-message">{message.body}</p> : null}
    </div>
  );
}

function AiInfoButton({ messageId }: { messageId: string }) {
  const { t } = useApp();
  const [open, setOpen] = useState(false);
  return (
    <Popover open={open} onOpenChange={setOpen}>
      <PopoverTrigger asChild>
        <button type="button" className="tap-area inline-flex items-center rounded-sm text-text-accent pointer-coarse:relative" title={t('conversations.message.ai')} data-testid="ai-info-open">
          <Icon icon={Sparkles} size="xs" />
          <span className="sr-only">{t('conversations.message.ai')}</span>
        </button>
      </PopoverTrigger>
      <PopoverContent className="flex w-80 max-w-full flex-col gap-2" aria-label={t('conversations.ai.title')}>
        {open ? <AiInfoBody messageId={messageId} /> : null}
      </PopoverContent>
    </Popover>
  );
}

function AiInfoBody({ messageId }: { messageId: string }) {
  const { t, format } = useApp();
  const info = useToolQuery('conversations.messages.ai-info', { messageId });
  if (info.error) return <p className="text-small text-danger">{info.error.message}</p>;
  if (!info.data) return <Skeleton className="w-40" />;
  const data = info.data;
  return (
    <div className="flex flex-col gap-2 text-small" data-testid="ai-info">
      <span className="text-title-sm text-text">{t('conversations.ai.title')}</span>
      <span className="text-text-secondary">{t('conversations.ai.agent', { name: data.agent.name, version: data.agent.version })}</span>
      {data.sources.length ? (
        <div className="flex flex-col gap-1">
          <span className="text-caption-medium text-text-muted">{t('conversations.ai.sources')}</span>
          <ul className="flex flex-col gap-0.5">
            {data.sources.map((source) => (
              <li key={`${source.kind}:${source.id}`} className="truncate text-text">
                {source.title}
              </li>
            ))}
          </ul>
        </div>
      ) : null}
      {data.tools.length ? (
        <div className="flex flex-col gap-1">
          <span className="text-caption-medium text-text-muted">{t('conversations.ai.tools')}</span>
          <span className="flex flex-wrap gap-1">
            {data.tools.map((tool) => (
              <Badge key={tool}>
                <Mono className="text-mono-meta">{tool}</Mono>
              </Badge>
            ))}
          </span>
        </div>
      ) : null}
      <span className="flex items-center justify-between gap-2 border-t border-border pt-2">
        <span className="text-text-muted">{t('conversations.ai.cost')}</span>
        <Mono className="text-mono-meta text-text">{format.micros(data.cost.amountMicros, data.cost.currency)}</Mono>
      </span>
    </div>
  );
}

const NO_MESSAGES: readonly Message[] = [];

function BubbleMeta({ message, channel }: { message: Message; channel: string }) {
  const { t, format } = useApp();
  const at = new Date(message.at);
  return (
    <span className="ms-auto inline-flex shrink-0 items-center gap-1 self-end text-caption text-text-muted" data-testid="message-meta">
      {message.comment?.hidden ? (
        <span className="inline-flex items-center gap-0.5" data-testid="comment-hidden">
          <Icon icon={EyeOff} size="xs" />
          {t('conversations.comment.hiddenShort')}
        </span>
      ) : null}
      {message.direction === 'inbound' && message.comment?.privateReplyId ? (
        <span data-testid="private-reply-sent">{t('conversations.comment.answeredPrivately')}</span>
      ) : null}
      {message.commentReply === 'private' ? (
        <span data-testid="comment-reply-label" data-reply="private">
          {t('conversations.comment.viaComment')}
        </span>
      ) : null}
      {message.channel !== channel ? (
        <span role="img" aria-label={t(channelText(message.channel))} title={t(channelText(message.channel))} className="inline-flex">
          <Icon icon={channelIcon(message.channel)} size="xs" />
        </span>
      ) : null}
      {message.writtenByAi ? <AiInfoButton messageId={message.id} /> : null}
      <time dateTime={message.at} title={format.dateTime(at)}>
        {format.time(at)}
      </time>
      <StatusMark message={message} />
    </span>
  );
}

const Entry = memo(function Entry({
  message,
  onReply,
  repliesWanted = false,
  folded = false,
  channel,
  first,
  last,
  quote,
}: {
  message: Message;
  onReply: (message: Message) => void;
  repliesWanted?: boolean;
  folded?: boolean;
  channel: string;
  first: boolean;
  last: boolean;
  quote: { name: string; messages: readonly Message[] } | null;
}) {
  const { t, format } = useApp();
  const api = useApi();
  const run = useConversationChange();
  const [linking, setLinking] = useState(false);
  const swipe = useSwipeToReply(() => onReply(message));
  const at = new Date(message.at);

  if (message.kind === 'comment' && message.direction === 'internal') {
    const own = message.author?.id === api.session.userId;
    return (
      <li className="mt-4 flex justify-center first:mt-0" data-testid="internal-comment">
        <div className="flex max-w-xl flex-col gap-1 rounded-lg border border-border bg-warning-soft px-3 py-2">
          <div className="flex items-center gap-2 text-caption text-text-muted">
            <span className="text-caption-medium">{t('conversations.comment.internal')}</span>
            <Mono className="text-mono-meta">{format.dateTime(at)}</Mono>
            {own ? (
              <Button
                size="icon-sm"
                variant="ghost"
                className={TAP}
                aria-label={t('conversations.comment.delete')}
                onClick={() => void run('conversations.comments.delete', { id: message.id }, t('conversations.comment.deleted'))}
              >
                <Icon icon={Trash2} size="sm" />
              </Button>
            ) : null}
          </div>
          <p className="whitespace-pre-wrap text-message text-text">{message.body}</p>
        </div>
      </li>
    );
  }

  const outbound = message.direction === 'outbound';
  const isCall = message.kind === 'call' || message.kind === 'voicemail';
  const email = message.channel === 'email' && message.kind === 'message';
  const linkDialog = linking ? <LinkToRecordDialog conversationId={message.conversationId} messageId={message.id} onClose={() => setLinking(false)} /> : null;
  const actions = <MessageActions message={message} onReply={onReply} onLink={() => setLinking(true)} wanted={repliesWanted} />;

  if (email || isCall) {
    return (
      <li className={cn('group/message mt-4 flex flex-col gap-1 outline-none first:mt-0', email ? 'items-stretch' : outbound ? 'items-end' : 'items-start')} tabIndex={-1} data-testid="message" data-direction={message.direction}>
        <div
          className={cn(
            'flex flex-col gap-1',
            email ? 'w-full overflow-hidden rounded-lg border border-border bg-surface text-text' : 'max-w-xl rounded-lg px-3 py-2 ' + (outbound ? 'bg-bubble-out text-bubble-out-text' : 'bg-bubble-in text-text'),
          )}
        >
          {email ? (
            <span className="flex min-h-10 items-center gap-2 border-b border-border px-4 py-2" data-testid="email-subject">
              <Icon icon={outbound ? Send : Mail} size="sm" className="shrink-0 text-text-muted" />
              <span className="min-w-0 flex-1 truncate text-body-medium">{message.subject ?? t('conversations.email.noSubject')}</span>
            </span>
          ) : null}
          {isCall ? (
            <CallBody message={message} />
          ) : (
            <div className="px-4 py-3">
              <EmailBody messageId={message.id} text={message.body} folded={folded} />
            </div>
          )}
          {message.attachments.map((file) => (
            <span key={file.id} className={cn('text-caption', email && 'px-4 pb-2')}>
              {file.blocked ? t('conversations.attachment.blocked', { name: file.fileName }) : file.fileName}
            </span>
          ))}
        </div>
        <div className={cn('flex items-center gap-1 text-caption text-text-muted', email && outbound && 'self-end')}>
          {message.channel !== channel ? <span>{t(channelText(message.channel))}</span> : null}
          <time dateTime={message.at}>{format.dateTime(at)}</time>
          {message.writtenByAi ? <AiInfoButton messageId={message.id} /> : null}
          <StatusMark message={message} />
          {actions}
        </div>
        {linkDialog}
        <MessageProblems message={message} />
        {email && outbound && (message.notSentTo?.length ?? 0) > 0 ? (
          <ul className="flex flex-col items-end gap-0.5 self-end text-end text-caption text-text-muted" data-testid="message-not-sent-to">
            {(message.notSentTo ?? []).map((copy) => (
              <li key={`${copy.role}:${copy.address}`}>{t('conversations.email.notSentTo', { address: copy.address, why: copy.why })}</li>
            ))}
          </ul>
        ) : null}
      </li>
    );
  }

  const inbound = message.direction === 'inbound';
  const comment = inbound ? message.comment : null;
  const mediaShare = isMediaShare(message.shared?.kind);
  let body = message.body;
  if (mediaShare && message.attachments.every((file) => !file.fileId)) {
    const lines = body.split('\n');
    if (lines.at(-1) === (outbound ? UNREAD_SENT_FILE : UNREAD_FILE)) body = lines.slice(0, -1).join('\n');
  }
  return (
    <li className={cn('group/message flex items-end gap-2 outline-none first:mt-0', first ? 'mt-4' : 'mt-1', outbound && 'flex-row-reverse')} tabIndex={-1} data-testid="message" data-direction={message.direction}>
      {inbound ? last ? <ContactAvatar contactId={message.contactId} size={30} /> : <span aria-hidden className="w-avatar-30 shrink-0" /> : null}
      <div className={cn('flex min-w-0 flex-col gap-1', outbound ? 'items-end' : 'items-start')}>
        <div className={cn('flex min-w-0 max-w-full items-center gap-1 pointer-coarse:flex-wrap', outbound && 'flex-row-reverse')}>
          <div
            {...(comment ? swipe : {})}
            className={cn(
              'flex min-w-0 max-w-xl flex-col gap-1.5 rounded-lg',
              mediaShare ? 'p-1' : 'px-3 py-2',
              outbound ? (message.writtenByAi ? 'border border-accent-border bg-bubble-ai text-text' : 'bg-bubble-out text-bubble-out-text') : 'bg-bubble-in text-text',
            )}
          >
            {message.inReplyTo?.kind === 'message' ? (
              <span className={cn(QUOTE, 'line-clamp-2 text-small text-text-secondary')}>
                {message.inReplyTo.quote ? t('conversations.composer.quoted', { comment: message.inReplyTo.quote }) : t('conversations.message.inReplyTo')}
              </span>
            ) : null}
            {message.comment ? <CommentPostQuote message={message} /> : null}
            {quote ? <ReplyQuote message={message} {...quote} /> : null}
            {message.kind === 'feedback' ? (
              <span className="text-caption-medium" data-testid="feedback-entry">
                {message.rating === null ? t('conversations.feedback.title') : t('conversations.feedback.rated', { rating: message.rating })}
              </span>
            ) : null}
            {message.subject ? <span className="text-body-medium">{message.subject}</span> : null}
            {message.shared ? <SharedCard message={message} /> : <MessageFiles files={message.attachments} />}
            <div className={cn('flex flex-wrap items-end gap-x-3 gap-y-0.5', mediaShare && 'px-1.5 pb-0.5')}>
              {!body && message.kind === 'message' && message.attachments.length === 0 && !message.shared ? (
                <p className="min-w-0 flex-auto text-message text-text-muted italic" data-testid="message-empty">
                  {t('conversations.message.empty')}
                </p>
              ) : null}
              {body ? (
                message.channel === 'live-chat' && message.kind === 'message' ? (
                  <div className="min-w-0 flex-auto">
                    <ChatText body={body} />
                  </div>
                ) : (
                  <p className="min-w-0 flex-auto whitespace-pre-wrap text-message">{body}</p>
                )
              ) : null}
              <BubbleMeta message={message} channel={channel} />
            </div>
          </div>
          {actions}
        </div>
        <Reactions message={message} outbound={outbound} />
        <MessageChanges message={message} outbound={outbound} />
        <MessageProblems message={message} />
      </div>
      {linkDialog}
    </li>
  );
});

const ACTIVITY_ICONS = {
  appointment: CalendarClock,
  payment: CreditCard,
  document: FileText,
  task: ListChecks,
  note: NotebookPen,
  review: MessageSquareQuote,
  'review-request': MessageSquareQuote,
} as const satisfies Record<string, LucideIcon>;
type ActivityType = keyof typeof ACTIVITY_ICONS;
const ACTIVITY_TYPES = Object.keys(ACTIVITY_ICONS) as ActivityType[];

const ActivityEntry = memo(function ActivityEntry({ type, summary, at }: { type: ActivityType; summary: string; at: string }) {
  const { format } = useApp();
  return (
    <li className="mt-4 flex justify-center first:mt-0" data-testid="thread-activity" data-type={type}>
      <span className="inline-flex max-w-full items-center gap-2 text-small text-text-muted">
        <Icon icon={ACTIVITY_ICONS[type]} size="sm" className="shrink-0 text-text-muted" />
        <span className="min-w-0 truncate">{summary}</span>
        <span aria-hidden className="shrink-0">
          ·
        </span>
        <Mono className="shrink-0 text-mono-meta text-text-muted">{format.time(new Date(at))}</Mono>
      </span>
    </li>
  );
});

type ThreadShow = 'all' | 'messages' | 'activity';
const SHOWS: readonly ThreadShow[] = ['all', 'messages', 'activity'];

type ThreadItem = { kind: 'message'; at: string; message: Message } | { kind: 'activity'; at: string; id: string; type: ActivityType; summary: string };

const bubbleOf = (m: Message) => !(m.channel === 'email' && m.kind === 'message') && m.kind !== 'call' && m.kind !== 'voicemail' && !(m.kind === 'comment' && m.direction === 'internal');

function useReadWhenVisible(id: string, messageId: string | undefined) {
  const api = useApi();
  const view = useRef<HTMLDivElement>(null);
  const lastRead = useRef<string | undefined>(undefined);
  useEffect(() => {
    const element = view.current;
    if (!messageId || !element || lastRead.current === messageId) return;
    let active = true;
    const observer = new IntersectionObserver(([entry]) => {
      if (!active || !entry?.isIntersecting || !entry.intersectionRect.height || document.hidden || lastRead.current === messageId || view.current !== element) return;
      lastRead.current = messageId;
      observer.disconnect();
      void api.call('conversations.get', { id }).then(() => api.cache.invalidate('conversations.list'), () => {
        if (lastRead.current === messageId) lastRead.current = undefined;
      });
    });
    const observe = () => {
      observer.disconnect();
      if (!document.hidden && lastRead.current !== messageId) observer.observe(element);
    };
    observe();
    document.addEventListener('visibilitychange', observe);
    return () => {
      active = false;
      document.removeEventListener('visibilitychange', observe);
      observer.disconnect();
    };
  }, [id, messageId, api]);
  return view;
}

export function Thread({ conversation, onReply, markWhenVisible = false, repliesWanted = false, newCount = 0 }: { conversation: Conversation; onReply: (message: Message) => void; repliesWanted?: boolean; newCount?: number; markWhenVisible?: boolean }) {
  const { t, format } = useApp();
  const [show, setShow] = useState<ThreadShow>('all');
  const entries = useToolQuery('conversations.messages.list', { conversationId: conversation.id, limit: 200 });
  const timeline = useToolQuery('records.timeline.list', show === 'messages' ? null : { recordId: conversation.contactId, types: ACTIVITY_TYPES, limit: 100 });
  const contact = useToolQuery('contacts.get', { id: conversation.contactId });
  const photo = photoOf(contact.data);
  const filesKnown = contact.data !== undefined || contact.error !== null;
  const messages = entries.data?.messages ?? NO_MESSAGES;
  const unread = markWhenVisible && conversation.unreadCount > 0 && show !== 'activity' ? conversation.lastMessage?.id : undefined;
  const view = useReadWhenVisible(conversation.id, unread && messages.some((m) => m.id === unread) ? unread : undefined);
  const name = contact.data ? contactKind.name(contact.data) : '';
  const quote = useMemo(() => ({ name, messages }), [name, messages]);
  const attached = new Set(messages.flatMap((m) => m.attachments.flatMap((a) => (a.fileId ? [a.fileId] : []))));
  const lastAtOpen = useRef(conversation.lastMessage?.id);
  const firstNewRef = useRef<string | null | undefined>(newCount > 0 ? undefined : null);
  if (firstNewRef.current === undefined && entries.data) {
    const end = lastAtOpen.current ? messages.findIndex((m) => m.id === lastAtOpen.current) : messages.length - 1;
    if (end >= 0) {
      const incoming = messages.slice(0, end + 1).filter((m) => m.direction === 'inbound');
      firstNewRef.current = incoming[Math.max(0, incoming.length - newCount)]?.id ?? null;
    }
  }
  const firstNew = firstNewRef.current ?? null;
  const newestEmail = messages.findLast((m) => m.channel === 'email' && m.kind === 'message')?.id ?? null;
  const items: ThreadItem[] = [
    ...(show === 'activity' ? [] : messages.map((message): ThreadItem => ({ kind: 'message', at: message.at, message }))),
    ...(show === 'messages'
      ? []
      : (timeline.data?.entries ?? []).flatMap((e): ThreadItem[] =>
          e.type in ACTIVITY_ICONS && !(e.type === 'document' && (!filesKnown || (photo !== null && e.refId === photo) || attached.has(e.refId ?? ''))) ? [{ kind: 'activity', at: e.at, id: e.id, type: e.type as ActivityType, summary: e.summary }] : [],
        )),
  ].sort((a, b) => a.at.localeCompare(b.at));

  return (
    <div className="flex min-h-12 flex-1 flex-col">
      <div role="group" aria-label={t('conversations.thread.show')} className="flex shrink-0 justify-center gap-0.5 border-b border-border px-3 py-1.5 pointer-coarse:py-0">
        {SHOWS.map((value) => (
          <Button
            key={value}
            size="sm"
            variant="ghost"
            aria-pressed={show === value}
            className={cn('h-control-sm px-2.5', TAP_LABELLED, show === value && 'bg-surface text-text shadow-xs hover:bg-surface')}
            onClick={() => setShow(value)}
            data-testid={`thread-show-${value}`}
          >
            {t(`conversations.thread.show.${value}` as MessageKey)}
          </Button>
        ))}
      </div>
      <div className="flex min-h-0 flex-1 flex-col-reverse overflow-y-auto px-3 py-4 md:px-6" ref={view} data-testid="thread">
        <div className="flex flex-col gap-4">
          {entries.error ? <ReadNotice title={t('conversations.thread.error')} error={entries.error} /> : null}
          {entries.loading ? <Skeleton className="h-16 w-1/2" /> : null}
          {entries.data?.cursor ? <Notice title={t('conversations.thread.more', { count: format.number(messages.length) })} /> : null}
          {show === 'activity' && timeline.data && items.length === 0 ? <p className="text-center text-small text-text-muted">{t('conversations.thread.noActivity')}</p> : null}
          <ol className="flex flex-col" aria-label={t('conversations.thread.label')}>
            {items.map((item, i) => {
              const day = new Date(item.at).toDateString();
              const before = items[i - 1];
              const after = items[i + 1];
              const joins = (other: ThreadItem | undefined) =>
                item.kind === 'message' && other?.kind === 'message' && bubbleOf(item.message) && bubbleOf(other.message) && other.message.direction === item.message.direction && new Date(other.at).toDateString() === day;
              const firstNewHere = item.kind === 'message' && item.message.id === firstNew;
              return (
                <Fragment key={item.kind === 'message' ? item.message.id : `activity-${item.id}`}>
                  {before === undefined || new Date(before.at).toDateString() !== day ? (
                    <li className="mt-4 flex items-center gap-3 first:mt-0" aria-hidden data-testid="thread-day">
                      <span className="h-px flex-1 bg-border" />
                      <span className="inline-flex items-center gap-1.5 font-mono text-mono-meta text-text-muted">
                        <Icon icon={CalendarDays} size="xs" />
                        {format.date(new Date(item.at))}
                      </span>
                      <span className="h-px flex-1 bg-border" />
                    </li>
                  ) : null}
                  {item.kind === 'activity' ? (
                    <ActivityEntry type={item.type} summary={item.summary} at={item.at} />
                  ) : (
                    <>
                      {item.message.id === firstNew ? (
                        <li className="mt-4 flex items-center gap-3 first:mt-0" data-testid="thread-new">
                          <span className="text-small-medium text-text-accent">{t('conversations.thread.new')}</span>
                          <span aria-hidden className="h-px flex-1 bg-accent" />
                        </li>
                      ) : null}
                      <Entry
                        message={item.message}
                        onReply={onReply}
                        repliesWanted={repliesWanted}
                        folded={item.message.channel === 'email' && item.message.id !== newestEmail}
                        channel={conversation.channel}
                        first={!joins(before) || firstNewHere}
                        last={!joins(after) || (after?.kind === 'message' && after.message.id === firstNew)}
                        quote={item.message.commentReply === 'public' ? quote : null}
                      />
                    </>
                  )}
                </Fragment>
              );
            })}
          </ol>
        </div>
      </div>
    </div>
  );
}
