// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, Card, Combobox, Icon, Mono, Notice, Skeleton, cn } from '@mados/ui';
import { Link } from '@tanstack/react-router';
import { CalendarDays, CreditCard, FileText, History, Link2, ListChecks, NotebookPen, Plus, Target, Workflow, X } from 'lucide-react';
import { Suspense, lazy, useMemo, useState } from 'react';
import { useApi, useToolQuery } from '../../api/api-context.tsx';
import { useApp } from '../../app-context.tsx';
import { recordSideParts } from '../../areas/index.ts';
import { DndCard } from '../../crm/contact-privacy.tsx';
import { OpportunitiesCard, RecordTasksCard } from '../../crm/record-cards.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { useMay, mayShow } from '../../shared/may.tsx';
import { contactKind } from '../kinds.ts';
import type { RecordRow } from '../types.ts';
import { ConversationLinksCard } from './conversation-links.tsx';
import type { DetailTab } from './details.tsx';
import { RelatedCard } from './links.tsx';
import type { RailPanel } from './rail.tsx';
import { FilesCard } from './files-card.tsx';
import { useChange } from './side-cards.tsx';
import { Timeline } from './timeline.tsx';

const ContactPaymentActions = lazy(() => import('../../money/payments/contact-payments.tsx').then((m) => ({ default: m.ContactPaymentActions })));

const BookDialog = lazy(() => import('../../automation/calendars/book-dialog.tsx').then((m) => ({ default: m.BookDialog })));

function ContactAppointments({ contactId, subAccountId }: { contactId: string; subAccountId: string }) {
  const [booking, setBooking] = useState(false);
  return (
    <>
      <AppointmentsCard contactId={contactId} subAccountId={subAccountId} onBook={() => setBooking(true)} />
      {booking ? (
        <Suspense fallback={null}>
          <BookDialog open contactId={contactId} onClose={() => setBooking(false)} />
        </Suspense>
      ) : null}
    </>
  );
}

const CONTACT_TOOLS = ['conversations.list', 'opportunities.list', 'tasks.list', 'records.notes.get', 'records.notes.create', 'payments.invoices.create', 'payments.estimates.create', 'payments.cards.charge', 'payments.cards.list', 'payments.cards.remove', 'payments.card-links.create', 'payments.subscriptions.create', 'calendars.bookings.list', 'payments.invoices.list', 'payments.transactions.list', 'payments.subscriptions.list', 'workflows.enrollments.list', 'memberships.members.list'] as const;

