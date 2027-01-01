// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, Icon, Menu, MenuContent, MenuItem, MenuTrigger, Mono, PageHeader, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from '@mados/ui';
import { Link, useNavigate, useParams, useSearch } from '@tanstack/react-router';
import { ChevronDown, FileText, Plus, Receipt, Settings } from 'lucide-react';
import { Suspense, useState } from 'react';
import { useOptionalApi, useToolQuery } from '../../api/api-context.tsx';
import { useAllowed } from '../../api/boot.ts';
import { useApp } from '../../app-context.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { ModulePage } from '../../pages/module-page.tsx';
import { preloadable } from '../../routes/intent.ts';
import { paymentTabs } from '../../routes/tabs.ts';
import { SetupCard } from '../../shared/setup-card.tsx';
import { useContactPage } from '../../shared/contact-page.ts';
import { IfMay } from '../../shared/may.tsx';
import { ContactLabel, ContactName, EstimateAnswer, useAct, useLocalDate, useMoney, LoadingRows } from '../common.tsx';
import { DateRange, Figures, ListBody, ListCard, SearchBox, Segments, sumByCurrency, useListState, type Segment } from './list-parts.tsx';
import { Pager, useWholeList } from '../../shared/pages.tsx';
import { useBusiness } from './invoice-preview.tsx';
import { INVOICE_STATUSES, PAYMENT_READS, TONE, type Estimate } from './types.ts';
import { useEmailPick } from './send-to.tsx';
import type { PaymentsSearch, PaymentType } from '../search.ts';

const { View: RecurringList } = preloadable(paymentTabs.recurring);
const { View: DocumentsList } = preloadable(paymentTabs.documents);
const { View: TemplatesList } = preloadable(paymentTabs['document-templates']);
const { View: OrdersList } = preloadable(paymentTabs.orders);
const { View: CheckoutsList } = preloadable(paymentTabs.checkouts);
const { View: SubscriptionsList } = preloadable(paymentTabs.subscriptions);
const { View: PaymentLinksList } = preloadable(paymentTabs.links);
const { View: TransactionsList } = preloadable(paymentTabs.transactions);
const { View: ProductsList } = preloadable(paymentTabs.products);
const { View: InventoryList } = preloadable(paymentTabs.inventory);
const { View: ProductReviewsList } = preloadable(paymentTabs.reviews);
const { View: CouponsList } = preloadable(paymentTabs.coupons);
const { View: GiftCardsList } = preloadable(paymentTabs['gift-cards']);
const { View: ImportProducts } = preloadable(async () => (await import('./catalogue.tsx')).ImportProducts);

export function PaymentsScreen() {
  const { subAccountId } = useParams({ strict: false });
  const api = useOptionalApi();
  if (!api || !subAccountId) return <ModulePage module="payments" />;
  return <Payments key={subAccountId} subAccountId={subAccountId} />;
}

const PAGE_READS = ['payments.invoices.list', 'payments.orders.list'] as const;

const OWN_NEW: Partial<Record<PaymentType, MessageKey>> = {
  recurring: 'money.recurring.new',
  documents: 'money.document.new',
  'document-templates': 'money.template.new',
  links: 'money.link.new',
  subscriptions: 'money.subscription.new',
  coupons: 'money.coupon.new',
  'gift-cards': 'money.gift.new',
};

const SETTINGS_OF: Partial<Record<PaymentType, string>> = { invoices: 'payment-invoices', recurring: 'payment-invoices', estimates: 'payment-invoices', reviews: 'payment-product-reviews' };

