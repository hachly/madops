// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, Card, Icon, Mono, Notice, Skeleton, cn } from '@mados/ui';
import { Link } from '@tanstack/react-router';
import { CalendarDays, CreditCard, FileText, History, Link2, ListChecks, NotebookPen, Plus, Target, Workflow, X } from 'lucide-react';
import { Suspense, lazy, useState } from 'react';
import { today } from '../../i18n/format.ts';
import { useApi, useToolQuery } from '../../api/api-context.tsx';
import type { ToolOutput } from '../../api/tools.generated.ts';
import { useApp } from '../../app-context.tsx';
import { recordSideParts } from '../../areas/index.ts';
import { DndCard } from '../../crm/contact-privacy.tsx';
import { OpportunitiesCard, RecordTasksCard, upcomingOf } from '../../crm/record-cards.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { EstimateAnswer } from '../../money/common.tsx';
import { InBusinessZone } from '../../shared/in-business-zone.tsx';
import { useMay, mayShow } from '../../shared/may.tsx';
import { useToast } from '../../shell/toasts.tsx';
import { contactKind } from '../kinds.ts';
import type { RecordRow } from '../types.ts';
import { ConversationLinksCard } from './conversation-links.tsx';
import type { DetailTab } from './details.tsx';
import { RelatedCard } from './links.tsx';
import type { RailPanel } from './rail.tsx';
import { FilesCard } from './files-card.tsx';
import { useChange } from './side-cards.tsx';
import { Timeline } from './timeline.tsx';
import { ListedPicker, PUBLISHED_WORKFLOWS } from '../../shared/listed-picker.tsx';
import { usePagedList } from '../../shared/pages.tsx';
import { useVisitTime } from '../../shared/visit-time.ts';
import { VisitsCard } from './visits-card.tsx';

const ContactPaymentActions = lazy(() => import('../../money/payments/contact-payments.tsx').then((m) => ({ default: m.ContactPaymentActions })));

const BookingSheet = lazy(() => import('../../automation/calendars/appointment-drawer.tsx').then((m) => ({ default: m.BookingSheet })));
const DocumentsCard = lazy(() => import('../../money/payments/documents-card.tsx').then((m) => ({ default: m.DocumentsCard })));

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

const CONTACT_TOOLS = ['conversations.list', 'opportunities.list', 'tasks.list', 'records.notes.get', 'records.notes.create', 'payments.invoices.create', 'payments.estimates.create', 'payments.cards.charge', 'payments.cards.list', 'payments.cards.remove', 'payments.card-links.create', 'payments.subscriptions.create', 'calendars.bookings.list', 'payments.invoices.list', 'payments.estimates.list', 'payments.transactions.list', 'payments.subscriptions.list', 'payments.documents.list', 'workflows.enrollments.list', 'memberships.members.list', 'memberships.visits.list'] as const;

