// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, Card, FieldRow, Icon, Skeleton } from '@mados/ui';
import { Link, useNavigate } from '@tanstack/react-router';
import { MessageSquare, Phone, Plus } from 'lucide-react';
import { useEffect, useMemo, useState } from 'react';
import { InBusinessZone } from '../shared/in-business-zone.tsx';
import { useApi, useToolQuery } from '../api/api-context.tsx';
import { useApp } from '../app-context.tsx';
import { AddOpportunityDialog } from '../opportunities/add-dialog.tsx';
import { StatusBadge, usePipelines } from '../opportunities/shared.tsx';
import { contactKind, opportunityKind } from '../records/kinds.ts';
import { useChange } from '../records/page/side-cards.tsx';
import type { Filter, RecordKindConfig, RecordRow } from '../records/types.ts';
import { useDial } from '../messaging/phone/dial.ts';
import { mayShow, useMay } from '../shared/may.tsx';
import { RecordPicker } from '../shared/record-picker.tsx';
import { MoneyValue } from '../records/values.tsx';
import { TaskTable } from '../tasks/task-table.tsx';
import { usePagedList } from '../shared/pages.tsx';
import { useVisitTime } from '../shared/visit-time.ts';

interface OpportunitiesProps {
  filter: Filter;
  subAccountId: string;
  contact?: { id: string; name: string };
  companyId?: string;
}

export const OpportunitiesCard = (props: OpportunitiesProps) => (
  <InBusinessZone>
    <Opportunities {...props} />
  </InBusinessZone>
);

function Opportunities({ filter, subAccountId, contact, companyId }: OpportunitiesProps) {
  const { t } = useApp();
  const pipelines = usePipelines();
  const page = usePagedList('opportunities.list', { filter, sort: [{ field: 'createdAt', direction: 'desc' }], limit: 20 });
  const [adding, setAdding] = useState(false);
  const stages = new Map((pipelines.data?.pipelines ?? []).flatMap((p) => p.stages.map((s) => [s.id, s.name] as const)));
  const first = pipelines.data?.pipelines[0];
  const { may, probe } = useMay(['opportunities.create', 'opportunities.update'], { failedIsNone: true });
  const canAdd = mayShow(may, 'opportunities.create');
  const kind = useMemo(() => opportunityKind(pipelines.data?.pipelines ?? []), [pipelines.data]);
  return (
    <Card
      title={t('records.opportunity.many')}
      data-testid="opportunities-card"
      actions={
        first && canAdd ? (
          <Button variant="ghost" size="icon-sm" aria-label={t('crm.cards.addOpportunity')} onClick={() => setAdding(true)}>
            <Icon icon={Plus} size="sm" />
          </Button>
        ) : undefined
      }
    >
      {page.loading ? (
        <div className="p-3">
          <Skeleton className="w-1/2" />
        </div>
      ) : page.data?.opportunities.length ? (
        <ul className="flex flex-col p-1">
          {page.data.opportunities.map((o) => (
            <li key={o.id} className="flex flex-col gap-0.5 rounded-sm px-2 py-1.5 hover:bg-hover" data-testid="record-opportunity">
              <span className="flex items-center justify-between gap-2">
                <Link to="/s/$subAccountId/opportunities/$recordId" params={{ subAccountId, recordId: o.id }} className="truncate text-body-medium text-text hover:underline">
                  {o.name}
                </Link>
                {o.status === 'open' ? <Badge>{stages.get(o.stageId) ?? ''}</Badge> : <StatusBadge status={o.status} />}
              </span>
              {o.value ? <MoneyValue value={o.value} className="text-small text-text-secondary" /> : null}
            </li>
          ))}
        </ul>
      ) : (
        <p className="p-3 text-small text-text-muted">{page.error ? page.error.message : t('crm.cards.noOpportunities')}</p>
      )}
      {page.pager}
      {probe}
      {contact && first && may !== undefined && mayShow(may, 'opportunities.update') ? <LinkOpportunity contact={contact} kind={kind} /> : null}
      {first && canAdd ? <AddOpportunityDialog pipeline={first} choosePipeline subAccountId={subAccountId} open={adding} onClose={() => setAdding(false)} {...(contact ? { contact } : {})} {...(companyId ? { companyId } : {})} /> : null}
    </Card>
  );
}