export function AppointmentsCard({ contactId, subAccountId, opportunityId, onBook }: { contactId: string; subAccountId: string; opportunityId?: string; onBook?: () => void }) {
  const { t, format } = useApp();
  const [past, setPast] = useState(false);
  const { may, probe } = useMay(['calendars.bookings.create'], { failedIsNone: true });
  const bookings = useToolQuery('calendars.bookings.list', { contactId, filter: past ? 'all' : 'upcoming', limit: 50 });
  const calendars = useToolQuery('calendars.list', {});
  const now = Date.now();
  const ours = (b: { opportunityId?: string | null }) => opportunityId !== undefined && b.opportunityId === opportunityId;
  const list = (bookings.data?.bookings ?? [])
    .filter((b) => (past ? Date.parse(b.start) < now : true))
    .sort((a, b) => Number(ours(b)) - Number(ours(a)) || (past ? Date.parse(b.start) - Date.parse(a.start) : Date.parse(a.start) - Date.parse(b.start)));
  const nameOf = (id: string) => calendars.data?.calendars.find((c) => c.id === id)?.name ?? '';
  return (
    <Card
      title={t('records.rail.appointments')}
      data-testid="appointments-card"
      actions={mayShow(may, 'calendars.bookings.create') ? (
        onBook ? (
          <Button variant="ghost" size="sm" onClick={onBook}>
            <Icon icon={Plus} size="sm" />
            {t('records.appointments.book')}
          </Button>
        ) : (
          <Button asChild variant="ghost" size="sm">
            <Link to="/s/$subAccountId/calendars" params={{ subAccountId }}>
              <Icon icon={Plus} size="sm" />
              {t('records.appointments.book')}
            </Link>
          </Button>
        )
      ) : null}
    >
      {probe}
      <div className="flex flex-col gap-2 p-3">
        <div role="group" aria-label={t('records.rail.appointments')} className="grid grid-cols-2 gap-0.5 rounded-md bg-chip p-0.5">
          {[false, true].map((value) => (
            <button
              key={String(value)}
              type="button"
              aria-pressed={past === value}
              onClick={() => setPast(value)}
              className={cn('h-control-sm rounded-sm text-small-medium text-text-secondary', past === value && 'bg-surface text-text shadow-xs')}
            >
              {value ? t('records.appointments.past') : t('records.appointments.upcoming')}
            </button>
          ))}
        </div>
        {bookings.error ? <Notice tone="danger" title={bookings.error.message} /> : null}
        {bookings.loading ? (
          <Skeleton className="w-2/3" />
        ) : list.length === 0 ? (
          <p className="py-4 text-center text-small text-text-muted">{past ? t('records.appointments.nonePast') : t('records.appointments.none')}</p>
        ) : (
          <ul className="flex flex-col gap-2">
            {list.map((b) => (
              <li key={b.id} className="flex flex-col gap-0.5 rounded-md border border-border px-3 py-2" data-testid="contact-appointment">
                <span className="flex items-center justify-between gap-2">
                  <span className="truncate text-body-medium text-text">{nameOf(b.calendarId) || t('records.rail.appointments')}</span>
                  {b.status === 'cancelled' ? <Badge tone="danger">{t('records.appointments.cancelled')}</Badge> : ours(b) ? <Badge tone="accent">{t('records.appointments.thisDeal')}</Badge> : null}
                </span>
                <Mono className="text-small text-text-secondary">{format.dateTime(new Date(b.start))}</Mono>
              </li>
            ))}
          </ul>
        )}
      </div>
    </Card>
  );
}

const INVOICE_TONE: Partial<Record<string, 'success' | 'danger' | 'warning' | 'neutral' | 'accent'>> = { paid: 'success', overdue: 'danger', 'partly-paid': 'warning', sent: 'accent' };

const TRANSACTION_TONE: Partial<Record<string, 'success' | 'danger' | 'warning' | 'neutral'>> = { succeeded: 'success', failed: 'danger', pending: 'warning', processing: 'warning' };
const SUBSCRIPTION_TONE: Partial<Record<string, 'success' | 'danger' | 'warning' | 'neutral'>> = { active: 'success', 'past-due': 'danger', paused: 'warning', cancelled: 'neutral' };

function TransactionsCard({ contactId }: { contactId: string }) {
  const { t, format } = useApp();
  const list = useToolQuery('payments.transactions.list', { contactId, limit: 10 });
  const rows = (list.data?.transactions ?? []).filter((x) => x.kind !== 'payout');
  return (
    <Card title={t('records.payments.transactions')} data-testid="contact-transactions">
      {list.error ? <Notice tone="danger" className="m-3" title={list.error.message} /> : null}
      {list.loading ? (
        <div className="p-3">
          <Skeleton className="w-2/3" />
        </div>
      ) : rows.length === 0 ? (
        <p className="px-3 py-2 text-small text-text-muted">{t('records.payments.noTransactions')}</p>
      ) : (
        <ul className="flex flex-col p-1">
          {rows.map((x) => (
            <li key={x.id} className="flex min-h-row items-center gap-2 px-2 py-1.5">
              <span className="flex min-w-0 flex-1 flex-col">
                <span className="truncate text-body text-text">{x.kind === 'refund' ? t('records.payments.refund') : t('records.payments.payment')}</span>
                <span className="text-caption text-text-muted">{format.date(new Date(x.at))}</span>
              </span>
              <Mono className="text-body text-text">{format.micros(x.kind === 'refund' ? -x.amount.amountMicros : x.amount.amountMicros, x.amount.currency)}</Mono>
              {x.kind === 'payment' && x.status === 'succeeded' && x.refunded && x.refunded.amountMicros > 0 ? (
                <Badge tone={x.refundable && x.refundable.amountMicros > 0 ? 'warning' : 'neutral'}>{t(x.refundable && x.refundable.amountMicros > 0 ? 'money.status.partly-refunded' : 'money.status.refunded')}</Badge>
              ) : (
                <Badge tone={TRANSACTION_TONE[x.status] ?? 'neutral'}>{t(`records.payments.transaction.${x.status}` as MessageKey)}</Badge>
              )}
            </li>
          ))}
        </ul>
      )}
    </Card>
  );
}

