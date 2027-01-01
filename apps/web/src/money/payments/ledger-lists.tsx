// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, Icon, Menu, MenuContent, MenuItem, MenuTrigger, Mono, Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from '@mados/ui';
import { Link } from '@tanstack/react-router';
import { ArrowLeftRight, MoreHorizontal, Repeat, Undo2 } from 'lucide-react';
import { useState } from 'react';
import { useToolQuery } from '../../api/api-context.tsx';
import type { ToolOutput } from '../../api/tools.generated.ts';
import { useApp } from '../../app-context.tsx';
import { usePaidByWord } from '../../shared/paid-by.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { ContactLabel, useAct, useLocalDate, useMoney } from '../common.tsx';
import { useContactPage } from '../../shared/contact-page.ts';
import { IfMay, useMay } from '../../shared/may.tsx';
import { usePriceLabel } from './lines-editor.tsx';
import { ConfirmDialog, DateRange, ExportButton, FilterPopover, ListBody, ListCard, openRowDetails, SearchBox, Segments, useListState } from './list-parts.tsx';
import { Pager } from '../../shared/pages.tsx';
import { AddSubscriptionDialog, SubscriptionPanel, useKeepSubscription, usePauseOrResume, type SubscriptionRow } from './subscription-panel.tsx';
import { RefundDialog, shownStatus, TransactionPanel } from './transaction-panel.tsx';
import { PAYMENT_READS, subscriptionStatus, TONE } from './types.ts';

const SUBSCRIPTION_VIEWS = ['all', 'active', 'paused', 'past-due', 'cancelled'] as const;
type SubscriptionView = (typeof SUBSCRIPTION_VIEWS)[number];
const SUBSCRIPTION_SOURCES = ['checkout', 'manual', 'move'] as const;

