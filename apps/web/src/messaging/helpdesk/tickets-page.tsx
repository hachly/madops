// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import {
  Badge,
  Button,
  EmptyState,
  Icon,
  Input,
  Mono,
  Notice,
  PageHeader,
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
  Skeleton,
  Table,
  TableBody,
  TableCell,
  TableHead,
  TableHeader,
  TableRow,
} from '@mados/ui';
import { Link, useNavigate, useParams } from '@tanstack/react-router';
import { ArrowLeft, LifeBuoy, SearchX } from 'lucide-react';
import { useCallback, useEffect, useState } from 'react';
import { useApi, useOptionalApi, useToolQuery } from '../../api/api-context.tsx';
import { useApp } from '../../app-context.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { ModulePage } from '../../pages/module-page.tsx';
import { useChange } from '../../records/page/side-cards.tsx';
import { PersonName, PersonPicker } from '../../shared/people.tsx';
import { Composer } from '../../conversations/composer.tsx';
import { ContactPanel } from '../../conversations/contact-panel.tsx';
import { ContactLabel } from '../../conversations/contact-name.tsx';
import { useContactPage } from '../../shared/contact-page.ts';
import { Thread } from '../../conversations/thread.tsx';
import { CONVERSATION_READS, GONE, PRIORITIES, TICKET_STATUSES, type Message, type Priority, type SlaState, type Ticket, type TicketStatus } from '../../conversations/types.ts';
import { usePagedList } from '../../shared/pages.tsx';
import { TicketLinear } from './ticket-linear.tsx';

type StatusView = 'active' | TicketStatus | 'all';
type AssigneeView = 'all' | 'me' | 'nobody';
type Sort = 'newest' | 'oldest' | 'next-due';

const PRIORITY_TONE: Record<Priority, 'neutral' | 'accent' | 'warning' | 'danger'> = { low: 'neutral', normal: 'accent', high: 'warning', urgent: 'danger' };
const SLA_TONE: Record<SlaState, 'neutral' | 'success' | 'danger' | 'warning'> = { none: 'neutral', running: 'warning', paused: 'neutral', met: 'success', breached: 'danger' };

function nextDue(ticket: Ticket): { dueAt: string; state: SlaState } | null {
  const targets = [ticket.sla.response, ticket.sla.resolution].filter((s) => s.dueAt !== null && (s.state === 'running' || s.state === 'breached'));
  targets.sort((a, b) => (a.dueAt ?? '').localeCompare(b.dueAt ?? ''));
  const first = targets[0];
  return first?.dueAt ? { dueAt: first.dueAt, state: first.state } : null;
}

export function StatusBadge({ status }: { status: TicketStatus }) {
  const { t } = useApp();
  return <Badge tone={status === 'open' ? 'accent' : status === 'waiting' ? 'warning' : 'neutral'}>{t(`conversations.ticket.status.${status}` as MessageKey)}</Badge>;
}

export function PriorityBadge({ priority }: { priority: Priority }) {
  const { t } = useApp();
  return <Badge tone={PRIORITY_TONE[priority]}>{t(`conversations.ticket.priority.${priority}` as MessageKey)}</Badge>;
}