function SubscriptionsCard({ contactId }: { contactId: string }) {
  const { t, format } = useApp();
  const list = useToolQuery('payments.subscriptions.list', { contactId, limit: 10 });
  const rows = list.data?.subscriptions ?? [];
  return (
    <Card title={t('records.payments.subscriptions')} data-testid="contact-subscriptions">
      {list.error ? <Notice tone="danger" className="m-3" title={list.error.message} /> : null}
      {list.loading ? (
        <div className="p-3">
          <Skeleton className="w-2/3" />
        </div>
      ) : rows.length === 0 ? (
        <p className="px-3 py-2 text-small text-text-muted">{t('records.payments.noSubscriptions')}</p>
      ) : (
        <ul className="flex flex-col p-1">
          {rows.map((x) => (
            <li key={x.id} className="flex min-h-row items-center gap-2 px-2 py-1.5">
              <span className="flex min-w-0 flex-1 flex-col">
                <span className="truncate text-body text-text">{t('records.payments.renews', { date: format.date(new Date(x.currentPeriodEnd)) })}</span>
                {x.cancelAtPeriodEnd ? <span className="text-caption text-text-muted">{t('records.payments.endsThen')}</span> : null}
              </span>
              <Badge tone={SUBSCRIPTION_TONE[x.status] ?? 'neutral'}>{t(`records.payments.subscription.${x.status}` as MessageKey)}</Badge>
            </li>
          ))}
        </ul>
      )}
    </Card>
  );
}

export function PaymentsCard({ contactId, subAccountId }: { contactId: string; subAccountId: string }) {
  const { t, format } = useApp();
  const invoices = useToolQuery('payments.invoices.list', { contactId, limit: 20 });
  const list = invoices.data?.invoices ?? [];
  return (
    <Card title={t('records.payments.invoices')} data-testid="payments-card">
      {invoices.error ? <Notice tone="danger" className="m-3" title={invoices.error.message} /> : null}
      {invoices.loading ? (
        <div className="p-3">
          <Skeleton className="w-2/3" />
        </div>
      ) : list.length === 0 ? (
        <p className="px-3 py-2 text-small text-text-muted">{t('records.payments.none')}</p>
      ) : (
        <ul className="flex flex-col p-1">
          {list.map((invoice) => (
            <li key={invoice.id}>
              <Link
                to="/s/$subAccountId/payments/invoices/$invoiceId"
                params={{ subAccountId, invoiceId: invoice.id }}
                className="flex min-h-row items-center gap-2 rounded-sm px-2 py-1.5 hover:bg-hover"
                data-testid="contact-invoice"
              >
                <span className="flex min-w-0 flex-1 flex-col">
                  <Mono className="truncate text-body-medium text-text">{invoice.number}</Mono>
                  <span className="text-caption text-text-muted">{format.date(new Date(invoice.issuedOn))}</span>
                </span>
                <Mono className="text-body text-text">{format.micros(invoice.total.amountMicros, invoice.total.currency)}</Mono>
                <Badge tone={INVOICE_TONE[invoice.status] ?? 'neutral'}>{t(`records.payments.status.${invoice.status}` as MessageKey)}</Badge>
              </Link>
            </li>
          ))}
        </ul>
      )}
    </Card>
  );
}