function Payments({ subAccountId }: { subAccountId: string }) {
  const { t } = useApp();
  const navigate = useNavigate();
  const search: PaymentsSearch = useSearch({ strict: false });
  const { allowed } = useAllowed(PAGE_READS);
  const seesPayments = allowed?.has('payments.invoices.list') !== false;
  const type = search.type ?? (seesPayments ? 'invoices' : 'orders');
  const [creating, setCreating] = useState<PaymentType | null>(null);
  const made = (kind: PaymentType) => ({ creating: creating === kind, onNew: () => setCreating(kind), onClosed: () => setCreating(null) });
  const go = (next: PaymentType) => void navigate({ to: '/s/$subAccountId/payments', params: { subAccountId }, search: { type: next } });
  const accounts = useToolQuery('payments.accounts.list', seesPayments ? {} : null);
  const newInvoice = () => void navigate({ to: '/s/$subAccountId/payments/invoices/$invoiceId', params: { subAccountId, invoiceId: 'new' } });
  const newEstimate = () => void navigate({ to: '/s/$subAccountId/payments/estimates/$estimateId', params: { subAccountId, estimateId: 'new' } });
  const newProduct = () => void navigate({ to: '/s/$subAccountId/payments/products/$productId', params: { subAccountId, productId: 'new' } });
  const own = OWN_NEW[type];

  const actions = (
    <>
      {seesPayments ? (
        <Button asChild>
          <Link to="/s/$subAccountId/settings/$section" params={{ subAccountId, section: SETTINGS_OF[type] ?? 'payment-accounts' }} aria-label={t('money.payments.settingsLink')} data-testid="payments-settings">
            <Icon icon={Settings} size="sm" />
            <span className="hidden sm:inline">{t('money.payments.settings')}</span>
          </Link>
        </Button>
      ) : null}
      <IfMay tool="payments.invoices.create">
        {type === 'invoices' ? (
          <Menu onOpenChange={(open) => { if (open) paymentTabs.recurring.prepare(); }}>
            <MenuTrigger asChild>
              <Button variant="primary" data-testid="new-menu">
                <Icon icon={Plus} size="sm" />
                {t('money.payments.new')}
                <Icon icon={ChevronDown} size="sm" />
              </Button>
            </MenuTrigger>
            <MenuContent>
              <NewItem title={t('money.invoice.new')} onSelect={newInvoice} testId="new-invoice" />
              <NewItem
                title={t('money.recurring.new')}
                onSelect={() => {
                  go('recurring');
                  setCreating('recurring');
                }}
                testId="new-recurring-invoice"
              />
            </MenuContent>
          </Menu>
        ) : type === 'estimates' ? (
          <Button variant="primary" onClick={newEstimate} data-testid="new-estimate">
            <Icon icon={Plus} size="sm" />
            {t('money.estimate.new')}
          </Button>
        ) : type === 'products' || type === 'inventory' ? (
          <>
            {type === 'products' ? <Suspense fallback={null}><ImportProducts /></Suspense> : null}
            <Button variant="primary" onClick={newProduct} data-testid="new-product">
              <Icon icon={Plus} size="sm" />
              {t('money.product.new')}
            </Button>
          </>
        ) : own ? (
          <Button variant="primary" onClick={() => setCreating(type)} data-testid={`new-${type}`}>
            <Icon icon={Plus} size="sm" />
            {t(own)}
          </Button>
        ) : null}
      </IfMay>
    </>
  );

  return (
    <div className="flex min-h-full flex-col" data-testid="payments-page">
      <div className="mx-auto flex w-full max-w-320 flex-col gap-4 px-4 pt-4 pb-8 md:px-6">
        <PageHeader className="p-0 md:px-0" title={t(`money.payments.type.${type}`)} actions={actions} />
        <SetupCard id="payments" subAccountId={subAccountId} missing={accounts.data ? !accounts.data.accounts.some((a) => a.status === 'ready') : undefined} title={t('money.setup.title')} action={t('money.setup.action')} section="payment-accounts" />
        <Suspense fallback={<LoadingRows />}>
          {type === 'invoices' ? <InvoicesList subAccountId={subAccountId} onNew={newInvoice} /> : null}
          {type === 'recurring' ? <RecurringList {...made('recurring')} /> : null}
          {type === 'estimates' ? <EstimatesList subAccountId={subAccountId} onNew={newEstimate} /> : null}
          {type === 'documents' ? <DocumentsList {...made('documents')} /> : null}
          {type === 'document-templates' ? <TemplatesList {...made('document-templates')} /> : null}
          {type === 'orders' ? <OrdersList /> : null}
          {type === 'checkouts' ? <CheckoutsList /> : null}
          {type === 'subscriptions' ? <SubscriptionsList {...made('subscriptions')} /> : null}
          {type === 'links' ? <PaymentLinksList {...made('links')} /> : null}
          {type === 'transactions' ? <TransactionsList subAccountId={subAccountId} /> : null}
          {type === 'products' ? <ProductsList onNew={newProduct} /> : null}
          {type === 'inventory' ? <InventoryList /> : null}
          {type === 'reviews' ? <ProductReviewsList /> : null}
          {type === 'coupons' ? <CouponsList {...made('coupons')} /> : null}
          {type === 'gift-cards' ? <GiftCardsList {...made('gift-cards')} /> : null}
        </Suspense>
      </div>
    </div>
  );
}

