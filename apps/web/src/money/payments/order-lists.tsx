// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, Icon, Mono, Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from '@mados/ui';
import { addressLines } from '@mados/shared';
import { Copy, PackageCheck, ShoppingBag, ShoppingCart } from 'lucide-react';
import { useState } from 'react';
import { useToolQuery } from '../../api/api-context.tsx';
import { useApp } from '../../app-context.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { useToast } from '../../shell/toasts.tsx';
import { useContactPage } from '../../shared/contact-page.ts';
import { useCountryName } from '../../shared/country-picker.tsx';
import { FormAnswers } from '../../records/page/form-answers.tsx';
import { useMay } from '../../shared/may.tsx';
import { ContactLabel, useLocalDate, useMoney } from '../common.tsx';
import { DateRange, ExportButton, FilterPopover, ListBody, ListCard, openRowDetails, PAGE_SIZE, SearchBox, Segments, useListState } from './list-parts.tsx';
import { Pager, useCursorPages } from '../../shared/pages.tsx';
import { leftToSend, OrderPanel, useFulfilmentWord, useOrderSource } from './order-panel.tsx';
import { TONE } from './types.ts';

const ORDER_STATUSES = ['unpaid', 'paid', 'partly-refunded', 'refunded'] as const;
const ORDER_TOOLS = ['payments.orders.fulfil', 'payments.orders.export'];
const ORDER_FULFILMENTS = ['unfulfilled', 'partial', 'fulfilled', 'nothing-to-send'] as const;

