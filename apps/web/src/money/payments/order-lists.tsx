// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, Icon, Mono, Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from '@mados/ui';
import { Copy, PackageCheck, ShoppingBag, ShoppingCart } from 'lucide-react';
import { useState } from 'react';
import { useToolQuery } from '../../api/api-context.tsx';
import { useApp } from '../../app-context.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { useToast } from '../../shell/toasts.tsx';
import { useContactPage } from '../../shared/contact-page.ts';
import { ContactLabel, ContactName, useAct, useMoney } from '../common.tsx';
import { DateRange, ExportButton, FilterPopover, ListBody, ListCard, openRowDetails, Pager, PAGE_SIZE, rangeInput, SearchBox, Segments, useCursorPages, useListState } from './list-parts.tsx';
import { OrderPanel, useOrderSource } from './order-panel.tsx';
import { PAYMENT_READS, TONE, type Order } from './types.ts';

const ORDER_STATUSES = ['unpaid', 'paid', 'partly-refunded', 'refunded'] as const;
const ORDER_FULFILMENTS = ['unfulfilled', 'partial', 'fulfilled'] as const;

export function OrdersList() {
  const { t, format } = useApp();
  const act = useAct();
  const money = useMoney();
  const sourceWord = useOrderSource();
  const [openId, setOpenId] = useState<string | null>(null);
  const state = useListState();
  const { filters } = state;
  const status = ORDER_STATUSES.find((s) => s === filters['status']);
  const fulfilment = ORDER_FULFILMENTS.find((s) => s === filters['fulfilment']);
  const list = useToolQuery('payments.orders.list', { ...state.input, ...(status ? { status } : {}), ...(fulfilment ? { fulfilment } : {}), ...(filters['source'] ? { source: filters['source'] } : {}) });
  const buyers = useContactPage((list.data?.orders ?? []).flatMap(o => o.contactId ? [o.contactId] : []));
  const opened = list.data?.orders.find((o) => o.id === openId) ?? null;
  const fulfil = (o: Order) =>
    void act({
      tool: 'payments.orders.fulfil',
      input: { id: o.id, lines: o.lines.filter((l) => l.quantity > l.fulfilled).map((l) => ({ lineId: l.id, quantity: l.quantity - l.fulfilled })) },
      done: () => t('money.order.fulfilled', { number: o.number }),
      refresh: PAYMENT_READS,
      undoable: false,
    });
  return (
    <>
    <ListCard
      label={t('money.payments.filters')}
      toolbar={
        <>
          <DateRange value={state.range} onChange={state.setRange} testId="orders-dates" />
          <FilterPopover
            filters={[
              { id: 'status', label: t('money.payments.status'), options: ORDER_STATUSES.map((s) => ({ value: s, label: t(`money.status.${s}` as MessageKey) })) },
              { id: 'fulfilment', label: t('money.order.fulfilment'), options: ORDER_FULFILMENTS.map((s) => ({ value: s, label: t(`money.status.${s}` as MessageKey) })) },
              { id: 'source', label: t('money.orderPanel.source'), options: [{ value: 'upsell', label: t('money.orderPanel.fromUpsell') }] },
            ]}
            value={filters}
            onChange={state.setFilters}
            testId="orders-filters"
          />
          <SearchBox label={t('money.order.search')} onSearch={state.setQuery} testId="orders-search" />
          <ExportButton tool="payments.orders.export" input={rangeInput(state.range)} testId="orders-export" />
        </>
      }
    >
      <ListBody
        query={list}
        empty={(d) => d.orders.length === 0}
        icon={ShoppingBag}
        emptyTitle={state.narrowed ? t('money.payments.noMatch') : t('money.order.empty')}
        testId="orders"
      >
        {(d) => (
          <Table data-testid="orders-table">
            <TableHeader>
              <TableRow>
                <TableHead {...state.sortOf('number')}>{t('money.order.number')}</TableHead>
                <TableHead>{t('money.invoice.contact')}</TableHead>
                <TableHead>{t('money.orderPanel.source')}</TableHead>
                <TableHead className="text-end">{t('money.checkout.items')}</TableHead>
                <TableHead {...state.sortOf('createdAt')}>{t('money.order.date')}</TableHead>
                <TableHead className="text-end" {...state.sortOf('total')}>
                  {t('money.invoice.amount')}
                </TableHead>
                <TableHead {...state.sortOf('status')}>{t('money.payments.status')}</TableHead>
                <TableHead {...state.sortOf('fulfilment')}>{t('money.order.fulfilment')}</TableHead>
                <TableHead className="w-36">
                  <span className="sr-only">{t('money.payments.actions')}</span>
                </TableHead>
              </TableRow>
            </TableHeader>
            <TableBody>
              {d.orders.map((o) => (
                <TableRow
                  key={o.id}
                  className="cursor-pointer"
                  {...openRowDetails(() => setOpenId(o.id))}
                  data-testid={`order-row-${o.number}`}
                >
                  <TableCell>
                    <Mono className="text-text">{o.number}</Mono>
                  </TableCell>
                  <TableCell>
                    <ContactLabel id={o.contactId} row={o.contactId ? buyers.rows.get(o.contactId) : undefined} loading={buyers.loading} />
                  </TableCell>
                  <TableCell>{sourceWord(o)}</TableCell>
                  <TableCell className="text-end">
                    <Mono>{format.number(o.lines.reduce((n, l) => n + l.quantity, 0))}</Mono>
                  </TableCell>
                  <TableCell>{format.dateTime(new Date(o.createdAt))}</TableCell>
                  <TableCell className="text-end">
                    <Mono>{money(o.total)}</Mono>
                  </TableCell>
                  <TableCell>
                    <Badge tone={TONE[o.status] ?? 'neutral'}>{t(`money.status.${o.status}` as MessageKey)}</Badge>
                  </TableCell>
                  <TableCell>
                    <Badge tone={TONE[o.fulfilment] ?? 'neutral'}>{t(`money.status.${o.fulfilment}` as MessageKey)}</Badge>
                  </TableCell>
                  <TableCell className="text-end" onClick={(e) => e.stopPropagation()} onKeyDown={(e) => e.stopPropagation()}>
                    {o.fulfilment !== 'fulfilled' ? (
                      <Button size="sm" onClick={() => fulfil(o)}>
                        <Icon icon={PackageCheck} size="sm" />
                        {t('money.order.fulfil')}
                      </Button>
                    ) : null}
                  </TableCell>
                </TableRow>
              ))}
            </TableBody>
          </Table>
        )}
      </ListBody>
      <Pager page={state.pages.page} nextCursor={list.data?.cursor} onNext={state.pages.next} onPrevious={state.pages.previous} testId="orders-pager" />
    </ListCard>
    <OrderPanel order={opened} onClose={() => setOpenId(null)} />
    </>
  );
}