function WorkflowsCard({ contactId }: { contactId: string }) {
  const { t } = useApp();
  const api = useApi();
  const change = useChange();
  const [q, setQ] = useState('');
  const { may, probe } = useMay(['workflows.enrol', 'workflows.list', 'workflows.enrollments.remove'], { failedIsNone: true });
  const canAdd = mayShow(may, 'workflows.enrol') && mayShow(may, 'workflows.list');
  const enrollments = useToolQuery('workflows.enrollments.list', { recordId: contactId, status: ['active'], limit: 50 });
  const workflows = useToolQuery('workflows.list', canAdd ? { status: ['published'], limit: 50, ...(q ? { q } : {}) } : null);
  const active = enrollments.data?.enrollments ?? [];
  const refresh = () => api.cache.invalidate('workflows.enrollments.list');
  const options = useMemo(() => (workflows.data?.workflows ?? []).map((w) => ({ id: w.id, label: w.name, ...(w.folderPath.length ? { hint: w.folderPath.join(' / ') } : {}) })), [workflows.data]);
  return (
    <Card title={t('records.workflows.title')} data-testid="workflows-card">
      {probe}
      <div className="flex flex-col gap-2 p-3">
        {enrollments.error ? <Notice tone="danger" title={enrollments.error.message} /> : null}
        {enrollments.loading ? (
          <Skeleton className="w-1/2" />
        ) : active.length === 0 ? (
          <p className="text-small text-text-muted">{t('records.workflows.none')}</p>
        ) : (
          <ul className="flex flex-col">
            {active.map((e) => (
              <li key={e.id} className="flex h-row items-center gap-2 rounded-sm hover:bg-hover" data-testid="contact-enrollment">
                <Icon icon={Workflow} size="sm" className="shrink-0 text-text-muted" />
                <span className="min-w-0 flex-1 truncate text-body text-text">{e.workflowName}</span>
                {mayShow(may, 'workflows.enrollments.remove') ? (
                  <Button
                    variant="ghost"
                    size="icon-sm"
                    aria-label={t('records.workflows.remove', { name: e.workflowName })}
                    onClick={() => void change({ tool: 'workflows.enrollments.remove', input: { ids: [e.id] }, done: t('records.workflows.removed', { name: e.workflowName }), after: refresh })}
                  >
                    <Icon icon={X} size="sm" />
                  </Button>
                ) : null}
              </li>
            ))}
          </ul>
        )}
        {canAdd ? (
          <Combobox
            options={options}
            value={null}
            loading={workflows.loading}
            onQueryChange={setQ}
            onValueChange={(workflowId) => {
              const name = options.find((o) => o.id === workflowId)?.label ?? '';
              if (workflowId) void change({ tool: 'workflows.enrol', input: { workflowId, recordIds: [contactId] }, done: t('records.workflows.added', { name }), after: refresh });
            }}
            text={{ label: t('records.workflows.add'), placeholder: t('records.workflows.add'), search: t('records.workflows.search'), empty: t('records.workflows.noneToAdd') }}
          />
        ) : null}
      </div>
    </Card>
  );
}

function ClientPortalCard({ contactId }: { contactId: string }) {
  const { t } = useApp();
  const api = useApi();
  const change = useChange();
  const { may, probe } = useMay(['memberships.members.invite'], { failedIsNone: true });
  const members = useToolQuery('memberships.members.list', { includeRemoved: true });
  const member = members.data?.members.find((m) => m.contactId === contactId) ?? null;
  const live = member !== null && (member.status === 'active' || member.status === 'invited');
  return (
    <Card title={t('records.portal.title')} data-testid="client-portal-card">
      {probe}
      <div className="flex flex-col gap-2 p-3">
        {members.error ? <Notice tone="danger" title={members.error.message} /> : null}
        {members.loading ? (
          <Skeleton className="w-1/2" />
        ) : (
          <p className="text-small text-text-secondary">{member ? t(`records.portal.status.${member.status}` as MessageKey) : t('records.portal.notMember')}</p>
        )}
        {members.data && !live && mayShow(may, 'memberships.members.invite') ? (
          <Button
            size="sm"
            className="w-fit"
            onClick={() =>
              void change({ tool: 'memberships.members.invite', input: { contactIds: [contactId] }, done: t('records.portal.invited'), after: () => api.cache.invalidate('memberships.members.list') })
            }
            data-testid="portal-invite"
          >
            {t('records.portal.invite')}
          </Button>
        ) : null}
      </div>
    </Card>
  );
}

export function useContactMay() {
  return useMay(CONTACT_TOOLS, { failedIsNone: true });
}

