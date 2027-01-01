// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, Card, FieldRow, Icon, Mono, Notice, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Skeleton, Tooltip, cn } from '@mados/ui';
import { Link } from '@tanstack/react-router';
import { ExternalLink, LifeBuoy, UserRound } from 'lucide-react';
import { useApi, useToolQuery } from '../api/api-context.tsx';
import { useAllowed } from '../api/boot.ts';
import { useApp } from '../app-context.tsx';
import { ContactGlance } from '../crm/record-cards.tsx';
import type { MessageKey } from '../i18n/translator.ts';
import { contactKind } from '../records/kinds.ts';
import { useReadsContacts } from '../records/list/linked-fields.ts';
import { contactPanels, contactTabs, useContactMay } from '../records/page/contact-parts.tsx';
import { DetailsColumn, useRecordEditing } from '../records/page/details.tsx';
import { RecordRail, type RailPanel } from '../records/page/rail.tsx';
import { useChange } from '../records/page/side-cards.tsx';
import { ContactAvatar, ContactName } from './contact-name.tsx';
import { CONVERSATION_READS, PRIORITIES, TICKET_STATUSES, type Conversation, type Priority, type Ticket, type TicketStatus } from './types.ts';
import { ReadNotice } from '../settings/access.tsx';
import { ContactProfiles, SocialProfileCard, showsSocialProfile } from './social-profile.tsx';

function TicketCard({ conversation }: { conversation: Conversation }) {
  const { t, format } = useApp();
  const api = useApi();
  const change = useChange();
  const { allowed } = useAllowed(['tickets.get', 'tickets.create', 'tickets.update']);
  const ticket = useToolQuery('tickets.get', conversation.openTicketId && allowed?.has('tickets.get') ? { id: conversation.openTicketId } : null);
  const refresh = () => api.cache.invalidate('tickets.get', ...CONVERSATION_READS);

  const open = () =>
    void change({
      tool: 'tickets.create',
      input: { conversationId: conversation.id },
      done: t('conversations.ticket.opened'),
      after: refresh,
    });

  const update = (input: { status?: TicketStatus; priority?: Priority }, done: string) => {
    const id = conversation.openTicketId;
    if (!id) return;
    void change({ tool: 'tickets.update', input: { id, ...input }, done, after: refresh });
  };

  if (!conversation.openTicketId) {
    if (!allowed?.has('tickets.create')) return null;
    return (
      <div className="flex border-b border-border px-3 py-1.5" data-testid="ticket-card">
        <Button size="sm" variant="ghost" className="w-fit text-text-muted pointer-coarse:h-control" onClick={open} data-testid="ticket-open">
          <Icon icon={LifeBuoy} size="sm" />
          {t('conversations.ticket.open')}
        </Button>
      </div>
    );
  }
  if (!allowed?.has('tickets.get')) return null;
  const row = ticket.data;
  const due = (target: Ticket['sla']['response'], label: MessageKey) =>
    target.dueAt ? (
      <FieldRow label={t(label)}>
        <span className="flex items-center gap-2">
          <Mono className="text-mono-meta text-text">{format.dateTime(new Date(target.dueAt))}</Mono>
          <Badge tone={target.state === 'breached' ? 'danger' : target.state === 'met' ? 'success' : 'neutral'}>{t(`conversations.sla.${target.state}` as MessageKey)}</Badge>
        </span>
      </FieldRow>
    ) : null;

  return (
    <Card title={t('conversations.ticket.title')} data-testid="ticket-card">
      <div className="flex flex-col px-3 py-2">
        {ticket.error ? <ReadNotice title={t('conversations.ticket.error')} error={ticket.error} /> : null}
        {!row ? (
          <Skeleton className="w-3/4" />
        ) : (
          <>
            <FieldRow label={t('conversations.ticket.status')} htmlFor="ticket-status">
              <Select disabled={!allowed.has('tickets.update')} value={row.status} onValueChange={(status) => update({ status: status as TicketStatus }, t('conversations.ticket.statusChanged'))}>
                <SelectTrigger id="ticket-status" data-testid="ticket-status">
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  {TICKET_STATUSES.map((status) => (
                    <SelectItem key={status} value={status}>
                      {t(`conversations.ticket.status.${status}` as MessageKey)}
                    </SelectItem>
                  ))}
                </SelectContent>
              </Select>
            </FieldRow>
            <FieldRow label={t('conversations.ticket.priority')} htmlFor="ticket-priority">
              <Select disabled={!allowed.has('tickets.update')} value={row.priority} onValueChange={(priority) => update({ priority: priority as Priority }, t('conversations.ticket.priorityChanged'))}>
                <SelectTrigger id="ticket-priority" data-testid="ticket-priority">
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  {PRIORITIES.map((priority) => (
                    <SelectItem key={priority} value={priority}>
                      {t(`conversations.ticket.priority.${priority}` as MessageKey)}
                    </SelectItem>
                  ))}
                </SelectContent>
              </Select>
            </FieldRow>
            {due(row.sla.response, 'conversations.sla.response')}
            {due(row.sla.resolution, 'conversations.sla.resolution')}
          </>
        )}
      </div>
    </Card>
  );
}