export function AppointmentsCard({ contactId, subAccountId, opportunityId, onBook }: { contactId: string; subAccountId: string; opportunityId?: string; onBook?: () => void }) {
  const { t, format, prefs } = useApp();
  const api = useApi();
  const toast = useToast();
  const [past, setPast] = useState(false);
  const [open, setOpen] = useState<{ id: string; occurrenceDate: string | null; at: string } | null>(null);
  const { may, probe } = useMay(['calendars.bookings.create'], { failedIsNone: true });
  const input = past ? ({ contactId, onOpportunities: true, limit: 50, filter: 'all', sort: '-start', expand: 'occurrences', to: today(prefs.timeZone), timeZone: prefs.timeZone } as const) : upcomingOf(contactId);
  const bookings = useToolQuery('calendars.bookings.list', input);
  const first = { key: JSON.stringify([input, bookings.data?.cursor]), items: [], cursor: bookings.data?.cursor ?? null };
  const [more, setMore] = useState<{ key: string; items: ToolOutput<'calendars.bookings.list'>['bookings']; cursor: string | null }>(first);
  const extra = more.key === first.key ? more : first;
  const [loadingMore, setLoadingMore] = useState(false);
  const loadMore = async (cursor: string) => {
    setLoadingMore(true);
    try {
      const page = await api.call('calendars.bookings.list', { ...input, cursor });
      setMore({ key: first.key, items: [...extra.items, ...page.bookings], cursor: page.cursor });
    } catch (error) {
      toast({ message: (error as Error).message, tone: 'danger' });
    } finally {
      setLoadingMore(false);
    }
  };
  const cancelled = useToolQuery('calendars.bookings.list', past ? null : { contactId, onOpportunities: true, filter: 'cancelled', sort: '-start', limit: 50 });
  const calendars = useToolQuery('calendars.list', {});
  const visitTime = useVisitTime();
  const now = Date.now();
  const ours = (b: { opportunityId?: string | null }) => opportunityId !== undefined && b.opportunityId === opportunityId;
  const list = [...[...(bookings.data?.bookings ?? []), ...extra.items].filter((b) => !past || Date.parse(b.start) < now), ...(cancelled.data?.bookings ?? []).filter((b) => Date.parse(b.start) >= now)]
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
        {bookings.loading || (!past && cancelled.loading) ? (
          <Skeleton className="w-2/3" />
        ) : list.length === 0 ? (
          <p className="py-4 text-center text-small text-text-muted">{past ? t('records.appointments.nonePast') : t('records.appointments.none')}</p>
        ) : (
          <ul className="flex flex-col gap-2">
            {list.map((b) => (
              <li key={`${b.id} ${b.occurrenceDate ?? ''}`} data-testid="contact-appointment">
                <button type="button" className="flex w-full flex-col gap-0.5 rounded-md border border-border px-3 py-2 text-start hover:bg-hover" onClick={() => setOpen({ id: b.id, occurrenceDate: b.occurrenceDate ?? null, at: b.start })}>
                  <span className="flex items-center justify-between gap-2">
                    <span className="truncate text-body-medium text-text">{nameOf(b.calendarId) || t('records.rail.appointments')}</span>
                    {b.status === 'cancelled' ? <Badge tone="danger">{t('records.appointments.cancelled')}</Badge> : ours(b) ? <Badge tone="accent">{t('records.appointments.thisDeal')}</Badge> : null}
                  </span>
                  <Mono className="text-small text-text-secondary">{visitTime(b.calendarId, b.start)?.dated ?? format.dateTime(new Date(b.start))}</Mono>
                  {b.contactId !== contactId && b.contact ? <span className="truncate text-small text-text-secondary">{contactKind.name(b.contact)}</span> : null}
                </button>
              </li>
            ))}
          </ul>
        )}
        {extra.cursor ? (
          <Button variant="ghost" size="sm" className="self-center" disabled={loadingMore} onClick={() => void loadMore(extra.cursor ?? '')} data-testid="appointments-more">
            {t('records.timeline.more')}
          </Button>
        ) : null}
      </div>
      {open ? (
        <Suspense fallback={null}>
          <BookingSheet {...open} calendars={calendars.data?.calendars} onClose={() => setOpen(null)} />
        </Suspense>
      ) : null}
    </Card>
  );
}

const INVOICE_TONE: Partial<Record<string, 'success' | 'danger' | 'warning' | 'neutral' | 'accent'>> = { paid: 'success', accepted: 'success', overdue: 'danger', 'partly-paid': 'warning', sent: 'accent' };

const TRANSACTION_TONE: Partial<Record<string, 'success' | 'danger' | 'warning' | 'neutral'>> = { succeeded: 'success', failed: 'danger', pending: 'warning', processing: 'warning' };
const SUBSCRIPTION_TONE: Partial<Record<string, 'success' | 'danger' | 'warning' | 'neutral'>> = { active: 'success', 'past-due': 'danger', paused: 'warning', cancelled: 'neutral' };

function TransactionsCard({ contactId }: { contactId: string }) {
  const { t, format } = useApp();
  const list = usePagedList('payments.transactions.list', { contactId, limit: 10 });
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
      {list.pager}
    </Card>
  );
}