export function SubscriptionsList({ creating, onNew, onClosed }: { creating: boolean; onNew: () => void; onClosed: () => void }) {
  const { t, format } = useApp();
  const act = useAct();
  const money = useMoney();
  const localDate = useLocalDate();
  const priceLabel = usePriceLabel();
  const providerOptions = useProviderOptions();
  const providerName = (id: string | null) => (id ? (providerOptions.find((p) => p.value === id)?.label ?? id) : '—');
  const [view, setView] = useState<SubscriptionView>('all');
  const [openId, setOpenId] = useState<string | null>(null);
  const [cancelling, setCancelling] = useState<SubscriptionRow | null>(null);
  const [busy, setBusy] = useState(false);
  const state = useListState(view);
  const { filters } = state;
  const source = SUBSCRIPTION_SOURCES.find((s) => s === filters['source']);
  const list = useToolQuery('payments.subscriptions.list', {
    ...state.input,
    ...(view !== 'all' ? { status: view } : {}),
    ...(source ? { source } : {}),
    ...(filters['provider'] ? { provider: filters['provider'] } : {}),
  });
  const buyers = useContactPage((list.data?.subscriptions ?? []).map((s) => s.contactId));
  const pausing = usePauseOrResume();
  const cancelAtEnd = (id: string) => void act({ tool: 'payments.subscriptions.cancel', input: { id, at: 'period-end' }, done: () => t('money.subscription.cancelling'), refresh: PAYMENT_READS });
  const keep = useKeepSubscription();
  const cancelNow = async () => {
    if (!cancelling) return;
    setBusy(true);
    await act({ tool: 'payments.subscriptions.cancel', input: { id: cancelling.id, at: 'now' }, done: () => t('money.subscription.cancelled'), refresh: PAYMENT_READS, undoable: false });
    setBusy(false);
    setCancelling(null);
  };
  const segments = SUBSCRIPTION_VIEWS.map((v) => ({ id: v, label: v === 'all' ? t('money.payments.all') : t(`money.status.${v}` as MessageKey) }));
  const filtered = view !== 'all' || state.narrowed;
  const opened = list.data?.subscriptions.find((s) => s.id === openId) ?? null;
  const open = (id: string) => setOpenId(id);
  const amountOf = (s: SubscriptionRow) => {
    if (!s.unitAmount) return '—';
    const each = { amountMicros: Number(BigInt(s.unitAmount.amountMicros) * BigInt(s.quantity)), currency: s.unitAmount.currency };
    return s.recurring ? priceLabel({ id: s.priceId, amount: each, recurring: s.recurring, active: true }) : money(each);
  };
  return (
    <>
      <ListCard
        label={t('money.payments.filters')}
        toolbar={
          <>
            <Segments label={t('money.payments.status')} segments={segments} value={view} onChange={setView} testId="subscriptions-view" />
            <DateRange value={state.range} onChange={state.setRange} testId="subscriptions-dates" />
            <FilterPopover
              filters={[
                { id: 'source', label: t('money.orderPanel.source'), options: SUBSCRIPTION_SOURCES.map((s) => ({ value: s, label: t(`money.subscription.source.${s}` as MessageKey) })) },
                ...(providerOptions.length > 1 ? [{ id: 'provider', label: t('money.transactionPanel.provider'), options: providerOptions }] : []),
              ]}
              value={filters}
              onChange={state.setFilters}
              testId="subscriptions-filters"
            />
            <SearchBox label={t('money.subscription.search')} onSearch={state.setQuery} testId="subscriptions-search" />
          </>
        }
      >
        <ListBody
          query={list}
          empty={(d) => d.subscriptions.length === 0}
          icon={Repeat}
          emptyTitle={filtered ? t('money.payments.noMatch') : t('money.subscription.empty')}
          emptyAction={filtered ? undefined : <IfMay tool="payments.invoices.create"><Button variant="primary" onClick={onNew}>{t('money.subscription.new')}</Button></IfMay>}
          testId="subscriptions"
        >
          {(d) => (
            <Table phone={[1, 3, 8, 9]} data-testid="subscriptions-table">
              <TableHeader>
                <TableRow>
                  <TableHead>{t('money.invoice.contact')}</TableHead>
                  <TableHead {...state.sortOf('productName')}>{t('money.subscription.product')}</TableHead>
                  <TableHead className="text-end" {...state.sortOf('amount')}>
                    {t('money.invoice.amount')}
                  </TableHead>
                  <TableHead>{t('money.transactionPanel.provider')}</TableHead>
                  <TableHead>{t('money.orderPanel.source')}</TableHead>
                  <TableHead {...state.sortOf('createdAt')}>{t('money.subscription.created')}</TableHead>
                  <TableHead {...state.sortOf('currentPeriodEnd')}>{t('money.subscription.renews')}</TableHead>
                  <TableHead {...state.sortOf('status')}>{t('money.payments.status')}</TableHead>
                  <TableHead className="w-12">
                    <span className="sr-only">{t('money.payments.actions')}</span>
                  </TableHead>
                </TableRow>
              </TableHeader>
              <TableBody>
                {d.subscriptions.map((s) => (
                  <TableRow
                    key={s.id}
                    tabIndex={0}
                    className="cursor-pointer"
                    onClick={() => open(s.id)}
                    onKeyDown={(e) => {
                      if (e.key === 'Enter') open(s.id);
                    }}
                    data-testid={`subscription-row-${s.id}`}
                  >
                    <TableCell>
                      <ContactLabel id={s.contactId} row={buyers.rows.get(s.contactId)} loading={buyers.loading} />
                    </TableCell>
                    <TableCell>{s.productName ? <span className="text-text">{s.productName}</span> : <span className="text-text-muted">{t('money.subscription.productGone')}</span>}</TableCell>
                    <TableCell className="text-end">
                      <span className="flex flex-col items-end">
                        <Mono>{amountOf(s)}</Mono>
                        {s.couponCode ? (
                          <span className="text-small text-text-muted" data-testid="subscription-coupon">
                            {t('money.subscription.withCoupon', { code: s.couponCode })}
                          </span>
                        ) : null}
                      </span>
                    </TableCell>
                    <TableCell>{providerName(s.provider)}</TableCell>
                    <TableCell>{t(`money.subscription.source.${s.source}` as MessageKey)}</TableCell>
                    <TableCell>{format.date(new Date(s.createdAt))}</TableCell>
                    <TableCell>{s.status === 'cancelled' ? '—' : s.status === 'paused' && s.resumesOn ? t('money.subscription.resumesOn', { date: localDate(s.resumesOn) }) : format.date(new Date(s.currentPeriodEnd))}</TableCell>
                    <TableCell>
                      <span className="flex flex-wrap items-center gap-1.5">
                        <Badge tone={TONE[subscriptionStatus(s)] ?? 'neutral'}>{t(`money.status.${subscriptionStatus(s)}` as MessageKey)}</Badge>
                        {s.cancelAtPeriodEnd ? <span className="text-small whitespace-normal text-text-muted">{t('money.subscription.endsAtPeriodEnd')}</span> : null}
                        {s.status === 'paused' && s.resumesOn ? <span className="text-small whitespace-normal text-text-muted md:hidden">{t('money.subscription.resumesOn', { date: localDate(s.resumesOn) })}</span> : null}
                      </span>
                    </TableCell>
                    <TableCell onClick={(e) => e.stopPropagation()} onKeyDown={(e) => e.stopPropagation()}>
                      {s.status !== 'cancelled' ? (
                        <Menu>
                          <MenuTrigger asChild>
                            <Button size="icon-sm" variant="ghost" aria-label={t('money.subscription.menu')}>
                              <MoreHorizontal className="size-icon-sm" />
                            </Button>
                          </MenuTrigger>
                          <MenuContent>
                            <MenuItem onSelect={() => open(s.id)}>{t('money.subscriptionPanel.open')}</MenuItem>
                            {s.cancelAtPeriodEnd ? null : <MenuItem onSelect={() => pausing.ask(s)}>{t(s.status === 'paused' ? 'money.subscription.resume' : 'money.subscription.pause')}</MenuItem>}
                            {!s.cancelAtPeriodEnd ? <MenuItem onSelect={() => cancelAtEnd(s.id)}>{t('money.subscription.cancelAtEnd')}</MenuItem> : s.movedToId === null ? <IfMay tool="activity-log.undo"><MenuItem onSelect={() => void keep(s.id)} data-testid="subscription-menu-keep">{t('money.subscription.keep')}</MenuItem></IfMay> : null}
                            <MenuItem onSelect={() => setCancelling(s)} data-testid="subscription-menu-cancel-now">
                              {t('money.subscription.cancelNow')}
                            </MenuItem>
                          </MenuContent>
                        </Menu>
                      ) : null}
                    </TableCell>
                  </TableRow>
                ))}
              </TableBody>
            </Table>
          )}
        </ListBody>
        <Pager page={state.pages.page} nextCursor={list.data?.cursor} onNext={state.pages.next} onPrevious={state.pages.previous} testId="subscriptions-pager" />
      </ListCard>
      {pausing.dialogs}
      <SubscriptionPanel subscription={opened} onClose={() => setOpenId(null)} />
      <AddSubscriptionDialog open={creating} onClose={onClosed} />
      <ConfirmDialog
        open={cancelling !== null}
        title={t('money.subscriptionPanel.cancelNowTitle')}
        description={t('money.subscriptionPanel.cancelNowDescription')}
        confirm={t('money.subscription.cancelNow')}
        keep={t('money.subscriptionPanel.keep')}
        busy={busy}
        onConfirm={() => void cancelNow()}
        onClose={() => setCancelling(null)}
        testId="subscription-cancel-now-confirm"
      />
    </>
  );
}