interface ContactPanelProps {
  conversation: Conversation;
  subAccountId: string;
  className?: string;
}

export function ContactPanel(props: ContactPanelProps) {
  return useReadsContacts() ? <WholeContact {...props} /> : <NamedContact {...props} />;
}

function NamedContact({ conversation, className }: ContactPanelProps) {
  const { t } = useApp();
  return (
    <aside aria-label={t('conversations.contact.label')} data-flat className={cn('min-h-0 flex-col bg-surface', className)} data-testid="contact-panel">
      <div className="flex shrink-0 items-center gap-3 border-b border-border p-4">
        <ContactAvatar contactId={conversation.contactId} size={32} />
        <h2 className="min-w-0 break-words text-heading text-text" data-testid="record-name">
          <ContactName contactId={conversation.contactId} />
        </h2>
      </div>
      <p className="border-b border-border px-4 py-3 text-small text-text-muted">{t('conversations.contact.nameOnly')}</p>
      <TicketCard conversation={conversation} />
    </aside>
  );
}

function WholeContact({ conversation, subAccountId, className }: ContactPanelProps) {
  const { t } = useApp();
  const api = useApi();
  const editing = useRecordEditing(contactKind, conversation.contactId);
  const { may, probe } = useContactMay();
  const row = editing.row;
  const social = showsSocialProfile(conversation);
  const openRecord = (
    <Tooltip label={t('conversations.contact.open')}>
      <Button asChild variant="ghost" size="icon-sm" className="pointer-coarse:size-control" aria-label={t('conversations.contact.open')}>
        <Link to="/s/$subAccountId/contacts/$recordId" params={{ subAccountId, recordId: conversation.contactId }} data-testid="contact-open">
          <Icon icon={ExternalLink} size="sm" />
        </Link>
      </Button>
    </Tooltip>
  );
  const details: RailPanel = {
    id: 'details',
    label: t('conversations.contact.tab.details'),
    icon: UserRound,
    render: () => (
      <DetailsColumn
        editing={editing}
        subAccountId={subAccountId}
        nameAs="h2"
        top={
          <div className="flex h-12 shrink-0 items-center border-b border-border px-4">
            <span className="min-w-0 truncate text-heading text-text">{t(contactKind.words.details)}</span>
          </div>
        }
        nameActions={social ? undefined : openRecord}
        lead={
          social ? (
            <>
              <div className="relative">
                <SocialProfileCard conversation={conversation} className="pe-12" />
                <span className="absolute end-3 top-3">{openRecord}</span>
              </div>
              <ContactProfiles contactId={conversation.contactId} besides={conversation} />
            </>
          ) : undefined
        }
        identity={!social}
        filledFields
        between={
          <>
            {social ? null : <ContactProfiles contactId={conversation.contactId} />}
            <ContactGlance contactId={conversation.contactId} subAccountId={subAccountId} />
            <TicketCard conversation={conversation} />
          </>
        }
        tabs={row ? contactTabs(t, row, subAccountId, may, () => api.cache.invalidate(contactKind.tools.get, ...CONVERSATION_READS)) : []}
        className="min-h-0 flex-1"
        onPeopleChanged={() => api.cache.invalidate(...CONVERSATION_READS)}
      />
    ),
  };
  const panels: RailPanel[] = row
    ? [
        details,
        ...contactPanels(t, row, subAccountId, may).map((panel) => ({
          ...panel,
          render: () => <div className="flex flex-col">{panel.render()}</div>,
        })),
      ]
    : [details];

  return (
    <aside aria-label={t('conversations.contact.label')} data-flat className={cn('min-h-0 flex-col bg-surface', className)} data-testid="contact-panel">
      {probe}
      {editing.record.error && !row ? <Notice tone="danger" className="m-3" title={t('records.page.error', { record: t(contactKind.words.one) })} description={editing.record.error.message} /> : null}
      <RecordRail
        key={conversation.contactId}
        panels={panels}
        initial="details"
        label={t('conversations.contact.tabs')}
        testIdPrefix="contact-tab-"
        className="min-h-0 flex-1"
        railClassName="border-s border-border bg-surface 2xl:w-13"
      />
    </aside>
  );
}
