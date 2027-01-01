// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { addDays, dateOf, instantAt, weekdayOf, type LocalDate } from '@mados/shared/local-time';
import { isWalletStop } from '@mados/shared';
import { Avatar, Badge, Button, Dialog, DialogContent, Icon, Menu, MenuContent, MenuItem, MenuSeparator, MenuTrigger, Mono, Notice, Popover, PopoverAnchor, PopoverContent, PopoverTrigger, Skeleton, Tooltip, cn } from '@mados/ui';
import { Link, useNavigate } from '@tanstack/react-router';
import { AlarmClock, ArrowLeft, Ban, CalendarClock, CalendarDays, Check, CircleAlert, ClipboardList, Copy, CreditCard, ExternalLink, FileText, ListChecks, MessageSquareQuote, Newspaper, NotebookPen, Play, type LucideIcon, CheckCheck, Clock, Download, EyeOff, Eye, GitMerge, Link2, Mail, MoreHorizontal, Phone, PhoneIncoming, PhoneMissed, PhoneOutgoing, Plus, Reply, RotateCcw, Send, ShieldAlert, SmilePlus, Sparkles, Star, Trash2, UserMinus, UserPlus, UserRound, UserRoundPen, Voicemail, X } from 'lucide-react';
import { Fragment, Suspense, memo, useEffect, useMemo, useRef, useState, type PointerEvent, type ReactNode, type RefObject } from 'react';
import { today } from '../i18n/format.ts';
import { useShownContact } from '../shared/contact-page.ts';
import { DateTimeInput } from '../shared/date-input.tsx';
import { useApi, useToolQuery } from '../api/api-context.tsx';
import { errorOf } from '../api/tools.ts';
import { useApp } from '../app-context.tsx';
import { usePrepareOnIntent } from '../routes/intent.ts';
import { contactPanel } from '../routes/screens.ts';
import { channelIcon } from './channel-icon.ts';
import { ChatText } from './chat-text.tsx';
import { useSender } from './contact-name.tsx';
import { EmailBody } from './email-body.tsx';
import { LinkToRecordDialog } from './link-dialog.tsx';
import { MoveMessageDialog } from './move-dialog.tsx';
import { isMediaShare, MessageChanges, MessageFiles, Reactions, SharedCard, SmallPicture, whatItIs, wordsOf } from './message-media.tsx';
import type { MessageKey } from '../i18n/translator.ts';
import { RecordingPlayer, TranscriptButton } from '../messaging/phone/recording.tsx';
import { useDial } from '../messaging/phone/dial.ts';
import { DropDialog } from '../messaging/phone/voicemail-drop.tsx';
import { clock, isMissed, resultOf } from '../messaging/phone/types.ts';
import { actionWords } from '../shared/actions.ts';
import { SamePersonDialog } from '../crm/same-person.tsx';
import { lazyPart } from '../areas/lazy.ts';
import { FormAnswers, answers, signedDocument } from '../records/page/form-answers.tsx';
import { photoOf } from '../shared/contact-avatar.tsx';
import { Answering } from './answering.tsx';
import { useOpenKept } from './maybe-same.tsx';
import { ProfileHandle } from './social-profile.tsx';
import { ContactAvatar, ContactName, useExport } from './inbox-list.tsx';
import { useToast } from '../shell/toasts.tsx';
import { contactKind } from '../records/kinds.ts';
import { NotSentWords, SendAgainButton, TopUpLink } from './not-sent.tsx';
import { channelText, EMOJI, NOT_SENT, type Conversation, type Message, type MessageStatus, type OpenedConversation } from './types.ts';
import { ReadNotice } from '../settings/access.tsx';
import { IfMay, mayShow, useMay } from '../shared/may.tsx';
import { PersonPicker, usePeople } from '../shared/people.tsx';

import { useConversationChange } from './change.ts';
import { placeMessage, useActivity, useImported, useOlderOnScroll, useThread } from './thread-read.ts';

const DocumentDetail = lazyPart(async () => (await import('../money/payments/document-detail.tsx')).DocumentDetail);

function assigneeText(t: ReturnType<typeof useApp>['t'], assigneeId: string | null, me: string, nameOf: (id: string) => string | undefined, namesLoading: boolean): string | null {
  if (assigneeId === null) return null;
  if (assigneeId === me) return t('conversations.assignee.you');
  const name = nameOf(assigneeId);
  if (name !== undefined) return t('conversations.assignee.named', { name });
  return namesLoading ? null : t('conversations.assignee.someone');
}

function snoozeTimes(zone: string): { key: MessageKey; at: Date }[] {
  const day = today(zone);
  const nine = (date: LocalDate) => new Date(instantAt(date, '09:00', zone));
  return [
    { key: 'conversations.snooze.later', at: new Date(Date.now() + 3 * 3_600_000) },
    { key: 'conversations.snooze.tomorrow', at: nine(addDays(day, 1)) },
    { key: 'conversations.snooze.nextWeek', at: nine(addDays(day, (8 - weekdayOf(day)) % 7 || 7)) },
  ];
}

const TAP = 'pointer-coarse:size-control';
const TAP_LABELLED = 'pointer-coarse:h-control pointer-coarse:min-w-control';