const TRANSACTION_KINDS = ['all', 'payment', 'refund', 'payout'] as const;
type TransactionKind = (typeof TRANSACTION_KINDS)[number];
type Listed = ToolOutput<'payments.transactions.list'>['transactions'][number];
const TRANSACTION_STATUSES = ['succeeded', 'processing', 'pending', 'failed', 'taken-back'] as const;
const TRANSACTION_METHODS = ['card', 'apple-pay', 'google-pay', 'bank-debit', 'bank-transfer', 'cash', 'card-in-person', 'check', 'gift-card', 'other'] as const;
const REFUND_TOOLS = ['payments.refunds.create'];
const TRANSACTION_SOURCES = ['invoice', 'payment-link', 'checkout', 'subscription', 'direct', 'import', 'payout'] as const;
type TransactionSource = (typeof TRANSACTION_SOURCES)[number] | 'account-sale';

export function useProviderOptions(): { value: string; label: string }[] {
  const providers = useToolQuery('payments.providers.list', {});
  return (providers.data?.providers ?? []).map((p) => ({ value: p.id, label: p.title }));
}

export function TransactionsList({ subAccountId }: { subAccountId: string }) {
  const { t, format } = useApp();
  const money = useMoney();
  const providerOptions = useProviderOptions();
  const providerName = (id: string | null) => (id ? (providerOptions.find((p) => p.value === id)?.label ?? id) : '—');
  const [refunding, setRefunding] = useState<string | null>(null);
  const { may, probe } = useMay(REFUND_TOOLS, { failedIsNone: true });
  const mayRefund = may?.has('payments.refunds.create') === true;
  const [opened, setOpened] = useState<Listed | null>(null);
  const [kind, setKind] = useState<TransactionKind>('all');
  const state = useListState(kind);
  const { filters } = state;
  const status = TRANSACTION_STATUSES.find((s) => s === filters['status']);
  const source = TRANSACTION_SOURCES.find((s) => s === filters['source']);
  const paidByWord = usePaidByWord();
  const ownNames = useToolQuery('payments.manual-methods.get', {}).data?.ownNames ?? [];
  const shown = {
    ...state.shown,
    ...(kind !== 'all' ? { kind } : {}),
    ...(status ? { status } : {}),
    ...(filters['method'] ? { method: filters['method'] } : {}),
    ...(source ? { source } : {}),
    ...(filters['provider'] ? { provider: filters['provider'] } : {}),
  };
  const list = useToolQuery('payments.transactions.list', { ...state.input, ...shown });
  const buyers = useContactPage((list.data?.transactions ?? []).flatMap((x) => (x.contactId ? [x.contactId] : [])));
  const segments = TRANSACTION_KINDS.map((k) => ({ id: k, label: k === 'all' ? t('money.payments.all') : t(`money.transaction.kinds.${k}` as MessageKey) }));
  const filtered = kind !== 'all' || state.narrowed;
  const sourceWord = (s: TransactionSource) => t(`money.transaction.sourceKind.${s}` as MessageKey);
  return (
    <>
      <ListCard
        label={t('money.payments.filters')}
        toolbar={
          <>
            <Segments label={t('money.transaction.kind')} segments={segments} value={kind} onChange={setKind} testId="transactions-kind" />
            <DateRange value={state.range} onChange={state.setRange} testId="transactions-dates" />
            <FilterPopover
              filters={[
                { id: 'status', label: t('money.payments.status'), options: TRANSACTION_STATUSES.map((s) => ({ value: s, label: t(`money.status.${s}` as MessageKey) })) },
                { id: 'method', label: t('money.transaction.paymentMode'), options: [...TRANSACTION_METHODS.map((m) => ({ value: m, label: t(`money.method.${m}` as MessageKey) })), ...ownNames.map((name) => ({ value: name, label: name }))] },
                { id: 'source', label: t('money.transaction.sourceType'), options: TRANSACTION_SOURCES.map((s) => ({ value: s, label: sourceWord(s) })) },
                ...(providerOptions.length > 1 ? [{ id: 'provider', label: t('money.transactionPanel.provider'), options: providerOptions }] : []),
              ]}
              value={filters}
              onChange={state.setFilters}
              testId="transactions-filters"
            />
            <SearchBox label={t('money.transaction.search')} onSearch={state.setQuery} testId="transactions-search" />
            <ExportButton tool="payments.transactions.export" input={shown} testId="transactions-export" />
          </>
        }
      >
        <ListBody
          query={list}
          empty={(d) => d.transactions.length === 0}
          icon={ArrowLeftRight}
          emptyTitle={filtered ? t('money.payments.noMatch') : t('money.transaction.empty')}
          testId="transactions"
        >
          {(d) => (
            <Table phone={[1, 7, 8]} data-testid="transactions-table">
              <TableHeader>
                <TableRow>
                  <TableHead>{t('money.invoice.contact')}</TableHead>
                  <TableHead>{t('money.transaction.kind')}</TableHead>
                  <TableHead>{t('money.transactionPanel.provider')}</TableHead>
                  <TableHead {...state.sortOf('method')}>{t('money.invoice.method')}</TableHead>
                  <TableHead>{t('money.transaction.source')}</TableHead>
                  <TableHead {...state.sortOf('at')}>{t('money.transaction.date')}</TableHead>
                  <TableHead className="text-end" {...state.sortOf('amount')}>
                    {t('money.invoice.amount')}
                  </TableHead>
                  <TableHead {...state.sortOf('status')}>{t('money.payments.status')}</TableHead>
                  <TableHead className="w-28">
                    <span className="sr-only">{t('money.payments.actions')}</span>
                  </TableHead>
                </TableRow>
              </TableHeader>
              <TableBody>
                {d.transactions.map((x) => (
                  <TableRow
                    key={x.id}
                    className="cursor-pointer"
                    {...openRowDetails(() => setOpened(x))}
                    data-testid={`transaction-row-${x.id}`}
                  >
                    <TableCell>
                      <ContactLabel id={x.contactId} row={x.contactId ? buyers.rows.get(x.contactId) : undefined} loading={buyers.loading} />
                    </TableCell>
                    <TableCell>{t(`money.transaction.${x.kind}` as MessageKey)}</TableCell>
                    <TableCell>{providerName(x.provider)}</TableCell>
                    <TableCell>{paidByWord(x)}</TableCell>
                    <TableCell>
                      {x.invoiceId ? (
                        <Link className="text-text-accent hover:underline" onClick={(e) => e.stopPropagation()} to="/s/$subAccountId/payments/invoices/$invoiceId" params={{ subAccountId, invoiceId: x.invoiceId }}>
                          {t('money.transaction.invoice')}
                        </Link>
                      ) : (
                        sourceWord(x.source)
                      )}
                    </TableCell>
                    <TableCell>{format.dateTime(new Date(x.at))}</TableCell>
                    <TableCell className="text-end">
                      <span className="flex flex-col items-end">
                        <Mono className={x.kind === 'payment' ? 'text-text' : 'text-text-secondary'}>{x.kind === 'refund' || x.kind === 'payout' ? `−${money(x.amount)}` : money(x.amount)}</Mono>
                        {x.tip && x.tip.amountMicros > 0 ? (
                          <span className="text-small text-text-muted" data-testid={`transaction-tip-${x.id}`}>
                            {t('money.transaction.tipIncluded', { amount: money(x.tip) })}
                          </span>
                        ) : null}
                        {x.fee && x.fee.amountMicros > 0 ? (
                          <span className="text-small text-text-muted" data-testid={`transaction-fee-${x.id}`}>
                            {t('money.transaction.feeIncluded', { amount: money(x.fee) })}
                          </span>
                        ) : null}
                        {x.refunded && x.refunded.amountMicros > 0 ? <span className="text-small text-text-muted">{t('money.orderPanel.refunded', { amount: money(x.refunded) })}</span> : null}
                      </span>
                    </TableCell>
                    <TableCell>
                      <span className="flex flex-wrap items-center gap-1.5">
                        <Badge tone={TONE[shownStatus(x)] ?? 'neutral'}>{t(`money.status.${shownStatus(x)}` as MessageKey)}</Badge>
                        {x.dispute ? <Badge tone={x.dispute.status === 'won' ? 'success' : x.dispute.status === 'closed' ? 'neutral' : x.dispute.status === 'inquiry' ? 'warning' : 'danger'}>{t(`money.transactionPanel.dispute.${x.dispute.status}` as MessageKey)}</Badge> : null}
                      </span>
                    </TableCell>
                    <TableCell className="text-end" onClick={(e) => e.stopPropagation()} onKeyDown={(e) => e.stopPropagation()}>
                      {mayRefund && x.kind === 'payment' && x.status === 'succeeded' && x.refundable !== null && x.refundable.amountMicros > 0 ? (
                        <Button size="sm" onClick={() => setRefunding(x.id)} data-testid={`refund-${x.id}`}>
                          <Icon icon={Undo2} size="sm" />
                          {t('money.refund.action')}
                        </Button>
                      ) : null}
                    </TableCell>
                  </TableRow>
                ))}
              </TableBody>
            </Table>
          )}
        </ListBody>
        <Pager page={state.pages.page} nextCursor={list.data?.cursor} onNext={state.pages.next} onPrevious={state.pages.previous} testId="transactions-pager" />
      </ListCard>
      <TransactionPanel transaction={opened} onClose={() => setOpened(null)} onRefund={setRefunding} />
      {probe}
      <RefundDialog paymentId={refunding} onClose={() => setRefunding(null)} />
    </>
  );
}