function SubscriptionsCard({ contactId }: { contactId: string }) {
  const { t, format } = useApp();
  const list = usePagedList('payments.subscriptions.list', { contactId, limit: 10 });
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
                <span className="truncate text-body text-text">{x.productName ?? t('money.subscription.productGone')}</span>
                <span className="text-caption text-text-muted">{t('records.payments.renews', { date: format.date(new Date(x.currentPeriodEnd)) })}</span>
                {x.cancelAtPeriodEnd ? <span className="text-caption text-text-muted">{t('records.payments.endsThen')}</span> : null}
              </span>
              <Badge tone={SUBSCRIPTION_TONE[x.status] ?? 'neutral'}>{t(`records.payments.subscription.${x.status}` as MessageKey)}</Badge>
            </li>
          ))}
        </ul>
      )}
      {list.pager}
    </Card>
  );
}

export function PaymentsCard({ contactId, subAccountId }: { contactId: string; subAccountId: string }) {
  const { t, format } = useApp();
  const invoices = usePagedList('payments.invoices.list', { contactId, limit: 20 });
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
                  <Mono className="break-words text-body-medium text-text">{invoice.number}</Mono>
                  <span className="text-caption text-text-muted">
                    {format.calendarDate(new Date(invoice.issuedOn))} · {format.micros(invoice.total.amountMicros, invoice.total.currency)}
                  </span>
                </span>
                <Badge tone={INVOICE_TONE[invoice.status] ?? 'neutral'}>{t(`records.payments.status.${invoice.status}` as MessageKey)}</Badge>
              </Link>
            </li>
          ))}
        </ul>
      )}
      {invoices.pager}
    </Card>
  );
}