const CHECKOUT_FILTERS = ['abandoned', 'recovered'] as const;

export function CheckoutsList() {
  const { t, format } = useApp();
  const money = useMoney();
  const toast = useToast();
  const [status, setStatus] = useState<(typeof CHECKOUT_FILTERS)[number]>('abandoned');
  const pages = useCursorPages(status);
  const list = useToolQuery('payments.checkouts.list', { status, limit: PAGE_SIZE, ...(pages.cursor ? { cursor: pages.cursor } : {}) });
  const copy = (url: string) =>
    void navigator.clipboard.writeText(url).then(
      () => toast({ message: t('money.checkout.copied') }),
      () => toast({ message: url }),
    );
  return (
    <ListCard
      label={t('money.payments.filters')}
      toolbar={
        <>
          <Segments label={t('money.payments.status')} segments={CHECKOUT_FILTERS.map((s) => ({ id: s, label: t(`money.checkout.filter.${s}` as MessageKey) }))} value={status} onChange={setStatus} testId="checkouts" />
          <span className="ms-auto">
            <ExportButton tool="payments.checkouts.export" input={{ status }} testId="checkouts-export" />
          </span>
        </>
      }
    >
      <ListBody query={list} empty={(d) => d.checkouts.length === 0} icon={ShoppingCart} emptyTitle={t('money.checkout.empty')} testId="checkouts">
        {(d) => (
          <Table data-testid="checkouts-table">
            <TableHeader>
              <TableRow>
                <TableHead>{t('money.invoice.contact')}</TableHead>
                <TableHead>{t('money.order.date')}</TableHead>
                <TableHead className="text-end">{t('money.checkout.items')}</TableHead>
                <TableHead className="text-end">{t('money.invoice.amount')}</TableHead>
                <TableHead className="w-28">
                  <span className="sr-only">{t('money.payments.actions')}</span>
                </TableHead>
              </TableRow>
            </TableHeader>
            <TableBody>
              {d.checkouts.map((c) => (
                <TableRow key={c.id} data-testid="checkout-row">
                  <TableCell>{c.contactId ? <ContactName id={c.contactId} /> : <span className="text-text-secondary">{c.email ?? c.phone ?? '—'}</span>}</TableCell>
                  <TableCell>{format.dateTime(new Date(c.createdAt))}</TableCell>
                  <TableCell className="text-end">
                    <Mono>{format.number(c.lines.reduce((n, l) => n + l.quantity, 0))}</Mono>
                  </TableCell>
                  <TableCell className="text-end">
                    <Mono>{money(c.total)}</Mono>
                  </TableCell>
                  <TableCell className="text-end">
                    {c.status === 'abandoned' ? (
                      <Button size="sm" variant="ghost" onClick={() => copy(c.payUrl)} data-testid="checkout-copy-link">
                        <Icon icon={Copy} size="sm" />
                        {t('money.checkout.copyLink')}
                      </Button>
                    ) : c.status === status ? null : (
                      <Badge tone={TONE[c.status] ?? 'neutral'}>{t(`money.checkout.filter.${c.status}` as MessageKey)}</Badge>
                    )}
                  </TableCell>
                </TableRow>
              ))}
            </TableBody>
          </Table>
        )}
      </ListBody>
      <Pager page={pages.page} nextCursor={list.data?.cursor} onNext={pages.next} onPrevious={pages.previous} testId="checkouts-pager" />
    </ListCard>
  );
}