function LinkOpportunity({ contact, kind }: { contact: { id: string; name: string }; kind: RecordKindConfig }) {
  const { t } = useApp();
  const api = useApi();
  const change = useChange();
  const [picked, setPicked] = useState<string | null>(null);
  const link = (id: string | null, row: RecordRow | null) => {
    if (!id || !row) return;
    setPicked(id);
    void change({
      tool: 'opportunities.update',
      input: { id, version: row.version, contactId: contact.id },
      done: t('crm.cards.opportunityLinked', { name: contact.name || t('records.unnamed') }),
      after: () => {
        setPicked(null);
        api.cache.invalidate('opportunities.list', 'opportunities.get');
      },
    });
  };
  return (
    <div className="border-t border-border p-2" data-testid="link-opportunity">
      <RecordPicker kind={kind} value={picked} onChange={link} label={t('crm.cards.linkOpportunity')} />
    </div>
  );
}

interface RecordTasksProps {
  recordId: string;
  subAccountId: string;
}

export const RecordTasksCard = (props: RecordTasksProps) => (
  <InBusinessZone>
    <RecordTasks {...props} />
  </InBusinessZone>
);

function RecordTasks({ recordId, subAccountId }: RecordTasksProps) {
  const { t } = useApp();
  const api = useApi();
  return (
    <TaskTable
      title={t('records.task.many')}
      subAccountId={subAccountId}
      filter={{ field: 'recordIds', op: 'is', value: recordId }}
      adds={{ recordIds: [recordId], assigneeIds: [api.session.userId] }}
      addLabel={t('crm.cards.addTask')}
      testId="record-tasks"
    />
  );
}

export function MessageButton({ contactId, subAccountId }: { contactId: string; subAccountId: string }) {
  const { t } = useApp();
  const api = useApi();
  const navigate = useNavigate();
  const { may, probe } = useMay(['conversations.list', 'conversations.send', 'calls.start'], { failedIsNone: true });
  const dial = useDial();
  const [busy, setBusy] = useState(false);
  const open = async () => {
    setBusy(true);
    try {
      const found = await api.call('conversations.list', { filter: { contactId }, limit: 1 });
      const conversation = found.conversations[0];
      if (conversation) void navigate({ to: '/s/$subAccountId/conversations/$conversationId', params: { subAccountId, conversationId: conversation.id } });
      else void navigate({ to: '/s/$subAccountId/conversations', params: { subAccountId }, search: { to: contactId } });
    } finally {
      setBusy(false);
    }
  };
  return (
    <>
      {probe}
      {mayShow(may, 'conversations.list') && mayShow(may, 'conversations.send') ? (
        <Button variant="secondary" disabled={busy} onClick={() => void open()} data-testid="contact-message">
          <Icon icon={MessageSquare} size="sm" />
          {t('crm.cards.message')}
        </Button>
      ) : null}
      {mayShow(may, 'calls.start') ? (
        <Button variant="secondary" className="@5xl:hidden" onClick={() => dial({ contactId })} data-testid="contact-call">
          <Icon icon={Phone} size="sm" />
          {t('conversations.callContact')}
        </Button>
      ) : null}
    </>
  );
}

export function ContactGlance({ contactId, subAccountId }: { contactId: string; subAccountId: string }) {
  const { may, probe } = useMay(GLANCE_READS);
  const bookings = may !== undefined && mayShow(may, 'calendars.bookings.list');
  const deals = may !== undefined && mayShow(may, 'opportunities.list');
  return (
    <>
      {probe}
      {bookings || deals ? (
        <div className="flex flex-col border-b border-border px-4 py-2 empty:hidden" data-testid="contact-glance">
          {bookings ? <NextAppointment contactId={contactId} subAccountId={subAccountId} /> : null}
          {deals ? <OpenDeal contactId={contactId} subAccountId={subAccountId} /> : null}
        </div>
      ) : null}
    </>
  );
}

const GLANCE_READS = ['calendars.bookings.list', 'opportunities.list'] as const;

type Occurrence = { start: string | null; end: string | null; state: string };

export const upcomingOf = (contactId: string) => ({ contactId, onOpportunities: true, filter: 'upcoming', limit: 50 }) as const;