function Queue({ subAccountId }: { subAccountId: string }) {
  const { t, format } = useApp();
  const navigate = useNavigate();
  const [status, setStatus] = useState<StatusView>('active');
  const [priority, setPriority] = useState<Priority | 'any'>('any');
  const [assignee, setAssignee] = useState<AssigneeView>('all');
  const [sort, setSort] = useState<Sort>('newest');
  const filter = {
    ...(status === 'all' ? { status: [...TICKET_STATUSES] } : status === 'active' ? {} : { status: [status] }),
    ...(priority === 'any' ? {} : { priority: [priority] }),
    ...(assignee === 'all' ? {} : { assignee }),
  };
  const list = usePagedList('tickets.list', { filter, sort, limit: 100 });
  const tickets = list.data?.tickets ?? [];
  const contacts = useContactPage(tickets.map(ticket => ticket.contactId));
  const open = (ticket: Ticket) => void navigate({ to: '/s/$subAccountId/conversations/tickets/$ticketId', params: { subAccountId, ticketId: ticket.id } });

  return (
    <div className="flex h-full min-h-0 flex-col" data-testid="tickets-page">
      <div className="flex min-h-0 flex-1 flex-col gap-4 overflow-y-auto p-4 md:p-6">
        <PageHeader className="p-0 md:px-0" title={t('helpdesk.tickets.title')} />
        <div className="flex flex-wrap items-center gap-2" role="group" aria-label={t('helpdesk.tickets.filters')}>
          <Select value={status} onValueChange={(v) => setStatus(v as StatusView)}>
            <SelectTrigger aria-label={t('conversations.ticket.status')} className="w-48" data-testid="tickets-status">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              <SelectItem value="active">{t('helpdesk.tickets.active')}</SelectItem>
              {TICKET_STATUSES.map((s) => (
                <SelectItem key={s} value={s}>
                  {t(`conversations.ticket.status.${s}` as MessageKey)}
                </SelectItem>
              ))}
              <SelectItem value="all">{t('helpdesk.tickets.allStatuses')}</SelectItem>
            </SelectContent>
          </Select>
          <Select value={priority} onValueChange={(v) => setPriority(v as Priority | 'any')}>
            <SelectTrigger aria-label={t('conversations.ticket.priority')} className="w-40" data-testid="tickets-priority">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              <SelectItem value="any">{t('helpdesk.tickets.anyPriority')}</SelectItem>
              {PRIORITIES.map((p) => (
                <SelectItem key={p} value={p}>
                  {t(`conversations.ticket.priority.${p}` as MessageKey)}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
          <Select value={assignee} onValueChange={(v) => setAssignee(v as AssigneeView)}>
            <SelectTrigger aria-label={t('helpdesk.tickets.assignee')} className="w-40" data-testid="tickets-assignee">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              <SelectItem value="all">{t('conversations.scope.all')}</SelectItem>
              <SelectItem value="me">{t('conversations.scope.mine')}</SelectItem>
              <SelectItem value="nobody">{t('conversations.scope.unassigned')}</SelectItem>
            </SelectContent>
          </Select>
          <Select value={sort} onValueChange={(v) => setSort(v as Sort)}>
            <SelectTrigger aria-label={t('helpdesk.tickets.sort')} className="w-44" data-testid="tickets-sort">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              <SelectItem value="newest">{t('helpdesk.tickets.sort.newest')}</SelectItem>
              <SelectItem value="oldest">{t('helpdesk.tickets.sort.oldest')}</SelectItem>
              <SelectItem value="next-due">{t('helpdesk.tickets.sort.nextDue')}</SelectItem>
            </SelectContent>
          </Select>
          {list.data ? <Mono className="ms-auto text-mono-meta text-text-muted">{t('helpdesk.tickets.count', { count: format.number(list.data.count) })}</Mono> : null}
        </div>
        {list.error ? (
          <Notice
            tone="danger"
            title={t('helpdesk.tickets.error')}
            description={list.error.message}
            action={
              <Button size="sm" onClick={() => void list.refresh()}>
                {t('records.retry')}
              </Button>
            }
          />
        ) : list.loading ? (
          <div className="flex flex-col gap-2">
            {Array.from({ length: 5 }, (_, i) => (
              <Skeleton key={i} className="w-full" />
            ))}
          </div>
        ) : tickets.length === 0 ? (
          <EmptyState icon={LifeBuoy} title={t('helpdesk.tickets.empty')} />
        ) : (
          <Table phone={[1, 3]} aria-label={t('helpdesk.tickets.title')}>
            <TableHeader>
              <TableRow>
                <TableHead>{t('helpdesk.tickets.subject')}</TableHead>
                <TableHead>{t('conversations.contact.label')}</TableHead>
                <TableHead>{t('conversations.ticket.status')}</TableHead>
                <TableHead>{t('conversations.ticket.priority')}</TableHead>
                <TableHead>{t('helpdesk.tickets.assignee')}</TableHead>
                <TableHead>{t('helpdesk.tickets.due')}</TableHead>
                <TableHead>{t('helpdesk.tickets.opened')}</TableHead>
              </TableRow>
            </TableHeader>
            <TableBody>
              {tickets.map((ticket) => {
                const due = nextDue(ticket);
                return (
                  <TableRow
                    key={ticket.id}
                    tabIndex={0}
                    className="cursor-pointer"
                    onClick={() => open(ticket)}
                    onKeyDown={(e) => {
                      if (e.key === 'Enter') open(ticket);
                    }}
                    data-testid="ticket-row"
                  >
                    <TableCell>
                      <Link
                        to="/s/$subAccountId/conversations/tickets/$ticketId"
                        params={{ subAccountId, ticketId: ticket.id }}
                        className="text-body-medium text-text hover:underline"
                        onClick={(e) => e.stopPropagation()}
                      >
                        {ticket.subject || t('helpdesk.ticket.noSubject')}
                      </Link>
                    </TableCell>
                    <TableCell>
                      <ContactLabel row={contacts.rows.get(ticket.contactId)} loading={contacts.loading} className="text-text-secondary" />
                    </TableCell>
                    <TableCell>
                      <StatusBadge status={ticket.status} />
                    </TableCell>
                    <TableCell>
                      <PriorityBadge priority={ticket.priority} />
                    </TableCell>
                    <TableCell>{ticket.assigneeId ? <PersonName userId={ticket.assigneeId} /> : <span className="text-text-muted">{t('conversations.assignee.nobody')}</span>}</TableCell>
                    <TableCell>
                      {due ? (
                        <span className="flex items-center gap-2">
                          <Mono className="text-mono-meta">{format.dateTime(new Date(due.dueAt))}</Mono>
                          <Badge tone={SLA_TONE[due.state]}>{t(`conversations.sla.${due.state}` as MessageKey)}</Badge>
                        </span>
                      ) : null}
                    </TableCell>
                    <TableCell>
                      <Mono className="text-mono-meta text-text-secondary">{format.dateTime(new Date(ticket.createdAt))}</Mono>
                    </TableCell>
                  </TableRow>
                );
              })}
            </TableBody>
          </Table>
        )}
        {list.pager}
      </div>
    </div>
  );
}

function SlaLine({ word, target }: { word: MessageKey; target: Ticket['sla']['response'] }) {
  const { t, format } = useApp();
  if (target.state === 'none') return null;
  return (
    <span className="flex items-center gap-2 text-small text-text-muted">
      {t(word)}
      <Badge tone={SLA_TONE[target.state]}>{t(`conversations.sla.${target.state}` as MessageKey)}</Badge>
      {target.dueAt && target.state !== 'met' ? <Mono className="text-mono-meta">{format.dateTime(new Date(target.dueAt))}</Mono> : null}
    </span>
  );
}

function TicketHeader({ ticket, onChanged }: { ticket: Ticket; onChanged: () => void }) {
  const { t, format } = useApp();
  const change = useChange();
  const [subject, setSubject] = useState(ticket.subject);
  useEffect(() => setSubject(ticket.subject), [ticket.subject]);
  const update = (input: Partial<Pick<Ticket, 'status' | 'priority' | 'assigneeId' | 'subject'>>, done: MessageKey) =>
    void change({ tool: 'tickets.update', input: { id: ticket.id, ...input }, done: t(done), after: onChanged });
  return (
    <section className="flex flex-col gap-3 border-b border-border bg-surface px-4 py-3" aria-label={t('conversations.ticket.title')} data-testid="ticket-header">
      <div className="flex items-center gap-2">
        <Input
          aria-label={t('helpdesk.tickets.subject')}
          className="text-title-sm"
          value={subject}
          onChange={(e) => setSubject(e.target.value)}
          onBlur={() => {
            if (subject.trim() && subject !== ticket.subject) update({ subject: subject.trim() }, 'helpdesk.ticket.subjectChanged');
          }}
          onKeyDown={(e) => {
            if (e.key === 'Enter') e.currentTarget.blur();
          }}
          data-testid="ticket-subject"
        />
        <Mono className="shrink-0 text-mono-meta text-text-muted">{t('helpdesk.ticket.openedAt', { time: format.dateTime(new Date(ticket.createdAt)) })}</Mono>
      </div>
      <div className="flex flex-wrap items-end gap-3">
        <label className="flex w-44 flex-col gap-1 text-small text-text-muted">
          {t('conversations.ticket.status')}
          <Select value={ticket.status} onValueChange={(status) => update({ status: status as TicketStatus }, 'conversations.ticket.statusChanged')}>
            <SelectTrigger aria-label={t('conversations.ticket.status')} data-testid="ticket-page-status">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              {TICKET_STATUSES.map((s) => (
                <SelectItem key={s} value={s}>
                  {t(`conversations.ticket.status.${s}` as MessageKey)}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        </label>
        <label className="flex w-32 flex-col gap-1 text-small text-text-muted">
          {t('conversations.ticket.priority')}
          <Select value={ticket.priority} onValueChange={(priority) => update({ priority: priority as Priority }, 'conversations.ticket.priorityChanged')}>
            <SelectTrigger aria-label={t('conversations.ticket.priority')} data-testid="ticket-page-priority">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              {PRIORITIES.map((p) => (
                <SelectItem key={p} value={p}>
                  {t(`conversations.ticket.priority.${p}` as MessageKey)}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        </label>
        <div className="flex w-52 flex-col gap-1 text-small text-text-muted">
          {t('helpdesk.tickets.assignee')}
          <PersonPicker label={t('helpdesk.tickets.assignee')} value={ticket.assigneeId} clearable onChange={(assigneeId) => update({ assigneeId }, 'helpdesk.ticket.assigned')} />
        </div>
        <TicketLinear ticket={ticket} />
        {ticket.sla.response.state === 'none' && ticket.sla.resolution.state === 'none' ? null : (
          <div className="flex flex-col gap-1">
            <SlaLine word="conversations.sla.response" target={ticket.sla.response} />
            <SlaLine word="conversations.sla.resolution" target={ticket.sla.resolution} />
          </div>
        )}
      </div>
    </section>
  );
}

function TicketView({ subAccountId, ticketId }: { subAccountId: string; ticketId: string }) {
  const { t } = useApp();
  const api = useApi();
  const ticket = useToolQuery('tickets.get', { id: ticketId });
  const conversation = useToolQuery('conversations.get', ticket.data ? { id: ticket.data.conversationId } : null);
  const [replyTo, setReplyTo] = useState<Message | null>(null);
  const [repliesWanted, setRepliesWanted] = useState(false);
  const done = useCallback(() => setReplyTo(null), []);
  const refresh = () => api.cache.invalidate('tickets.get', ...CONVERSATION_READS);

  const failed = ticket.error ?? conversation.error;
  const error = failed && (!ticket.data || !conversation.data || GONE.has(failed.code)) ? failed : null;
  return (
    <div className="flex h-full min-h-0 flex-col" data-testid="ticket-page">
      <div className="flex items-center gap-2 border-b border-border px-4 py-2">
        <Button asChild size="sm" variant="ghost">
          <Link to="/s/$subAccountId/conversations/tickets" params={{ subAccountId }} data-testid="ticket-back">
            <Icon icon={ArrowLeft} size="sm" className="rtl:-scale-x-100" />
            {t('helpdesk.ticket.back')}
          </Link>
        </Button>
      </div>
      {error ? (
        <div className="flex flex-1 items-center justify-center">
          <EmptyState icon={SearchX} title={error.code === 'not_found' ? t('helpdesk.ticket.notFound') : t('conversations.ticket.error')} description={error.code === 'not_found' ? undefined : error.message} />
        </div>
      ) : !ticket.data || !conversation.data ? (
        <div className="flex flex-col gap-3 p-6" aria-busy>
          <Skeleton className="w-1/2" />
          <Skeleton className="w-3/4" />
        </div>
      ) : (
        <div className="flex min-h-0 flex-1">
          <section className="flex min-w-0 flex-1 flex-col bg-bg" aria-label={t('conversations.thread.label')}>
            <TicketHeader ticket={ticket.data} onChanged={refresh} />
            <Thread conversation={conversation.data} onReply={setReplyTo} repliesWanted={repliesWanted} />
            <Composer key={conversation.data.id} conversation={conversation.data} replyTo={replyTo} onReplyDone={done} onRepliesWanted={setRepliesWanted} />
          </section>
          <ContactPanel conversation={conversation.data} subAccountId={subAccountId} className="hidden w-80 shrink-0 border-s border-border xl:flex" />
        </div>
      )}
    </div>
  );
}

export function TicketsScreen() {
  const { subAccountId } = useParams({ from: '/s/$subAccountId/conversations/tickets' });
  const api = useOptionalApi();
  if (!api) return <ModulePage module="conversations" />;
  return <Queue key={subAccountId} subAccountId={subAccountId} />;
}

export function TicketScreen() {
  const { subAccountId, ticketId } = useParams({ from: '/s/$subAccountId/conversations/tickets/$ticketId' });
  const api = useOptionalApi();
  if (!api) return <ModulePage module="conversations" />;
  return <TicketView key={ticketId} subAccountId={subAccountId} ticketId={ticketId} />;
}