function SnoozeMenu({ conversation }: { conversation: Conversation }) {
  const { t, format, prefs } = useApp();
  const run = useConversationChange();
  const [custom, setCustom] = useState<string | null>(null);
  const [open, setOpen] = useState(false);
  const snoozed = conversation.status === 'snoozed';
  const snooze = (at: string | null) => {
    setOpen(false);
    void run('conversations.update', { id: conversation.id, snoozeUntil: at }, at ? t('conversations.snooze.done', { time: format.dateTime(new Date(at)) }) : t('conversations.snooze.cleared'));
  };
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
        {snoozeTimes(prefs.timeZone).map((option) => (
          <Button key={option.key} variant="ghost" size="sm" className="justify-between pointer-coarse:h-control" onClick={() => snooze(option.at.toISOString())} data-testid="snooze-option">
            {t(option.key)}
            <Mono className="text-mono-meta text-text-muted">{format.dateTime(option.at)}</Mono>
          </Button>
        ))}
        <label className="mt-2 flex flex-col gap-1 text-small text-text-secondary">
          {t('conversations.snooze.until')}
          <DateTimeInput zone={prefs.timeZone} value={custom} onChange={setCustom} />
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
  const [merging, setMerging] = useState(false);
  const [assigning, setAssigning] = useState(false);
  const { people, byId, namesLoading } = usePeople();
  const openKept = useOpenKept(conversation?.id);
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
          <Button size="icon-sm" variant="ghost" className={TAP} aria-label={t('conversations.callContact')} onClick={() => dial({ contactId: conversation.contactId, ...(conversation.channel === 'live-chat' ? { fromChatId: conversation.id } : {}) })} data-testid="call-contact">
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
            <IfMay tool="contacts.merge.apply">
              <MenuItem onSelect={() => setMerging(true)} data-testid="conversation-same-person">
                <Icon icon={GitMerge} size="sm" />
                {t('crm.samePerson.open')}
              </MenuItem>
            </IfMay>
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
      {merging ? <SamePersonDialog contactId={conversation.contactId} subAccountId={api.subAccountId} onClose={() => setMerging(false)} onMerged={(contactId) => void openKept(contactId)} /> : null}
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

const stopped = (message: Pick<Message, 'status' | 'statusReason'>): boolean => message.status === 'blocked' || message.statusReason === 'sender-refused';

const MARKS: Partial<Record<MessageStatus, LucideIcon>> = { cancelled: X, queued: Clock, scheduled: Clock, sent: Check, delivered: CheckCheck, read: CheckCheck };
const NOT_REACHED: ReadonlySet<MessageStatus> = new Set(['failed', 'undelivered', 'blocked', 'complained']);

function StatusMark({ message }: { message: Message }) {
  const { t, format } = useApp();
  if (message.direction !== 'outbound') return null;
  const failed = NOT_REACHED.has(message.status) || stopped(message);
  const mark = failed ? CircleAlert : MARKS[message.status];
  if (!mark) return null;
  const words =
    message.status === 'scheduled' && message.scheduledFor
      ? t('conversations.state.scheduledFor', { time: format.dateTime(new Date(message.scheduledFor)) })
      : handedOver(message)
        ? t('conversations.state.sending')
        : stopped(message)
          ? t('conversations.state.blockedTitle')
          : t(`conversations.state.${message.status}` as MessageKey);
  const detail = message.status === 'queued' ? (message.statusDetail ?? t('conversations.state.queuedHint')) : (message.statusDetail ?? words);
  return (
    <span role="img" aria-label={words} title={detail} className={cn('inline-flex shrink-0', failed ? 'text-danger' : message.status === 'read' && 'text-text-accent')} data-testid="message-state" data-status={message.status}>
      <Icon icon={mark} size="xs" />
    </span>
  );
}

const DND_GROUPS: Partial<Record<string, 'sms' | 'email' | 'whatsapp'>> = { sms: 'sms', mms: 'sms', email: 'email', whatsapp: 'whatsapp' };

function MayOptOut({ message }: { message: Message }) {
  const { t } = useApp();
  const api = useApi();
  const run = useConversationChange();
  const contact = useToolQuery('contacts.get', { id: message.contactId });
  const [busy, setBusy] = useState(false);
  const group = DND_GROUPS[message.channel] ?? 'social';
  if (contact.loading || contact.data?.dnd?.includes(group)) return null;
  const turnOn = () => {
    setBusy(true);
    void run('contacts.dnd.set', { id: message.contactId, channels: [group], on: true }, t('conversations.mayOptOut.done'), () => api.cache.invalidate('contacts.get', 'consent.check')).finally(() => setBusy(false));
  };
  return (
    <Notice
      tone="warning"
      className="mt-1"
      data-testid="message-may-opt-out"
      title={t('conversations.mayOptOut.title')}
      action={
        <IfMay tool="contacts.dnd.set">
          <Button size="sm" variant="secondary" className="pointer-coarse:h-control" disabled={busy} onClick={turnOn} data-testid="message-dnd-on">
            {t('conversations.mayOptOut.turnOn')}
          </Button>
        </IfMay>
      }
    />
  );
}

function MessageProblems({ message }: { message: Message }) {
  const { t, format } = useApp();
  const api = useApi();
  const run = useConversationChange();
  if (message.direction === 'inbound' && message.statusReason === 'may-opt-out') return <MayOptOut message={message} />;
  if (message.direction !== 'outbound') return null;
  if (stopped(message)) {
    const reason = message.statusReason ?? null;
    const words = reason === null ? undefined : NOT_SENT[reason];
    return (
      <Notice
        tone="danger"
        className="mt-1"
        data-testid="message-blocked"
        title={t('conversations.state.blockedTitle')}
        description={reason !== null && words ? <NotSentWords reason={reason} /> : message.statusDetail ? message.statusDetail.replace(/^Not sent[:.]\s*/i, '') : t('conversations.state.blocked')}
        action={
          isWalletStop(reason) ? (
            <span className="flex max-w-80 flex-wrap items-center gap-2">
              <TopUpLink reason={reason} />
              <SendAgainButton messageId={message.id} />
            </span>
          ) : reason === 'texting-held' ? (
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
  if (message.status === 'cancelled') {
    return (
      <span className="text-caption text-text-muted" data-testid="message-cancelled">
        {t('conversations.state.cancelledWhy', { why: message.statusDetail?.replace(/^Not sent[:.]\s*/i, '') ?? t('conversations.state.cancelled') })}
      </span>
    );
  }
  if (message.status === 'scheduled') {
    return (
      <span className="flex items-center gap-1 text-caption text-text-muted" data-testid="message-scheduled">
        {message.scheduledFor ? t('conversations.state.scheduledFor', { time: format.dateTime(new Date(message.scheduledFor)) }) : t('conversations.state.scheduled')}
        <Button size="sm" variant="ghost" className="pointer-coarse:h-control" data-testid="cancel-scheduled" onClick={() => void run('conversations.scheduled.cancel', { messageId: message.id }, t('conversations.scheduled.cancelled'), (changed) => placeMessage(api, changed))}>
          <Icon icon={X} size="sm" />
          {t('conversations.scheduled.cancel')}
        </Button>
      </span>
    );
  }
  return null;
}

type Reacts = { emoji: string[]; takeBack: boolean };

const QUICK = ['❤️', '😂', '😮', '😢', '👍', '🙏'];
const WHATSAPP_REACTS_MS = 30 * 86_400_000;
const HOLD_MS = 450;

function liftIsNoPress() {
  const stop = (event: Event) => {
    event.stopPropagation();
    event.preventDefault();
  };
  const lifted = () => setTimeout(() => window.removeEventListener('click', stop, true), 300);
  window.addEventListener('click', stop, true);
  window.addEventListener('pointerup', lifted, { once: true });
  window.addEventListener('pointercancel', lifted, { once: true });
}

function useReaction(message: Message, reacts: Reacts | null) {
  const api = useApi();
  const toast = useToast();
  const [wish, setWish] = useState<string | null | undefined>(undefined);
  const [open, setOpen] = useState(false);
  const held = useRef<ReturnType<typeof setTimeout> | undefined>(undefined);
  const row = useRef<HTMLDivElement>(null);
  const may = reacts !== null && message.direction === 'inbound' && message.kind === 'message' && !message.comment && !message.unsentAt && !(message.channel === 'whatsapp' && Date.now() - Date.parse(message.at) > WHATSAPP_REACTS_MS);
  const mine = message.reactions?.find((r) => r.by === 'business')?.emoji ?? null;
  const react = (emoji: string | null) => {
    setOpen(false);
    if (wish !== undefined) return;
    setWish(emoji);
    void api
      .change('conversations.messages.react', { messageId: message.id, emoji })
      .then(
        ({ data }) => placeMessage(api, data),
        (error: unknown) => {
          toast({ message: errorOf(error).message, tone: 'danger' });
          api.cache.invalidate('conversations.messages.list', 'conversations.get');
        },
      )
      .finally(() => setWish(undefined));
  };
  const drop = () => clearTimeout(held.current);
  useEffect(() => drop, []);
  return {
    choices: may ? { ...reacts, mine, react, open, setOpen, busy: wish !== undefined, row } : null,
    row,
    wish,
    takeBack: may && reacts.takeBack ? () => react(null) : undefined,
    hold: may
      ? {
          onPointerDown: (event: PointerEvent<HTMLElement>) => {
            drop();
            if (event.pointerType === 'touch') held.current = setTimeout(() => {
              setOpen(true);
              liftIsNoPress();
            }, HOLD_MS);
          },
          onPointerMove: (event: PointerEvent<HTMLElement>) => {
            if (Math.abs(event.movementX) + Math.abs(event.movementY) > 4) drop();
          },
          onPointerUp: drop,
          onPointerCancel: drop,
          onPointerLeave: drop,
        }
      : {},
  };
}

function ReactButton({ choices }: { choices: NonNullable<ReturnType<typeof useReaction>['choices']> }) {
  const { t } = useApp();
  const [more, setMore] = useState(false);
  const all = choices.emoji.length > 0 ? choices.emoji : [...QUICK, ...EMOJI.filter((e) => !QUICK.includes(e))];
  const shown = more ? all : all.slice(0, QUICK.length);
  const { row } = choices;
  const button = useRef<HTMLButtonElement>(null);
  const byKeys = useRef(false);
  const anchor = useMemo(() => {
    const around = {
      get contextElement() {
        return row.current ?? undefined;
      },
      getBoundingClientRect: () => {
        const box = row.current?.getBoundingClientRect() ?? new DOMRect();
        const need = more ? 280 : 72;
        return box.top >= need || window.innerHeight - box.bottom >= need ? box : new DOMRect(box.x, need, box.width, 0);
      },
    };
    return { current: around };
  }, [row, more]);
  const setOpen = (open: boolean) => {
    if (!open) setMore(false);
    choices.setOpen(open);
  };
  return (
    <Popover open={choices.open} onOpenChange={setOpen}>
      <PopoverAnchor virtualRef={anchor} />
      <Button
        ref={button}
        size="icon-sm"
        variant="ghost"
        className={TAP}
        disabled={choices.busy}
        aria-haspopup="dialog"
        aria-expanded={choices.open}
        aria-label={t('conversations.reaction.add')}
        title={t('conversations.reaction.add')}
        onClick={(e) => {
          byKeys.current = e.detail === 0;
          setOpen(!choices.open);
        }}
        data-testid="react-open"
      >
        <Icon icon={SmilePlus} size="sm" />
      </Button>
      <PopoverContent
        side="top"
        align="start"
        className={cn('w-auto p-1', !more && 'rounded-full')}
        aria-label={t('conversations.reaction.add')}
        onCloseAutoFocus={(e) => {
          e.preventDefault();
          if (byKeys.current) button.current?.focus();
          byKeys.current = false;
        }}
        onPointerDownOutside={(e) => {
          if (button.current?.contains(e.target as Node)) e.preventDefault();
        }}
        onFocusOutside={(e) => e.preventDefault()}
        data-testid="reaction-picker"
      >
        <div className={cn('gap-0.5', more ? 'grid max-h-64 grid-cols-7 overflow-y-auto max-sm:grid-cols-6' : 'flex')}>
          {shown.map((emoji) => {
            const mine = emoji === choices.mine;
            return (
              <Button
                key={emoji}
                size="icon-sm"
                variant="ghost"
                className={cn('text-heading', TAP, mine && 'bg-accent-soft')}
                aria-pressed={mine}
                aria-label={mine && choices.takeBack ? t('conversations.reaction.takeBack', { emoji }) : emoji}
                onClick={() => (mine ? (choices.takeBack ? choices.react(null) : setOpen(false)) : choices.react(emoji))}
                data-testid="reaction-option"
              >
                {emoji}
              </Button>
            );
          })}
          {!more && all.length > QUICK.length ? (
            <Button size="icon-sm" variant="ghost" className={TAP} aria-label={t('conversations.reaction.more')} title={t('conversations.reaction.more')} onClick={() => setMore(true)} data-testid="reaction-more">
              <Icon icon={Plus} size="sm" />
            </Button>
          ) : null}
        </div>
      </PopoverContent>
    </Popover>
  );
}

function MessageActions({ message, onReply, onLink, onMove, wanted, choices }: { message: Message; onReply: (message: Message) => void; onLink: () => void; onMove: () => void; wanted: boolean; choices: ReturnType<typeof useReaction>['choices'] }) {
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
        ((comment && wanted) || choices?.open) && 'opacity-100 pointer-coarse:flex',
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
      {choices ? <ReactButton choices={choices} /> : null}
      {message.body.trim() ? (
        <Button size="icon-sm" variant="ghost" className={TAP} aria-label={t('conversations.message.copy')} title={t('conversations.message.copy')} data-testid="copy-message" onClick={copy}>
          <Icon icon={Copy} size="sm" />
        </Button>
      ) : null}
      <Button size="icon-sm" variant="ghost" className={TAP} aria-label={t('conversations.link.message')} title={t('conversations.link.message')} onClick={onLink} data-testid="link-message">
        <Icon icon={Link2} size="sm" />
      </Button>
      {message.status === 'scheduled' || message.status === 'queued' ? null : (
        <IfMay tool="conversations.messages.move">
          <Button size="icon-sm" variant="ghost" className={TAP} aria-label={t('conversations.move.title')} title={t('conversations.move.title')} onClick={onMove} data-testid="move-message">
            <Icon icon={UserRoundPen} size="sm" />
          </Button>
        </IfMay>
      )}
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

function AnsweredQuote({ message, about, onOpen }: { message: Message; about: NonNullable<Message['inReplyTo']>; onOpen: (id: string) => void }) {
  const { t } = useApp();
  const senderOf = useSender();
  const original = about.message;
  if (!original) {
    return (
      <span className={cn(QUOTE, 'line-clamp-2 h-auto text-small text-text-secondary')} data-testid="answered">
        {about.quote ? t('conversations.composer.quoted', { comment: about.quote }) : t(about.gone ? 'conversations.message.gone' : 'conversations.message.inReplyTo')}
      </span>
    );
  }
  const sender = senderOf({ author: original.author, byAi: original.writtenByAi, aiAgentName: original.aiAgentName });
  const what = whatItIs(original);
  const words = firstLine(wordsOf(about.quote ?? '', original));
  return (
    <button type="button" className={cn(QUOTE, 'cursor-pointer transition-colors hover:bg-hover')} onClick={() => onOpen(original.id)} data-testid="answered">
      {what ? <SmallPicture message={original} icon={what.icon} /> : null}
      <span className="flex min-w-0 flex-1 flex-col">
        <span className="truncate text-caption-medium text-text-accent">
          {original.direction === 'inbound' ? <ContactName contactId={message.contactId} /> : (sender.own ? t('shared.person.you') : (sender.name ?? t('messaging.phone.yourBusiness')))}
        </span>
        <span className="truncate text-small text-text-secondary">{words || t(what?.label ?? 'conversations.message.empty')}</span>
      </span>
    </button>
  );
}

const firstLine = (text: string) => text.trim().split('\n')[0] ?? '';

const CALL_RESULTS = ['answered', 'missed', 'voicemail', 'busy', 'failed', 'rejected', 'forwarded', 'completed', 'blocked', 'no-answer'] as const;

function CallBody({ message }: { message: Message }) {
  const { t } = useApp();
  const call = message.call;
  const voicemail = message.kind === 'voicemail';
  const missed = call !== null && isMissed(call);
  const named = call ? resultOf(call) : '';
  const result = (CALL_RESULTS as readonly string[]).includes(named) ? t(`conversations.call.result.${named}` as MessageKey) : named;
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
      {call?.byAiAgent ? (
        <span className="inline-flex items-center gap-1 text-caption">
          <Icon icon={Sparkles} size="xs" className="text-text-accent" />
          {message.aiAgentName ?? t('conversations.message.aiAgent')}
        </span>
      ) : null}
      {call?.outcome ? <span className="text-caption">{t('conversations.call.outcome', { outcome: call.outcome })}</span> : null}
      {call?.notes ? (
        <p className="whitespace-pre-wrap text-caption" data-testid="call-entry-notes">
          {t('conversations.call.notes', { notes: call.notes })}
        </p>
      ) : null}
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

function AiInfoButton({ message }: { message: Message }) {
  const { t } = useApp();
  const [open, setOpen] = useState(false);
  return (
    <Popover open={open} onOpenChange={setOpen}>
      <PopoverTrigger asChild>
        <button type="button" className="tap-area inline-flex min-w-0 items-center gap-1 rounded-sm text-text-accent pointer-coarse:relative" title={t('conversations.message.ai')} data-testid="ai-info-open">
          <Icon icon={Sparkles} size="xs" />
          <span className="sr-only">{t('conversations.message.ai')}</span>
          {message.aiAgentName ? <span className="truncate">{message.aiAgentName}</span> : null}
        </button>
      </PopoverTrigger>
      <PopoverContent className="flex w-80 max-w-full flex-col gap-2" aria-label={t('conversations.ai.title')}>
        {open ? <AiInfoBody messageId={message.id} /> : null}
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
              <Badge key={tool}>{actionWords(tool, t)}</Badge>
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
      {message.writtenByAi ? <AiInfoButton message={message} /> : null}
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
  reacts,
  onOpen,
  marked,
}: {
  message: Message;
  onReply: (message: Message) => void;
  repliesWanted?: boolean;
  folded?: boolean;
  channel: string;
  first: boolean;
  last: boolean;
  quote: { name: string; messages: readonly Message[] } | null;
  reacts: Reacts | null;
  onOpen: (id: string) => void;
  marked: boolean;
}) {
  const { t, format } = useApp();
  const api = useApi();
  const run = useConversationChange();
  const reaction = useReaction(message, reacts);
  const [linking, setLinking] = useState(false);
  const [moving, setMoving] = useState(false);
  const swipe = useSwipeToReply(() => onReply(message));
  const at = new Date(message.at);
  const { own, name: sender } = useSender()({ author: message.author, byAi: message.writtenByAi, aiAgentName: message.aiAgentName ?? null });

  if (message.kind === 'comment' && message.direction === 'internal') {
    return (
      <li className="mt-4 flex justify-center first:mt-0" data-testid="internal-comment">
        <div className="flex max-w-xl flex-col gap-1 rounded-lg border border-border bg-warning-soft px-3 py-2">
          <div className="flex items-center gap-2 text-caption text-text-muted">
            <span className="text-caption-medium">{t('conversations.comment.internal')}</span>
            {sender && !own ? <span>{sender}</span> : null}
            <Mono className="text-mono-meta">{format.dateTime(at)}</Mono>
            {own ? (
              <Button
                size="icon-sm"
                variant="ghost"
                className={TAP}
                aria-label={t('conversations.comment.delete')}
                onClick={() => void run('conversations.comments.delete', { id: message.id }, t('conversations.comment.deleted'), (changed) => placeMessage(api, changed))}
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
  const dialogs = (
    <>
      {linking && message.conversationId ? <LinkToRecordDialog conversationId={message.conversationId} messageId={message.id} onClose={() => setLinking(false)} /> : null}
      {moving ? <MoveMessageDialog message={message} onClose={() => setMoving(false)} /> : null}
    </>
  );
  const actions = message.imported ? null : <MessageActions message={message} onReply={onReply} onLink={() => setLinking(true)} onMove={() => setMoving(true)} wanted={repliesWanted} choices={reaction.choices} />;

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
              <span className="flex min-w-0 flex-1 flex-col">
                <span className="truncate text-body-medium">{message.subject ?? t('conversations.email.noSubject')}</span>
                {message.otherAddress ? (
                  <span className="truncate text-small text-text-secondary" data-testid="message-other-address">
                    {t(outbound ? 'conversations.email.to' : 'conversations.email.from', { address: message.otherAddress })}
                  </span>
                ) : null}
              </span>
            </span>
          ) : null}
          {isCall ? (
            <CallBody message={message} />
          ) : (
            <div className="px-4 py-3">
              <EmailBody messageId={message.id} text={message.body} folded={folded} />
            </div>
          )}
          {message.attachments.length > 0 ? (
            <div className={cn('text-body', email && 'px-4 pb-3')}>
              <MessageFiles files={message.attachments} />
            </div>
          ) : null}
        </div>
        <div className={cn('flex items-center gap-1 text-caption text-text-muted', email && outbound && 'self-end')}>
          {message.channel !== channel ? <span>{t(channelText(message.channel))}</span> : null}
          {sender && !own && !message.writtenByAi ? <span data-testid="message-sender">{sender}</span> : null}
          <time dateTime={message.at}>{format.dateTime(at)}</time>
          {message.writtenByAi ? <AiInfoButton message={message} /> : null}
          <StatusMark message={message} />
          {actions}
        </div>
        {dialogs}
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
  const body = wordsOf(message.body, message);
  return (
    <li className={cn('group/message flex items-end gap-2 rounded-lg outline-none transition-colors duration-500 first:mt-0', first ? 'mt-4' : 'mt-1', outbound && 'flex-row-reverse', marked && 'bg-accent-soft')} tabIndex={-1} data-id={message.id} data-testid="message" data-direction={message.direction}>
      {inbound ? last ? <ContactAvatar contactId={message.contactId} size={30} /> : <span aria-hidden className="w-avatar-30 shrink-0" /> : null}
      <div className={cn('flex min-w-0 flex-col gap-1', outbound ? 'items-end' : 'items-start')}>
        {first && sender && !own && !message.writtenByAi ? (
          <span className="px-1 text-caption text-text-muted" data-testid="message-sender">
            {sender}
          </span>
        ) : null}
        <div ref={reaction.row} className={cn('flex min-w-0 max-w-full items-center gap-1 pointer-coarse:flex-wrap', message.inReplyTo?.kind === 'message' && 'flex-wrap', outbound && 'flex-row-reverse')}>
          <div className={cn('flex min-w-0 max-w-xl flex-col', outbound ? 'items-end' : 'items-start')}>
            <div
              {...(comment ? swipe : reaction.hold)}
              className={cn(
                reaction.choices && 'pointer-coarse:select-none',
                'flex min-w-0 max-w-full flex-col gap-1.5 rounded-lg',
                mediaShare ? 'p-1' : 'px-3 py-2',
                outbound ? (message.writtenByAi ? 'border border-accent-border bg-bubble-ai text-text' : 'bg-bubble-out text-bubble-out-text') : 'bg-bubble-in text-text',
              )}
            >
              {message.inReplyTo?.kind === 'message' ? <AnsweredQuote message={message} about={message.inReplyTo} onOpen={onOpen} /> : null}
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
            <Reactions message={message} outbound={outbound} wish={reaction.wish} takeBack={reaction.takeBack} />
          </div>
          {actions}
        </div>
        <MessageChanges message={message} outbound={outbound} />
        <MessageProblems message={message} />
      </div>
      {dialogs}
    </li>
  );
});

function RepliesUnseen({ message }: { message: Message }) {
  const { t } = useApp();
  const { may, probe } = useMay(['mailboxes.list'], { failedIsNone: true });
  const boxes = useToolQuery('mailboxes.list', mayShow(may, 'mailboxes.list') ? {} : null);
  return (
    <>
      {probe}
      {message.from && boxes.data && !boxes.data.mailboxes.some((m) => m.id === message.mailboxId) ? (
        <li className="mt-1 text-end text-caption text-text-muted" data-testid="replies-unseen">
          {t('conversations.email.repliesUnseen', { address: message.from })}
        </li>
      ) : null}
    </>
  );
}

const ACTIVITY_ICONS = {
  appointment: CalendarClock,
  payment: CreditCard,
  document: FileText,
  task: ListChecks,
  note: NotebookPen,
  review: MessageSquareQuote,
  'review-request': MessageSquareQuote,
  form: ClipboardList,
} as const satisfies Record<string, LucideIcon>;
type ActivityType = keyof typeof ACTIVITY_ICONS;
const ACTIVITY_TYPES = Object.keys(ACTIVITY_ICONS) as ActivityType[];

const ActivityEntry = memo(function ActivityEntry({ type, summary, at, onOpen }: { type: ActivityType; summary: string; at: string; onOpen?: () => void }) {
  const { format } = useApp();
  return (
    <li className="mt-4 flex justify-center first:mt-0" data-testid="thread-activity" data-type={type}>
      <span className="inline-flex max-w-full items-center gap-2 text-small text-text-muted">
        <Icon icon={ACTIVITY_ICONS[type]} size="sm" className="shrink-0 text-text-muted" />
        {onOpen ? (
          <button type="button" className="min-w-0 truncate text-text-accent hover:underline pointer-coarse:min-h-11" onClick={onOpen} data-testid="thread-activity-open">
            {summary}
          </button>
        ) : (
          <span className="min-w-0 truncate">{summary}</span>
        )}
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

function useOpenMessage({ rows, cursor, older }: ReturnType<typeof useThread>, box: RefObject<HTMLElement | null>) {
  const [wanted, setWanted] = useState<string | null>(null);
  const [marked, setMarked] = useState<string | null>(null);
  useEffect(() => {
    if (wanted === null) return;
    const row = box.current?.querySelector<HTMLElement>(`[data-id="${wanted}"]`);
    if (row) {
      row.scrollIntoView({ block: 'center' });
      row.focus({ preventScroll: true });
      setMarked(wanted);
    }
    if (row || cursor === null) setWanted(null);
    else void older().catch(() => setWanted(null));
  }, [wanted, rows, cursor, older, box]);
  useEffect(() => {
    if (marked === null) return;
    const timer = setTimeout(() => setMarked(null), 1500);
    return () => clearTimeout(timer);
  }, [marked]);
  return { open: setWanted, marked };
}

const ignore = () => undefined;

function Day({ at }: { at: string }) {
  const { format } = useApp();
  return (
    <li className="mt-4 flex items-center gap-3 first:mt-0" aria-hidden data-testid="thread-day">
      <span className="h-px flex-1 bg-border" />
      <span className="inline-flex items-center gap-1.5 font-mono text-mono-meta text-text-muted">
        <Icon icon={CalendarDays} size="xs" />
        {format.date(new Date(at))}
      </span>
      <span className="h-px flex-1 bg-border" />
    </li>
  );
}

export function ImportedMessages({ contactId, write }: { contactId: string; write: ReactNode }) {
  const { t, prefs } = useApp();
  const dayOf = (at?: string) => at && dateOf(Date.parse(at), prefs.timeZone);
  const entries = useImported(contactId);
  const box = useRef<HTMLDivElement>(null);
  const older = useOlderOnScroll(entries, box, false);
  if (entries.error) return <ReadNotice title={t('conversations.thread.error')} error={entries.error} />;
  if (!entries.loaded) return <Skeleton className="m-3 h-24" />;
  return (
    <>
      <div className="flex min-h-0 flex-1 flex-col-reverse overflow-y-auto px-3 py-4 md:px-6" ref={box} data-testid="imported-messages">
        <div className="flex flex-col gap-4">
          {entries.cursor === null ? null : older.error ? (
            <Notice tone="danger" title={t('conversations.thread.olderError')} description={older.error.message} action={<Button size="sm" onClick={older.retry}>{t('records.retry')}</Button>} />
          ) : (
            <div ref={older.edge} aria-hidden><Skeleton className="h-16 w-1/2" /></div>
          )}
          <ol className="flex flex-col" aria-label={t('conversations.thread.label')}>
            {entries.rows.map((message, i) => (
              <Fragment key={message.id}>
                {dayOf(message.at) === dayOf(entries.rows[i - 1]?.at) ? null : <Day at={message.at} />}
                <Entry message={message} onReply={ignore} folded channel="" first last quote={null} reacts={null} onOpen={ignore} marked={false} />
              </Fragment>
            ))}
          </ol>
        </div>
      </div>
      <div className="flex shrink-0 justify-center border-t border-border p-3">{write}</div>
    </>
  );
}

const REACT = ['conversations.messages.react'];

export function Thread({ conversation, onReply, markWhenVisible = false, repliesWanted = false, newCount = 0 }: { conversation: Conversation & Partial<Pick<OpenedConversation, 'replies' | 'imported'>>; onReply: (message: Message) => void; repliesWanted?: boolean; newCount?: number; markWhenVisible?: boolean }) {
  const { t, prefs } = useApp();
  const [show, setShow] = useState<ThreadShow>('all');
  const [opened, setOpened] = useState<{ answers?: string | null; document?: string | null }>({});
  const entries = useThread(conversation.id, conversation.imported);
  const activity = useActivity(show === 'messages' ? null : conversation.contactId, ACTIVITY_TYPES);
  const contact = useShownContact(conversation.contactId);
  const photo = photoOf(contact.data);
  const filesKnown = contact.data !== undefined || contact.error !== null;
  const { rows: messages, cursor } = entries;
  const unread = markWhenVisible && conversation.unreadCount > 0 && show !== 'activity' ? conversation.lastMessage?.id : undefined;
  const view = useReadWhenVisible(conversation.id, unread && messages.some((m) => m.id === unread) ? unread : undefined);
  const behind = show === 'all' && activity.cursor !== null && messages[0] !== undefined && (activity.rows[0]?.at ?? '') > messages[0].at;
  const reading = show === 'activity' || behind || (show === 'all' && cursor === null) ? activity : entries;
  const older = useOlderOnScroll(reading, view, behind);
  const { open, marked } = useOpenMessage(entries, view);
  const name = contact.data ? contactKind.name(contact.data) : '';
  const quote = useMemo(() => ({ name, messages }), [name, messages]);
  const attached = new Set(messages.flatMap((m) => m.attachments.flatMap((a) => (a.fileId ? [a.fileId] : []))));
  const lastAtOpen = useRef(conversation.lastMessage?.id);
  const firstNewRef = useRef<string | null | undefined>(newCount > 0 ? undefined : null);
  if (firstNewRef.current === undefined && entries.loaded) {
    const end = lastAtOpen.current ? messages.findIndex((m) => m.id === lastAtOpen.current) : messages.length - 1;
    if (end >= 0) {
      const incoming = messages.slice(0, end + 1).filter((m) => m.direction === 'inbound' && !m.imported);
      if (incoming.length >= newCount || cursor === null) firstNewRef.current = incoming[Math.max(0, incoming.length - newCount)]?.id ?? null;
    }
  }
  const firstNew = firstNewRef.current ?? null;
  const { may, probe } = useMay(REACT);
  const reactsOn = (message: Message): Reacts | null => {
    if (message.imported || message.direction !== 'inbound' || !mayShow(may, 'conversations.messages.react')) return null;
    const there = conversation.replies?.find((r) => r.channelAccountId === message.channelAccountId);
    const last = messages.findLast((m) => m.direction === 'inbound' && m.kind === 'message' && !m.comment && m.channelAccountId === message.channelAccountId);
    return there?.reactions && last?.from === message.from && (there.openUntil === null || Date.parse(there.openUntil) >= Date.now()) ? there.reactions : null;
  };
  const dayOf = (at: string) => dateOf(Date.parse(at), prefs.timeZone);
  const newestEmail = messages.findLast((m) => m.channel === 'email' && m.kind === 'message')?.id ?? null;
  const from = show === 'all' && cursor !== null ? (messages[0]?.at ?? '') : '';
  const items: ThreadItem[] = [
    ...(show === 'activity' ? [] : messages.map((message): ThreadItem => ({ kind: 'message', at: message.at, message }))),
    ...(show === 'messages'
      ? []
      : activity.rows.flatMap((e): ThreadItem[] =>
          e.type in ACTIVITY_ICONS && e.at >= from && !(e.type === 'document' && (!filesKnown || (photo !== null && e.refId === photo) || attached.has(e.refId ?? ''))) ? [{ kind: 'activity', at: e.at, id: e.id, type: e.type as ActivityType, summary: e.summary }] : [],
        )),
  ].sort((a, b) => a.at.localeCompare(b.at));

  return (
    <div className="flex min-h-12 flex-1 flex-col">
      {probe}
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
          {reading.cursor === null ? null : older.error ? (
            <Notice tone="danger" title={t('conversations.thread.olderError')} description={older.error.message} action={<Button size="sm" onClick={older.retry}>{t('records.retry')}</Button>} />
          ) : (
            <div ref={older.edge} aria-hidden data-testid="thread-older"><Skeleton className="h-16 w-1/2" /></div>
          )}
          {show === 'activity' && activity.loaded && items.length === 0 ? <p className="text-center text-small text-text-muted">{t('conversations.thread.noActivity')}</p> : null}
          <ol className="flex flex-col" aria-label={t('conversations.thread.label')}>
            {items.map((item, i) => {
              const day = dayOf(item.at);
              const before = items[i - 1];
              const after = items[i + 1];
              const joins = (other: ThreadItem | undefined) =>
                item.kind === 'message' && other?.kind === 'message' && bubbleOf(item.message) && bubbleOf(other.message) && other.message.direction === item.message.direction && other.message.author?.id === item.message.author?.id && dayOf(other.at) === day;
              const firstNewHere = item.kind === 'message' && item.message.id === firstNew;
              return (
                <Fragment key={item.kind === 'message' ? item.message.id : `activity-${item.id}`}>
                  {before === undefined || dayOf(before.at) !== day ? <Day at={item.at} /> : null}
                  {item.kind === 'activity' ? (
                    <ActivityEntry
                      type={item.type}
                      summary={item.summary}
                      at={item.at}
                      {...(answers(item) ? { onOpen: () => setOpened({ answers: answers(item) }) } : signedDocument(item) ? { onOpen: () => setOpened({ document: signedDocument(item) }) } : {})}
                    />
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
                        reacts={reactsOn(item.message)}
                        onOpen={open}
                        marked={marked === item.message.id}
                        quote={item.message.commentReply === 'public' ? quote : null}
                      />
                      {item.message.id === newestEmail && item.message.direction === 'outbound' && item.message.mailboxId !== null ? <RepliesUnseen message={item.message} /> : null}
                    </>
                  )}
                </Fragment>
              );
            })}
          </ol>
        </div>
      </div>
      <Answering conversationId={conversation.id} />
      <FormAnswers contactId={conversation.contactId} submissionId={opened.answers ?? null} onClose={() => setOpened({})} />
      {opened.document ? (
        <Suspense fallback={null}>
          <DocumentDetail id={opened.document} onClose={() => setOpened({})} />
        </Suspense>
      ) : null}
    </div>
  );
}