function NextAppointment({ contactId, subAccountId }: { contactId: string; subAccountId: string }) {
  const { t, format } = useApp();
  const api = useApi();
  const list = useToolQuery('calendars.bookings.list', upcomingOf(contactId));
  const visitTime = useVisitTime();
  const [occurrences, setOccurrences] = useState<{ of: unknown; byId: Map<string, Occurrence[]> } | null>(null);
  const data = list.data;
  useEffect(() => {
    if (!data) return;
    let live = true;
    const ids = data.bookings.filter((b) => b.series !== null).map((b) => b.id);
    void Promise.all(ids.map((id) => api.call('calendars.bookings.get', { id }).then((b): [string, Occurrence[]] => [id, b.occurrences], (): [string, Occurrence[]] => [id, []]))).then((pairs) => {
      if (live) setOccurrences({ of: data, byId: new Map(pairs) });
    });
    return () => {
      live = false;
    };
  }, [api, data]);
  if (!data || occurrences?.of !== data) return null;
  const now = Date.now();
  const who = new Map(data.bookings.filter((b) => b.contactId !== contactId).map((b) => [b.id, b.contact ? contactKind.name(b.contact) : '']));
  const starts: { id: string; start: string; series: boolean }[] = data.bookings.filter((b) => b.series === null).map((b) => ({ id: b.id, start: b.start, series: false }));
  for (const [id, list] of occurrences.byId) {
    const coming = list.filter((o) => o.state !== 'cancelled' && o.start !== null && o.end !== null && Date.parse(o.end) > now).sort((a, b) => Date.parse(a.start ?? '') - Date.parse(b.start ?? ''))[0];
    if (coming?.start) starts.push({ id, start: coming.start, series: true });
  }
  const next = starts.sort((a, b) => Date.parse(a.start) - Date.parse(b.start))[0];
  return (
    <FieldRow label={t('crm.glance.nextAppointment')} data-testid="glance-appointment">
      <span className="flex min-h-control min-w-0 flex-col justify-center">
        {next ? (
          <>
            <Link to="/s/$subAccountId/calendars/list" params={{ subAccountId }} search={next.series ? { booking: next.id, at: next.start } : { booking: next.id }} className="text-body text-text hover:underline" data-testid="glance-appointment-link">
              {visitTime(data.bookings.find((b) => b.id === next.id)?.calendarId, next.start)?.dated ?? format.dateTime(new Date(next.start))}
            </Link>
            {who.get(next.id) ? <span className="truncate text-small text-text-secondary">{who.get(next.id)}</span> : null}
          </>
        ) : (
          <span className="text-body text-text-muted">{t('crm.glance.none')}</span>
        )}
      </span>
    </FieldRow>
  );
}

function OpenDeal({ contactId, subAccountId }: { contactId: string; subAccountId: string }) {
  const { t, format } = useApp();
  const filter: Filter = {
    all: [
      { field: 'linked.contact', op: 'is', value: contactId },
      { field: 'status', op: 'is', value: 'open' },
    ],
  };
  const page = useToolQuery('opportunities.list', { filter, sort: [{ field: 'createdAt', direction: 'desc' }], limit: 1, count: true });
  const deal = page.data?.opportunities[0];
  const pipelines = useToolQuery('pipelines.list', deal ? {} : null);
  if (!page.data || (deal && pipelines.loading)) return null;
  const stage = deal ? (pipelines.data?.pipelines.flatMap((p) => p.stages).find((s) => s.id === deal.stageId)?.name ?? '') : '';
  const more = page.data.count - 1;
  return (
    <FieldRow label={t('crm.glance.openDeal')} data-testid="glance-deal">
      <span className="flex min-h-control min-w-0 flex-col justify-center">
        {deal ? (
          <>
            <Link to="/s/$subAccountId/opportunities/$recordId" params={{ subAccountId, recordId: deal.id }} className="truncate text-body text-text hover:underline" data-testid="glance-deal-link">
              {deal.name}
            </Link>
            <span className="text-small text-text-secondary">
              {[stage, deal.value ? format.micros(deal.value.amountMicros, deal.value.currency) : ''].filter(Boolean).join(' · ')}
              {more > 0 ? ` · ${t('crm.glance.more', { count: format.number(more) })}` : ''}
            </span>
          </>
        ) : (
          <span className="text-body text-text-muted">{t('crm.glance.none')}</span>
        )}
      </span>
    </FieldRow>
  );
}