export function OrdersList() {
  const { t, format } = useApp();
  const money = useMoney();
  const fulfilmentWord = useFulfilmentWord();
  const { may, probe } = useMay(ORDER_TOOLS, { failedIsNone: true });
  const sourceWord = useOrderSource();
  const day = useLocalDate();
  const countryName = useCountryName();
  const [openId, setOpenId] = useState<string | null>(null);
  const state = useListState();
  const { filters } = state;
  const status = ORDER_STATUSES.find((s) => s === filters['status']);
  const fulfilment = ORDER_FULFILMENTS.find((s) => s === filters['fulfilment']);
  const shown = { ...state.shown, ...(status ? { status } : {}), ...(fulfilment ? { fulfilment } : {}), ...(filters['source'] ? { source: filters['source'] } : {}), ...(filters['deliveryDay'] ? { deliveryDay: filters['deliveryDay'] } : {}) };
  const list = useToolQuery('payments.orders.list', { ...state.input, ...shown });
  const buyers = useContactPage((list.data?.orders ?? []).flatMap(o => o.contactId ? [o.contactId] : []));
  const opened = list.data?.orders.find((o) => o.id === openId) ?? null;
  const priced = !list.data?.orders.some((o) => o.total === null);
  const days = list.data?.orders.some((o) => o.delivery?.day) === true;
  return (
    <>
    <ListCard
      label={t('money.payments.filters')}
      toolbar={
        <>
          <DateRange value={state.range} onChange={state.setRange} testId="orders-dates" />
          <FilterPopover
            filters={[
              { id: 'deliveryDay', label: t('money.orderPanel.deliveryDay') },
              { id: 'status', label: t('money.payments.status'), options: ORDER_STATUSES.map((s) => ({ value: s, label: t(`money.status.${s}` as MessageKey) })) },
              { id: 'fulfilment', label: t('money.order.fulfilment'), options: ORDER_FULFILMENTS.map((s) => ({ value: s, label: t(`money.status.${s}` as MessageKey) })) },
              { id: 'source', label: t('money.orderPanel.source'), options: [{ value: 'upsell', label: t('money.orderPanel.fromUpsell') }] },
            ]}
            value={filters}
            onChange={state.setFilters}
            testId="orders-filters"
          />
          <SearchBox label={t('money.order.search')} onSearch={state.setQuery} testId="orders-search" />
          {may?.has('payments.orders.export') ? <ExportButton tool="payments.orders.export" input={shown} testId="orders-export" /> : null}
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
          <Table phone={days ? [2, 3, 8] : [2, 6, 7]} data-testid="orders-table">
            <TableHeader>
              <TableRow>
                <TableHead {...state.sortOf('number')}>{t('money.order.number')}</TableHead>
                <TableHead>{t('money.invoice.contact')}</TableHead>
                {days ? <TableHead>{t('money.orderPanel.delivery')}</TableHead> : null}
                <TableHead>{t('money.orderPanel.source')}</TableHead>
                <TableHead className="text-end">{t('money.checkout.items')}</TableHead>
                <TableHead {...state.sortOf('createdAt')}>{t('money.order.date')}</TableHead>
                {priced ? (
                  <TableHead className="text-end" {...state.sortOf('total')}>
                    {t('money.invoice.amount')}
                  </TableHead>
                ) : null}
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
                    <ContactLabel id={o.contactId} row={o.contactId ? buyers.rows.get(o.contactId) : undefined} loading={buyers.loading} unseen={o.delivery?.buyer} />
                  </TableCell>
                  {days ? (
                    <TableCell>
                      {o.delivery?.day ? (
                        <span className="flex w-36 flex-col py-1 whitespace-normal sm:w-56">
                          {day(o.delivery.day)}
                          <span className="text-small text-text-muted"><bdi>{[o.delivery.name, ...(o.delivery.address ? addressLines(o.delivery.address, countryName).slice(0, 2) : [])].filter(Boolean).join(', ')}</bdi></span>
                        </span>
                      ) : null}
                    </TableCell>
                  ) : null}
                  <TableCell>{sourceWord(o)}</TableCell>
                  <TableCell className="text-end">
                    <Mono>{format.number(o.lines.reduce((n, l) => n + l.quantity, 0))}</Mono>
                  </TableCell>
                  <TableCell>{format.dateTime(new Date(o.createdAt))}</TableCell>
                  {priced ? (
                    <TableCell className="text-end">
                      <Mono>{money(o.total)}</Mono>
                    </TableCell>
                  ) : null}
                  <TableCell>
                    <Badge tone={TONE[o.status] ?? 'neutral'}>{t(`money.status.${o.status}` as MessageKey)}</Badge>
                  </TableCell>
                  <TableCell>
                    <Badge tone={TONE[o.fulfilment] ?? 'neutral'}>{fulfilmentWord(o)}</Badge>
                  </TableCell>
                  <TableCell className="text-end" onClick={(e) => e.stopPropagation()} onKeyDown={(e) => e.stopPropagation()}>
                    {may?.has('payments.orders.fulfil') && o.lines.some((l) => leftToSend(l) > 0) ? (
                      <Button size="sm" onClick={() => setOpenId(o.id)}>
                        <Icon icon={PackageCheck} size="sm" />
                        {t(o.pickup ? 'money.order.markReady' : 'money.order.fulfil')}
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
    {probe}
    </>
  );
}

const CHECKOUT_FILTERS = ['abandoned', 'recovered'] as const;
const CHECKOUT_TOOLS = ['sites.submissions.of-contact'];

export function CheckoutsList() {
  const { t, format } = useApp();
  const money = useMoney();
  const toast = useToast();
  const [status, setStatus] = useState<(typeof CHECKOUT_FILTERS)[number]>('abandoned');
  const { may, probe } = useMay(CHECKOUT_TOOLS, { failedIsNone: true });
  const [answers, setAnswers] = useState<{ contactId: string; submissionId: string } | null>(null);
  const pages = useCursorPages(status);
  const list = useToolQuery('payments.checkouts.list', { status, limit: PAGE_SIZE, ...(pages.cursor ? { cursor: pages.cursor } : {}) });
  const buyers = useContactPage((list.data?.checkouts ?? []).flatMap((c) => (c.contactId ? [c.contactId] : [])));
  const copy = (url: string) =>
    void navigator.clipboard.writeText(url).then(
      () => toast({ message: t('money.checkout.copied') }),
      () => toast({ message: url }),
    );
  return (
    <>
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
          <Table phone={[1, 4, 5]} data-testid="checkouts-table">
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
              {d.checkouts.map((c, i) => {
                const left = c.status === 'abandoned' || c.status === 'failed';
                const { payUrl } = c;
                const answered = c.contactId && left && c.reference?.kind === 'sites.submission' && may?.has('sites.submissions.of-contact') ? { contactId: c.contactId, submissionId: c.reference.id } : null;
                return (
                <TableRow key={c.id ?? i} {...(answered ? { className: 'cursor-pointer', ...openRowDetails(() => setAnswers(answered)) } : {})} data-testid="checkout-row">
                  <TableCell>
                    <span className="flex flex-col py-1">
                      {c.contactId ? <ContactLabel id={c.contactId} row={buyers.rows.get(c.contactId)} loading={buyers.loading} /> : <span className="text-text-secondary">{c.email ?? c.phone ?? '—'}</span>}
                      {answered ? <span className="text-small text-text-accent">{t('money.checkout.answers')}</span> : null}
                    </span>
                  </TableCell>
                  <TableCell>{format.dateTime(new Date(c.createdAt))}</TableCell>
                  <TableCell className="text-end">
                    <Mono>{format.number(c.lines.reduce((n, l) => n + l.quantity, 0))}</Mono>
                  </TableCell>
                  <TableCell className="text-end">
                    <Mono>{money(c.total)}</Mono>
                  </TableCell>
                  <TableCell className="text-end" onClick={(e) => e.stopPropagation()} onKeyDown={(e) => e.stopPropagation()}>
                    {left && payUrl ? (
                      <Button size="sm" variant="ghost" onClick={() => copy(payUrl)} data-testid="checkout-copy-link">
                        <Icon icon={Copy} size="sm" />
                        {t('money.checkout.copyLink')}
                      </Button>
                    ) : left || c.status === status ? null : (
                      <Badge tone={TONE[c.status] ?? 'neutral'}>{t(`money.checkout.filter.${c.status}` as MessageKey)}</Badge>
                    )}
                  </TableCell>
                </TableRow>
                );
              })}
            </TableBody>
          </Table>
        )}
      </ListBody>
      <Pager page={pages.page} nextCursor={list.data?.cursor} onNext={pages.next} onPrevious={pages.previous} testId="checkouts-pager" />
    </ListCard>
    <FormAnswers contactId={answers?.contactId ?? ''} submissionId={answers?.submissionId ?? null} onClose={() => setAnswers(null)} />
    {probe}
    </>
  );
}