export function EstimatesCard({ opportunityId, contactId, subAccountId, canAdd }: { opportunityId: string; contactId: string | null; subAccountId: string; canAdd: boolean }) {
  const { t, format } = useApp();
  const estimates = useToolQuery('payments.estimates.list', { opportunityId, limit: 20 });
  const list = estimates.data?.estimates ?? [];
  const amount = (m: { amountMicros: number; currency: string }) => format.micros(m.amountMicros, m.currency);
  return (
    <Card
      title={t('records.payments.estimates')}
      data-testid="estimates-card"
      actions={canAdd ? (
        <Button asChild variant="ghost" size="sm">
          <Link to="/s/$subAccountId/payments/estimates/$estimateId" params={{ subAccountId, estimateId: 'new' }} search={{ opportunityId, ...(contactId ? { contactId } : {}) }} data-testid="opportunity-new-estimate">
            <Icon icon={Plus} size="sm" />
            {t('records.payments.newEstimate')}
          </Link>
        </Button>
      ) : null}
    >
      {estimates.error ? <Notice tone="danger" className="m-3" title={estimates.error.message} /> : null}
      {estimates.loading ? (
        <div className="p-3">
          <Skeleton className="w-2/3" />
        </div>
      ) : list.length === 0 ? (
        <p className="px-3 py-2 text-small text-text-muted">{t('records.payments.noEstimates')}</p>
      ) : (
        <ul className="flex flex-col p-1">
          {list.map((e) => (
            <li key={e.id}>
              <Link to="/s/$subAccountId/payments/estimates/$estimateId" params={{ subAccountId, estimateId: e.id }} className="flex min-h-row items-center gap-2 rounded-sm px-2 py-1.5 hover:bg-hover" data-testid="opportunity-estimate">
                <span className="flex min-w-0 flex-1 flex-col">
                  <Mono className="break-words text-body-medium text-text">{e.number}</Mono>
                  <span className="text-caption text-text-muted">{e.startsFrom ? t('money.estimate.from', { amount: amount(e.startsFrom) }) : amount(e.total)}</span>
                  {e.answeredBy ? (
                    <span className="text-caption text-text-muted">
                      <EstimateAnswer estimate={e} />
                    </span>
                  ) : null}
                </span>
                <Badge tone={INVOICE_TONE[e.status] ?? 'neutral'}>{t(`money.status.${e.status}`)}</Badge>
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
  const { may, probe } = useMay(['workflows.enrol', 'workflows.list', 'workflows.enrollments.remove'], { failedIsNone: true });
  const canAdd = mayShow(may, 'workflows.enrol') && mayShow(may, 'workflows.list');
  const enrollments = usePagedList('workflows.enrollments.list', { recordId: contactId, status: ['active'], limit: 50 });
  const active = enrollments.data?.enrollments ?? [];
  const refresh = () => api.cache.invalidate('workflows.enrollments.list');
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
        {enrollments.pager}
        {canAdd ? (
          <ListedPicker
            of={PUBLISHED_WORKFLOWS}
            value={null}
            onChange={(workflowId, workflow) => {
              if (workflowId) void change({ tool: 'workflows.enrol', input: { workflowId, recordIds: [contactId] }, done: t('records.workflows.added', { name: workflow?.name ?? '' }), after: refresh });
            }}
            label={t('records.workflows.add')}
            placeholder={t('records.workflows.add')}
            empty={t('records.workflows.noneToAdd')}
            hint={(w) => w.folderPath.join(' / ') || undefined}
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
    { id: 'activity', label: t('records.rail.activity'), icon: History, render: () => <Timeline recordId={id} kind={contactKind} version={row.version} title={t('records.rail.activity')} /> },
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
    mayShow(may, 'opportunities.list') ? { id: 'opportunities', label: t('records.opportunity.many'), icon: Target, render: () => <OpportunitiesCard filter={{ field: 'linked.contact', op: 'is', value: id }} subAccountId={subAccountId} contact={{ id, name }} /> } : null,
    mayShow(may, 'tasks.list') ? { id: 'tasks', label: t('records.task.many'), icon: ListChecks, render: () => <RecordTasksCard recordId={id} subAccountId={subAccountId} /> } : null,
    mayShow(may, 'records.notes.get') || mayShow(may, 'records.notes.create') ? { id: 'notes', label: t('records.rail.notes'), icon: NotebookPen, render: () => <Timeline recordId={id} kind={contactKind} title={t('records.rail.notes')} only={['note']} /> } : null,
    mayShow(may, 'calendars.bookings.list')
      ? {
          id: 'appointments',
          label: t('records.rail.appointments'),
          icon: CalendarDays,
          render: () => (
            <>
              {mayShow(may, 'memberships.visits.list') ? <VisitsCard contactId={id} subAccountId={subAccountId} /> : null}
              <ContactAppointments contactId={id} subAccountId={subAccountId} />
            </>
          ),
        }
      : null,
    {
      id: 'documents',
      label: t('records.rail.documents'),
      icon: FileText,
      render: () => (
        <>
          {mayShow(may, 'payments.documents.list') ? (
            <Suspense fallback={null}>
              <DocumentsCard contactId={id} />
            </Suspense>
          ) : null}
          <FilesCard recordId={id} contact />
        </>
      ),
    },
    mayShow(may, 'payments.invoices.list')
      ? {
          id: 'payments',
          label: t('records.rail.payments'),
          icon: CreditCard,
          render: () => (
            <InBusinessZone>
              {may?.has('payments.invoices.create') || may?.has('payments.cards.charge') || may?.has('payments.card-links.create') || may?.has('payments.subscriptions.create') || may?.has('payments.estimates.create') ? (
                <Suspense fallback={<Skeleton className="h-24 w-full" />}>
                  <ContactPaymentActions may={may} contactId={id} subAccountId={subAccountId} />
                </Suspense>
              ) : null}
              {mayShow(may, 'payments.transactions.list') ? <TransactionsCard contactId={id} /> : null}
              {mayShow(may, 'payments.subscriptions.list') ? <SubscriptionsCard contactId={id} /> : null}
              <PaymentsCard contactId={id} subAccountId={subAccountId} />
            </InBusinessZone>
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
            <OpportunitiesCard filter={{ field: 'linked.contact', op: 'is', value: row.id }} subAccountId={subAccountId} contact={{ id: row.id, name: contactKind.name(row) }} />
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