function NewItem({ title, onSelect, testId }: { title: string; onSelect: () => void; testId: string }) {
  return (
    <MenuItem onSelect={onSelect} data-testid={testId}>
      {title}
    </MenuItem>
  );
}

const ALL = 'all';

const FIGURES = ['draft', 'due', 'received', 'overdue'] as const;

function InvoicesList({ subAccountId, onNew }: { subAccountId: string; onNew: () => void }) {
  const { t, format } = useApp();
  const navigate = useNavigate();
  const money = useMoney();
  const localDate = useLocalDate();
  const [status, setStatus] = useState<string>(ALL);
  const state = useListState(status);
  const filter = INVOICE_STATUSES.find((s) => s === status);
  const query = state.narrowed;
  const list = useToolQuery('payments.invoices.list', { ...state.input, ...(filter ? { status: filter } : {}) });
  const buyers = useContactPage((list.data?.invoices ?? []).flatMap(inv => inv.contactId ? [inv.contactId] : []));
  const figures = list.data?.figures;
  const business = useBusiness(subAccountId);
  const currency = business.currency ?? (figures ? (FIGURES.flatMap((f) => figures[f].totals)[0]?.currency ?? list.data?.invoices[0]?.currency ?? null) : null);
  const open = (id: string) => void navigate({ to: '/s/$subAccountId/payments/invoices/$invoiceId', params: { subAccountId, invoiceId: id } });
  const countOf = (count: number) => t('money.invoice.figure.count', { count: format.number(count) });
  return (
    <>
      {figures && business.settled ? (
        <Figures
          figures={FIGURES.map((f) => ({ id: f, label: t(`money.invoice.figure.${f}` as MessageKey), count: figures[f].count, totals: figures[f].totals }))}
          currency={currency}
          countLabel={countOf}
          testId="invoice-figures"
          figureTestId="invoice-figure"
        />
      ) : null}
      <ListCard
        label={t('money.payments.filters')}
        toolbar={
          <>
            <Select value={status} onValueChange={setStatus}>
              <SelectTrigger className="w-full sm:w-44" aria-label={t('money.payments.status')} data-testid="invoices-status">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                <SelectItem value={ALL}>{t('money.payments.anyStatus')}</SelectItem>
                {INVOICE_STATUSES.map((s) => (
                  <SelectItem key={s} value={s}>
                    {t(`money.status.${s}` as MessageKey)}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
            <DateRange value={state.range} onChange={state.setRange} testId="invoices-dates" />
            <SearchBox label={t('money.invoice.search')} onSearch={state.setQuery} testId="invoices-search" />
          </>
        }
      >
        <ListBody
          query={list}
          empty={(d) => d.invoices.length === 0}
          icon={FileText}
          emptyTitle={query || filter ? t('money.payments.noMatch') : t('money.invoice.empty')}
          emptyAction={query || filter ? undefined : <IfMay tool="payments.invoices.create"><Button variant="primary" onClick={onNew}>{t('money.invoice.new')}</Button></IfMay>}
          testId="invoices"
        >
          {(d) => (
            <Table phone={[2, 6, 7]} data-testid="invoices-table">
              <TableHeader>
                <TableRow>
                  <TableHead {...state.sortOf('number')}>{t('money.invoice.number')}</TableHead>
                  <TableHead>{t('money.invoice.contact')}</TableHead>
                  <TableHead {...state.sortOf('issuedOn')}>{t('money.invoice.issuedOn')}</TableHead>
                  <TableHead {...state.sortOf('dueOn')}>{t('money.invoice.dueOn')}</TableHead>
                  <TableHead className="text-end" {...state.sortOf('total')}>
                    {t('money.invoice.amount')}
                  </TableHead>
                  <TableHead className="text-end" {...state.sortOf('amountDue')}>
                    {t('money.invoice.due')}
                  </TableHead>
                  <TableHead {...state.sortOf('status')}>{t('money.payments.status')}</TableHead>
                </TableRow>
              </TableHeader>
              <TableBody>
                {d.invoices.map((inv) => (
                  <TableRow
                    key={inv.id}
                    tabIndex={0}
                    className="cursor-pointer"
                    onClick={() => open(inv.id)}
                    onKeyDown={(e) => {
                      if (e.key === 'Enter') open(inv.id);
                    }}
                    data-testid={`invoice-row-${inv.number}`}
                  >
                    <TableCell>
                      <Mono className="text-text">{inv.number}</Mono>
                    </TableCell>
                    <TableCell>
                      <ContactLabel id={inv.contactId} row={inv.contactId ? buyers.rows.get(inv.contactId) : undefined} loading={buyers.loading} />
                    </TableCell>
                    <TableCell>{localDate(inv.issuedOn)}</TableCell>
                    <TableCell>{localDate(inv.nextDueOn)}</TableCell>
                    <TableCell className="text-end">
                      <Mono>{money(inv.total)}</Mono>
                    </TableCell>
                    <TableCell className="text-end">
                      <Mono className={inv.amountDue.amountMicros > 0 ? 'text-text' : 'text-text-muted'}>{money(inv.amountDue)}</Mono>
                    </TableCell>
                    <TableCell>
                      <Badge tone={TONE[inv.status] ?? 'neutral'}>{t(`money.status.${inv.status}` as MessageKey)}</Badge>
                    </TableCell>
                  </TableRow>
                ))}
              </TableBody>
            </Table>
          )}
        </ListBody>
        <Pager page={state.pages.page} nextCursor={list.data?.cursor} onNext={state.pages.next} onPrevious={state.pages.previous} testId="invoices-pager" />
      </ListCard>
    </>
  );
}

type EstimateView = typeof ALL | Estimate['status'] | 'invoiced';
const ESTIMATE_VIEWS: readonly EstimateView[] = [ALL, 'draft', 'sent', 'accepted', 'declined', 'invoiced'];
const ESTIMATE_FIGURES = ['sent', 'accepted', 'declined', 'invoiced'] as const;
const inView = (e: Estimate, view: EstimateView) => (view === ALL ? true : view === 'invoiced' ? e.invoiceId !== null : e.status === view);

function EstimatesList({ subAccountId, onNew }: { subAccountId: string; onNew: () => void }) {
  const navigate = useNavigate();
  const open = (id: string) => void navigate({ to: '/s/$subAccountId/payments/estimates/$estimateId', params: { subAccountId, estimateId: id } });
  const business = useBusiness(subAccountId);
  const { t, format } = useApp();
  const act = useAct();
  const money = useMoney();
  const localDate = useLocalDate();
  const [view, setView] = useState<EstimateView>(ALL);
  const state = useListState(view);
  const query = state.narrowed;
  const counts = useWholeList('payments.estimates.list', 'estimates', {});
  const all = counts.data?.estimates ?? [];
  const status = view === ALL || view === 'invoiced' ? undefined : view;
  const page = useToolQuery('payments.estimates.list', view === 'invoiced' ? null : { ...state.input, ...(status ? { status } : {}) });
  const invoiced = useWholeList('payments.estimates.list', 'estimates', view === 'invoiced' ? state.input : null);
  const list = view === 'invoiced' ? invoiced : page;
  const { pick, picker } = useEmailPick();
  const send = (e: Estimate) =>
    void pick({
      title: t('money.estimate.sendTitle', { number: e.number }),
      contactIds: e.recipients.map((r) => r.contactId),
      send: (to) => void act({ tool: 'payments.estimates.send', input: { id: e.id, channels: ['email'], ...(to.length > 0 ? { to } : {}) }, done: () => t('money.estimate.sent', { number: e.number }), refresh: PAYMENT_READS, undoable: false }),
    });
  const segments: Segment<EstimateView>[] = ESTIMATE_VIEWS.map((v) => ({ id: v, label: v === ALL ? t('money.payments.all') : t(`money.estimate.view.${v}` as MessageKey), ...(counts.data ? { count: all.filter((e) => inView(e, v)).length } : {}) }));
  const shown = (estimates: readonly Estimate[]) => estimates.filter((e) => inView(e, view));
  return (
    <>
      {counts.data && business.settled ? (
        <Figures
          figures={ESTIMATE_FIGURES.map((f) => {
            const these = all.filter((e) => inView(e, f));
            return { id: f, label: t(`money.estimate.view.${f}` as MessageKey), count: these.length, totals: sumByCurrency(these.map((e) => e.total)) };
          })}
          currency={business.currency ?? all[0]?.total.currency ?? null}
          countLabel={(count) => t('money.estimate.count', { count: format.number(count) })}
          testId="estimate-figures"
          figureTestId="estimate-figure"
        />
      ) : null}
      <ListCard
        label={t('money.payments.filters')}
        toolbar={
          <>
            <Segments label={t('money.payments.status')} segments={segments} value={view} onChange={setView} testId="estimates-view" />
            <DateRange value={state.range} onChange={state.setRange} testId="estimates-dates" />
            <SearchBox label={t('money.invoice.search')} onSearch={state.setQuery} testId="estimates-search" />
          </>
        }
      >
        <ListBody
          query={list}
          empty={(d) => shown(d.estimates).length === 0}
          icon={Receipt}
          emptyTitle={view !== ALL || query ? t('money.payments.noMatch') : t('money.estimate.empty')}
          emptyAction={view !== ALL || query ? undefined : <IfMay tool="payments.invoices.create"><Button variant="primary" onClick={onNew}>{t('money.estimate.new')}</Button></IfMay>}
          testId="estimates"
        >
          {(d) => (
            <Table phone={[2, 4, 5, 6]} data-testid="estimates-table">
              <TableHeader>
                <TableRow>
                  <TableHead {...state.sortOf('number')}>{t('money.estimate.number')}</TableHead>
                  <TableHead>{t('money.estimate.recipients')}</TableHead>
                  <TableHead {...state.sortOf('expiresOn')}>{t('money.estimate.expiresOn')}</TableHead>
                  <TableHead className="text-end" {...state.sortOf('total')}>
                    {t('money.estimate.value')}
                  </TableHead>
                  <TableHead {...state.sortOf('status')}>{t('money.payments.status')}</TableHead>
                  <TableHead className="w-28">
                    <span className="sr-only">{t('money.payments.actions')}</span>
                  </TableHead>
                </TableRow>
              </TableHeader>
              <TableBody>
                {shown(d.estimates).map((e) => (
                  <TableRow
                    key={e.id}
                    tabIndex={0}
                    className="cursor-pointer"
                    onClick={() => open(e.id)}
                    onKeyDown={(ev) => {
                      if (ev.key === 'Enter') open(e.id);
                    }}
                    data-testid={`estimate-row-${e.number}`}
                  >
                    <TableCell>
                      <Mono className="text-text">{e.number}</Mono>
                    </TableCell>
                    <TableCell>
                      <span className="flex flex-wrap gap-x-2">
                        {e.recipients.map((r) => (
                          <ContactName key={r.contactId} id={r.contactId} />
                        ))}
                      </span>
                    </TableCell>
                    <TableCell>{localDate(e.expiresOn)}</TableCell>
                    <TableCell className="text-end">
                      <Mono>{e.startsFrom ? t('money.estimate.from', { amount: money(e.startsFrom) }) : money(e.total)}</Mono>
                    </TableCell>
                    <TableCell>
                      <span className="flex flex-wrap items-center gap-1.5">
                        <Badge tone={TONE[e.status] ?? 'neutral'}>{t(`money.status.${e.status}` as MessageKey)}</Badge>
                        {e.invoiceId ? <Badge tone="accent">{t('money.estimate.view.invoiced')}</Badge> : null}
                        {e.answeredBy ? (
                          <span className="text-small text-text-muted" data-testid="estimate-answer">
                            <EstimateAnswer estimate={e} />
                          </span>
                        ) : null}
                      </span>
                    </TableCell>
                    <TableCell className="text-end" onClick={(ev) => ev.stopPropagation()} onKeyDown={(ev) => ev.stopPropagation()}>
                      {e.status === 'draft' || e.status === 'sent' ? (
                        <Button size="sm" onClick={() => send(e)}>
                          {e.status === 'draft' ? t('money.invoice.send') : t('money.invoice.sendAgain')}
                        </Button>
                      ) : null}
                    </TableCell>
                  </TableRow>
                ))}
              </TableBody>
            </Table>
          )}
        </ListBody>
        <Pager page={state.pages.page} nextCursor={list.data?.cursor} onNext={state.pages.next} onPrevious={state.pages.previous} testId="estimates-pager" />
      </ListCard>
      {picker}
    </>
  );
}