export function contactPanels(t: ReturnType<typeof useApp>['t'], row: RecordRow, subAccountId: string, may: ReturnType<typeof useContactMay>['may']): RailPanel[] {
  const id = row.id;
  const name = contactKind.name(row);
  const panels: (RailPanel | null)[] = [
    { id: 'activity', label: t('records.rail.activity'), icon: History, render: () => <Timeline recordId={id} kind={contactKind} title={t('records.rail.activity')} /> },
    {
      id: 'associations',
      label: t('records.rail.associations'),
      icon: Link2,
      render: () => (
        <>
          <RelatedCard recordId={id} kind={contactKind.kind} subAccountId={subAccountId} />
          <ConversationLinksCard recordId={id} subAccountId={subAccountId} />
        </>
      ),
    },
    mayShow(may, 'opportunities.list') ? { id: 'opportunities', label: t('records.opportunity.many'), icon: Target, render: () => <OpportunitiesCard filter={{ field: 'contactId', op: 'is', value: id }} subAccountId={subAccountId} contact={{ id, name }} /> } : null,
    mayShow(may, 'tasks.list') ? { id: 'tasks', label: t('records.task.many'), icon: ListChecks, render: () => <RecordTasksCard recordId={id} subAccountId={subAccountId} /> } : null,
    mayShow(may, 'records.notes.get') || mayShow(may, 'records.notes.create') ? { id: 'notes', label: t('records.rail.notes'), icon: NotebookPen, render: () => <Timeline recordId={id} kind={contactKind} title={t('records.rail.notes')} only={['note']} /> } : null,
    mayShow(may, 'calendars.bookings.list') ? { id: 'appointments', label: t('records.rail.appointments'), icon: CalendarDays, render: () => <ContactAppointments contactId={id} subAccountId={subAccountId} /> } : null,
    { id: 'documents', label: t('records.rail.documents'), icon: FileText, render: () => <FilesCard recordId={id} /> },
    mayShow(may, 'payments.invoices.list')
      ? {
          id: 'payments',
          label: t('records.rail.payments'),
          icon: CreditCard,
          render: () => (
            <>
              {may?.has('payments.invoices.create') || may?.has('payments.cards.charge') || may?.has('payments.card-links.create') || may?.has('payments.subscriptions.create') || may?.has('payments.estimates.create') ? (
                <Suspense fallback={<Skeleton className="h-24 w-full" />}>
                  <ContactPaymentActions may={may} contactId={id} subAccountId={subAccountId} />
                </Suspense>
              ) : null}
              {mayShow(may, 'payments.transactions.list') ? <TransactionsCard contactId={id} /> : null}
              {mayShow(may, 'payments.subscriptions.list') ? <SubscriptionsCard contactId={id} /> : null}
              <PaymentsCard contactId={id} subAccountId={subAccountId} />
            </>
          ),
        }
      : null,
  ];
  return panels.filter((p): p is RailPanel => p !== null);
}

export function contactTabs(t: ReturnType<typeof useApp>['t'], row: RecordRow, subAccountId: string, may: ReturnType<typeof useContactMay>['may'], onChanged: () => void): DetailTab[] {
  const name = contactKind.name(row) || t('records.unnamed');
  return [
    { id: 'dnd', label: t('records.page.dnd'), content: <DndCard row={row} name={name} onChanged={onChanged} /> },
    {
      id: 'actions',
      label: t('records.page.actions'),
      content: (
        <>
          {mayShow(may, 'opportunities.list') ? (
            <OpportunitiesCard filter={{ field: 'contactId', op: 'is', value: row.id }} subAccountId={subAccountId} contact={{ id: row.id, name: contactKind.name(row) }} />
          ) : null}
          {mayShow(may, 'workflows.enrollments.list') ? <WorkflowsCard contactId={row.id} /> : null}
          {mayShow(may, 'memberships.members.list') ? <ClientPortalCard contactId={row.id} /> : null}
          {recordSideParts(contactKind.kind).map(({ component: Part }, i) => (
            <Suspense key={i} fallback={<Skeleton className="h-24 w-full" />}>
              <Part recordId={row.id} subAccountId={subAccountId} />
            </Suspense>
          ))}
        </>
      ),
    },
  ];
}
