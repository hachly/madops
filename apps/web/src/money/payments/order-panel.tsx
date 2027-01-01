// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, Checkbox, FieldRow, Icon, Input, Label, Mono, Notice, Sheet, SheetContent, Skeleton, Table, TableBody, TableCell, TableHead, TableHeader, TableRow, Textarea } from '@mados/ui';
import { PackageCheck, Pencil, Plus, Printer, Undo2 } from 'lucide-react';
import { useEffect, useState } from 'react';
import { createPortal } from 'react-dom';
import { useParams } from '@tanstack/react-router';
import { FormDialog } from '../../account/parts.tsx';
import { useToolQuery } from '../../api/api-context.tsx';
import { useBootSession } from '../../api/boot.ts';
import type { ToolOutput } from '../../api/tools.generated.ts';
import type { ToolCallError } from '../../api/tools.ts';
import { useApp } from '../../app-context.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { displayPhone } from '@mados/shared/phone';
import { AddressText } from '../../messaging/settings/details.tsx';
import { AddressFields, addressOf, draftOf, useNoAddress } from '../../messaging/settings/address-fields.tsx';
import { paidBy, PaidBySelect } from '../../shared/paid-by.tsx';
import { addMicros } from '../../i18n/format.ts';
import { useBusinessToday } from '../../shared/business-zone.ts';
import { IfMay } from '../../shared/may.tsx';
import { ContactName, useAct, useDayInWords, useLocalDate, useMoney } from '../common.tsx';
import { SendGiftCard, useGiftCardSent } from './gift-card-send.tsx';
import { ConfirmDialog, DetailList, DetailRow } from './list-parts.tsx';
import { leftOf, RefundDialog, useAccountName } from './transaction-panel.tsx';
import { PAYMENT_READS, taxIncluded, TONE } from './types.ts';

export type OrderRow = ToolOutput<'payments.orders.list'>['orders'][number];

export function useOrderSource(): (o: Pick<OrderRow, 'source' | 'imported'>) => string {
  const { t } = useApp();
  return (o) => (o.source === 'upsell' ? t('money.orderPanel.fromUpsell') : o.imported ? (o.source ?? t('money.orderPanel.fromImport')) : t('money.orderPanel.fromCheckout'));
}

export function useFulfilmentWord(): (o: Pick<OrderRow, 'fulfilment' | 'pickup'>) => string {
  const { t } = useApp();
  return (o) => t(o.pickup && o.fulfilment === 'partial' ? 'money.order.partlyReady' : o.pickup && o.fulfilment === 'fulfilled' ? 'money.order.ready' : `money.status.${o.fulfilment}`);
}

export const leftToSend = (l: OrderRow['lines'][number]) => (l.giftCard || l.booking ? 0 : Math.max(0, l.quantity - l.refunded - l.fulfilled));

export function OrderPanel({ order, onClose }: { order: OrderRow | null; onClose: () => void }) {
  const { t, format } = useApp();
  const sourceWord = useOrderSource();
  const fulfilmentWord = useFulfilmentWord();
  const giftCardSent = useGiftCardSent();
  const money = useMoney();
  const [refunding, setRefunding] = useState<string | null>(null);
  const [printing, setPrinting] = useState(false);
  const [changing, setChanging] = useState(false);
  const [correcting, setCorrecting] = useState(false);
  const day = useLocalDate();
  const o = order;
  const recipient = o ? recipientOf(o) : null;
  const rateNow = o?.delivery?.rateNow;
  const rateWords = useRateWords();
  const priced = o?.total && o.tax && o.discount ? { total: o.total, tax: o.tax, discount: o.discount, subtotal: { amountMicros: addMicros(...o.lines.map((l) => l.total?.amountMicros ?? 0)), currency: o.total.currency } } : null;
  const taxed = priced !== null && taxIncluded(priced.subtotal.amountMicros, priced.discount.amountMicros, priced.tax.amountMicros, priced.total.amountMicros - (o?.shipping?.amountMicros ?? 0));
  return (
    <Sheet open={o !== null} onOpenChange={(next) => (next ? null : onClose())}>
      <SheetContent title={o ? t('money.orderPanel.title', { number: o.number }) : ''} {...(o ? { description: format.dateTime(new Date(o.createdAt)) } : {})} closeLabel={t('shell.close')} className="w-160" data-testid="order-panel">
        {o ? (
          <div className="flex flex-col gap-6">
            <div className="flex flex-wrap items-center gap-2">
              <Badge tone={TONE[o.status] ?? 'neutral'}>{t(`money.status.${o.status}` as MessageKey)}</Badge>
              <Badge tone={TONE[o.fulfilment] ?? 'neutral'}>{fulfilmentWord(o)}</Badge>
              {o.imported ? <Badge tone="neutral">{t('money.orderPanel.imported')}</Badge> : null}
              {o.fulfilment === 'nothing-to-send' || o.lines.every((l) => l.giftCard || l.booking) ? null : (
                <Button size="sm" className="ms-auto" onClick={() => setPrinting(true)} data-testid="order-packing-slip">
                  <Icon icon={Printer} size="sm" />
                  {t('money.packingSlip.print')}
                </Button>
              )}
              {printing ? <PackingSlip order={o} onPrinted={() => setPrinting(false)} /> : null}
            </div>
            {o.refundedAtProvider ? <Notice tone="info" title={t('money.orderPanel.outside', { amount: money(o.refundedAtProvider) })} data-testid="order-refunded-outside" /> : null}
            {rateNow ? (
              <Notice
                tone="warning"
                title={rateWords(rateNow, o)}
                data-testid="order-rate-now"
              />
            ) : null}
            <DetailList>
              <DetailRow label={t('money.invoice.contact')}>
                <ContactName id={o.contactId} unseen={o.delivery?.buyer} />
              </DetailRow>
              {o.email === undefined ? null : (
                <DetailRow label={t('money.checkout.email')} testId="order-email">
                  <span className="flex flex-wrap items-center gap-2">
                    <span className="min-w-0 wrap-anywhere">{o.email ?? '—'}</span>
                    {o.checkoutId && o.contactId ? (
                      <IfMay tool="payments.orders.update">
                        <Button size="sm" onClick={() => setCorrecting(true)} aria-label={t('money.orderPanel.changeEmail')} data-testid="order-email-change">
                          <Icon icon={Pencil} size="sm" />
                          {t('templates.picker.change')}
                        </Button>
                      </IfMay>
                    ) : null}
                  </span>
                </DetailRow>
              )}
              <DetailRow label={t('money.orderPanel.source')}>{sourceWord(o)}</DetailRow>
              <DetailRow label={t('money.orderPanel.delivery')}>
                <span className="flex flex-wrap items-center gap-2">
                  {o.pickup ? t('money.orderPanel.pickup') : (o.delivery?.rate ?? (o.shipping ? t('money.orderPanel.shipped') : '—'))}
                  {o.delivery && o.status !== 'refunded' && o.lines.some((l) => leftToSend(l) > 0) ? (
                    <IfMay tool="payments.orders.update">
                      <Button size="sm" onClick={() => setChanging(true)} aria-label={t('money.orderPanel.changeDelivery')} data-testid="order-delivery-change">
                        <Icon icon={Pencil} size="sm" />
                        {t('templates.picker.change')}
                      </Button>
                    </IfMay>
                  ) : null}
                </span>
              </DetailRow>
              {o.delivery?.day ? (
                <DetailRow label={t('money.orderPanel.deliveryDay')} testId="order-delivery-day">
                  {day(o.delivery.day)}
                </DetailRow>
              ) : null}
              {recipient ? (
                <DetailRow label={t('money.orderPanel.recipient')} testId="order-recipient">
                  <span className="flex flex-col">
                    {recipient.map((line) => (
                      <span key={line}><bdi>{line}</bdi></span>
                    ))}
                  </span>
                </DetailRow>
              ) : null}
              {o.delivery?.address ? (
                <DetailRow label={t('money.orderPanel.address')} testId="order-address">
                  <AddressText address={o.delivery.address} />
                </DetailRow>
              ) : null}
              {o.delivery?.note ? (
                <DetailRow label={t('money.orderPanel.card')} testId="order-card">
                  <span className="whitespace-pre-line">{o.delivery.note}</span>
                </DetailRow>
              ) : null}
              {!o.pickup && (o.trackings.length > 0 || o.lines.some((l) => l.fulfilled > 0)) ? (
                <DetailRow label={t('money.orderPanel.tracking')} testId="order-trackings">
                  <Trackings key={o.id} order={o} />
                </DetailRow>
              ) : null}
            </DetailList>
            <section className="flex flex-col gap-2">
              <h3 className="text-heading text-text">{t('money.orderPanel.items')}</h3>
              <Table data-testid="order-lines">
                <TableHeader>
                  <TableRow>
                    <TableHead>{t('money.orderPanel.item')}</TableHead>
                    <TableHead className="text-end">{t('money.lines.quantity')}</TableHead>
                    <TableHead className="text-end">{t(o.pickup ? 'money.orderPanel.readyCount' : 'money.orderPanel.sent')}</TableHead>
                    {priced ? (
                      <>
                        <TableHead className="text-end">{t('money.orderPanel.unit')}</TableHead>
                        <TableHead className="text-end">{t('money.invoice.amount')}</TableHead>
                      </>
                    ) : null}
                  </TableRow>
                </TableHeader>
                <TableBody>
                  {o.lines.map((l) => (
                    <TableRow key={l.id}>
                      <TableCell>
                        <span className="flex flex-col">
                          {l.description}
                          {l.trial ? <span className="text-small text-text-muted">{t('money.checkout.trial', { days: l.trial.days })}</span> : null}
                          {l.refunded > 0 ? (
                            <span className="text-small text-text-muted">
                              {t(l.restocked > 0 ? 'money.orderPanel.lineRestocked' : 'money.orderPanel.lineRefunded', { refunded: format.number(l.refunded), restocked: format.number(l.restocked) })}
                            </span>
                          ) : null}
                        </span>
                      </TableCell>
                      <TableCell className="text-end">
                        <Mono>{format.number(l.quantity)}</Mono>
                      </TableCell>
                      <TableCell className="text-end">
                        <Mono>{l.giftCard || l.booking ? '—' : format.number(l.fulfilled)}</Mono>
                      </TableCell>
                      {priced ? (
                        <>
                          <TableCell className="text-end">
                            <Mono>{money(l.unitAmount)}</Mono>
                          </TableCell>
                          <TableCell className="text-end">
                            <Mono>{money(l.total)}</Mono>
                          </TableCell>
                        </>
                      ) : null}
                    </TableRow>
                  ))}
                </TableBody>
              </Table>
              {priced ? (
                <dl className="flex flex-col items-end gap-1 pt-2" data-testid="order-totals">
                  {priced.subtotal.amountMicros !== priced.total.amountMicros ? <Total label={t('money.checkout.subtotal')} value={money(priced.subtotal)} /> : null}
                  {priced.discount.amountMicros > 0 ? <Total label={o.couponCode ? t('money.orderPanel.discountCode', { code: o.couponCode }) : t('money.orderPanel.discount')} value={`−${money(priced.discount)}`} /> : null}
                  {o.shipping ? <Total label={t('money.orderPanel.shipping')} value={money(o.shipping)} /> : null}
                  {priced.tax.amountMicros > 0 ? <Total label={t(taxed ? 'money.invoice.includesTax' : 'money.orderPanel.tax')} value={money(priced.tax)} /> : null}
                  <Total label={t('money.orderPanel.total')} value={money(priced.total)} strong />
                </dl>
              ) : null}
            </section>
            {o.giftCards.length > 0 ? (
              <section className="flex flex-col gap-2" data-testid="order-gift-cards">
                <h3 className="text-heading text-text">{t('money.payments.type.gift-cards')}</h3>
                {o.giftCards.map((g) => (
                  <div key={g.id} className="flex flex-wrap items-center gap-3 rounded-md border border-border p-3" data-testid="order-gift-card">
                    <div className="flex min-w-0 flex-1 flex-col">
                      <span className="flex flex-wrap items-center gap-2">
                        <Mono className="text-text">{t('money.gift.ending', { last4: g.last4 })}</Mono>
                        <ContactName id={g.contactId} />
                      </span>
                      <span className="text-small text-text-muted">
                        {[
                          g.balance.amountMicros > 0 ? t('money.gift.leftOf', { balance: money(g.balance), initial: money(g.initial) }) : t(g.refunded.amountMicros > 0 ? 'money.gift.refunded' : 'money.gift.spent'),
                          giftCardSent(g),
                        ]
                          .filter(Boolean)
                          .join(' · ')}
                      </span>
                    </div>
                    <SendGiftCard card={g} />
                  </div>
                ))}
              </section>
            ) : null}
            {o.paymentIds.length > 0 ? (
              <section className="flex flex-col gap-2">
                <h3 className="text-heading text-text">{t('money.orderPanel.payments')}</h3>
                {o.paymentIds.map((id) => (
                  <PaymentLine key={id} id={id} onRefund={() => setRefunding(id)} />
                ))}
              </section>
            ) : null}
            {o.status === 'unpaid' && o.paymentIds.length > 0 ? (
              <IfMay tool="payments.orders.mark-paid">
                <ByHand order={o} />
              </IfMay>
            ) : null}
            {o.lines.some((l) => leftToSend(l) > 0) ? (
              <IfMay tool="payments.orders.fulfil">
                <Fulfil key={`${o.id}:${o.status}:${String(o.lines.reduce((n, l) => n + leftToSend(l), 0))}`} order={o} />
              </IfMay>
            ) : null}
          </div>
        ) : null}
        <RefundDialog paymentId={refunding} onClose={() => setRefunding(null)} />
        {o && correcting ? <EmailDialog key={`${o.id}:email`} order={o} onClose={() => setCorrecting(false)} /> : null}
        {o && changing ? <DeliveryDialog key={o.id} order={o} onClose={() => setChanging(false)} /> : null}
      </SheetContent>
    </Sheet>
  );
}

type RateNow = NonNullable<NonNullable<OrderRow['delivery']>['rateNow']>;
type Differs = ({ code: 'rate' } & RateNow) | { code: 'day'; day: string; first: string; next: string | null } | { code: 'other-order'; number: string };

function useRateWords() {
  const { t } = useApp();
  const money = useMoney();
  return ({ name, price }: RateNow, { shipping }: OrderRow) =>
    name === null ? t('money.orderPanel.rateNone') : price && shipping ? t('money.orderPanel.rateNow', { name, price: money(price), paid: money(shipping) }) : t('money.orderPanel.rateOther', { name });
}

function useDiffersWords(order: OrderRow) {
  const { t } = useApp();
  const day = useDayInWords();
  const rateWords = useRateWords();
  const said = (x: Differs): string | null => {
    if (x.code === 'rate') return x.name === null ? rateWords(x, order) : `${rateWords(x, order)} ${t('money.orderPanel.nothingCharged')}`;
    if (x.code === 'other-order') return t('money.orderPanel.otherOrder', { number: x.number });
    if (x.day < x.first) return t('money.checkout.dayFrom', { date: day(x.first) });
    return x.next && x.next !== x.day ? t('money.checkout.dayClosed', { date: day(x.day), next: day(x.next) }) : null;
  };
  return (error: ToolCallError): readonly string[] => {
    const words = ((error.body.problems ?? []) as Differs[]).map(said).filter((line) => line !== null);
    return words.length > 0 && words.length === error.body.problems?.length ? words : [error.message];
  };
}

const intoView = (notice: HTMLElement | null) => notice?.scrollIntoView({ block: 'nearest' });

function EmailDialog({ order, onClose }: { order: OrderRow; onClose: () => void }) {
  const { t } = useApp();
  const act = useAct();
  const [had] = useState(order.email ?? '');
  const [email, setEmail] = useState(had);
  return (
    <FormDialog
      open
      title={t('money.orderPanel.changeEmail')}
      description={t('money.orderPanel.emailHelp')}
      submit={t('wallet.save')}
      disabled={email.trim() === '' || email.trim() === had}
      onClose={onClose}
      onSubmit={async () => {
        let refused: ToolCallError | null = null;
        await act({
          tool: 'payments.orders.update',
          input: { id: order.id, email: email.trim() },
          done: () => t('money.orderPanel.emailChanged'),
          refresh: PAYMENT_READS,
          onError: (caught) => {
            refused = caught;
            return true;
          },
        });
        return refused;
      }}
      fields={['email']}
      testId="order-email"
    >
      {(error) => (
        <FieldRow label={t('money.checkout.email')} htmlFor="order-email-to" error={error?.fieldMessage('email') ?? null}>
          <Input id="order-email-to" type="email" required autoFocus value={email} onChange={(e) => setEmail(e.target.value)} />
        </FieldRow>
      )}
    </FormDialog>
  );
}

function DeliveryDialog({ order, onClose }: { order: OrderRow; onClose: () => void }) {
  const { t } = useApp();
  const act = useAct();
  const today = useBusinessToday();
  const noAddress = useNoAddress();
  const differsWords = useDiffersWords(order);
  const [had] = useState({ name: order.delivery?.name ?? '', phone: order.delivery?.phone ?? '', day: order.delivery?.day ?? '', note: order.delivery?.note ?? '' });
  const [draft, setDraft] = useState(had);
  const [hadAddress] = useState(() => draftOf(order.delivery?.address ?? null, noAddress));
  const [place, setPlace] = useState(hadAddress);
  const [differs, setDiffers] = useState(false);
  const set = (key: keyof typeof had) => (value: string) => {
    setDraft({ ...draft, [key]: value });
    setDiffers(false);
  };
  const moved = JSON.stringify(place) !== JSON.stringify(hadAddress);
  const address = moved ? addressOf(place) : null;
  const delivery = {
    ...(draft.name.trim() !== had.name ? { name: draft.name.trim() } : {}),
    ...(draft.phone.trim() !== had.phone ? { phone: draft.phone.trim() } : {}),
    ...(draft.day && draft.day !== had.day ? { day: draft.day } : {}),
    ...(draft.note.trim() !== had.note ? { note: draft.note.trim() } : {}),
    ...(address ? { address } : {}),
  };
  return (
    <FormDialog
      open
      title={t('money.orderPanel.changeDelivery')}
      submit={t(differs ? 'shared.mergeFields.saveAnyway' : 'wallet.save')}
      disabled={Object.keys(delivery).length === 0 || (moved && address === null)}
      onClose={onClose}
      onSubmit={async () => {
        let refused: ToolCallError | null = null;
        await act({
          tool: 'payments.orders.update',
          input: { id: order.id, delivery, ...(differs ? { anyway: true } : {}) },
          done: () => t('money.orderPanel.deliveryChanged'),
          refresh: PAYMENT_READS,
          onError: (caught) => {
            refused = caught;
            setDiffers(caught.fieldMessage('anyway') !== null);
            return true;
          },
        });
        return refused;
      }}
      fields={['anyway']}
      testId="order-delivery"
    >
      {(error) => (
        <>
          <FieldRow label={t('money.orderPanel.recipient')} htmlFor="order-delivery-name">
            <Input id="order-delivery-name" value={draft.name} onChange={(e) => set('name')(e.target.value)} />
          </FieldRow>
          <FieldRow label={t('money.orderPanel.deliveryPhone')} htmlFor="order-delivery-phone">
            <Input id="order-delivery-phone" type="tel" value={draft.phone} onChange={(e) => set('phone')(e.target.value)} />
          </FieldRow>
          {order.pickup ? null : (
            <>
              <FieldRow label={t('money.orderPanel.deliveryDay')} htmlFor="order-delivery-on">
                <Input id="order-delivery-on" type="date" min={today} value={draft.day} onChange={(e) => set('day')(e.target.value)} />
              </FieldRow>
              <AddressFields
                id="order-delivery"
                label={t('money.orderPanel.address')}
                value={place}
                onChange={(next) => {
                  setPlace(next);
                  setDiffers(false);
                }}
              />
            </>
          )}
          <FieldRow label={t('money.orderPanel.card')} htmlFor="order-delivery-note">
            <Textarea id="order-delivery-note" value={draft.note} onChange={(e) => set('note')(e.target.value)} className="min-h-16" />
          </FieldRow>
          {differs && error ? (
            <div ref={intoView} className="scroll-mb-16">
              <Notice tone="warning" title={differsWords(error).map((line) => <span key={line} className="block">{line}</span>)} />
            </div>
          ) : null}
        </>
      )}
    </FormDialog>
  );
}

const recipientOf = ({ delivery }: OrderRow) => (delivery && (delivery.phone || delivery.name !== delivery.buyer) ? [delivery.name, delivery.phone && displayPhone(delivery.phone)].filter((line) => line !== null) : null);

function PackingSlip({ order, onPrinted }: { order: OrderRow; onPrinted: () => void }) {
  const { t, format } = useApp();
  const day = useLocalDate();
  const { delivery } = order;
  const { subAccountId } = useParams({ strict: false });
  const business = useBootSession().data?.subAccounts.find((x) => x.id === subAccountId)?.name;
  useEffect(() => {
    window.addEventListener('afterprint', onPrinted);
    window.print();
    return () => window.removeEventListener('afterprint', onPrinted);
  }, []);
  const partly = order.lines.some((l) => leftToSend(l) > 0);
  const lines = order.lines.filter((l) => !l.giftCard && !l.booking).map((l) => ({ ...l, count: partly ? leftToSend(l) : l.quantity - l.refunded })).filter((l) => l.count > 0);
  return createPortal(
    <article className="print-only" data-testid="packing-slip">
      <header>
        <strong>{business}</strong>
        <h1>{t('money.packingSlip.title')}</h1>
        <p>{t('money.packingSlip.order', { number: order.number, date: format.date(new Date(order.createdAt)) })}</p>
      </header>
      <section>
        <h2>{t(order.pickup ? 'money.packingSlip.pickup' : 'money.packingSlip.to')}</h2>
        <address>
          {delivery?.name ?? <ContactName id={order.contactId} />}
          {delivery?.address ? <AddressText address={delivery.address} /> : null}
          {delivery?.phone ? <div><bdi>{displayPhone(delivery.phone)}</bdi></div> : null}
        </address>
        {delivery?.day ? <p>{t('money.packingSlip.day', { date: day(delivery.day) })}</p> : null}
        {order.pickup || !delivery?.rate ? null : <p>{delivery.rate}</p>}
      </section>
      {delivery?.note ? (
        <section>
          <h2>{t('money.orderPanel.card')}</h2>
          <p className="whitespace-pre-line">{delivery.note}</p>
        </section>
      ) : null}
      <table>
        <thead>
          <tr>
            <th>{t('money.orderPanel.item')}</th>
            <th>{t('money.lines.quantity')}</th>
          </tr>
        </thead>
        <tbody>
          {lines.map((l) => (
            <tr key={l.id}>
              <td>{l.description}</td>
              <td>{format.number(l.count)}</td>
            </tr>
          ))}
        </tbody>
      </table>
    </article>,
    document.body,
  );
}

function Total({ label, value, strong = false }: { label: string; value: string; strong?: boolean }) {
  return (
    <div className="flex gap-6">
      <dt className={strong ? 'text-body-medium text-text' : 'text-body text-text-muted'}>{label}</dt>
      <dd className="min-w-28 text-end">
        <Mono className={strong ? 'text-text' : undefined}>{value}</Mono>
      </dd>
    </div>
  );
}

function PaymentLine({ id, onRefund }: { id: string; onRefund: () => void }) {
  const { t, format } = useApp();
  const money = useMoney();
  const accountName = useAccountName();
  const read = useToolQuery('payments.payments.get', { id });
  const p = read.data;
  if (read.error && !p) return <Notice tone="danger" title={t('money.readError')} description={read.error.message} />;
  if (!p) return <Skeleton className="h-row w-full" />;
  const left = leftOf(p);
  return (
    <div className="flex flex-wrap items-center gap-3 rounded-md border border-border p-3" data-testid="order-payment">
      <div className="flex min-w-0 flex-1 flex-col">
        <span className="flex flex-wrap items-center gap-2">
          <Mono className="text-text">{money(p.amount)}</Mono>
          <Badge tone={TONE[p.status] ?? 'neutral'}>{t(`money.status.${p.status}` as MessageKey)}</Badge>
          {p.dispute ? <Badge tone={p.dispute.lost ? 'danger' : p.dispute.stage === 'closed' ? 'neutral' : 'warning'}>{t(`money.transactionPanel.dispute.${p.dispute.stage}` as MessageKey)}</Badge> : null}
        </span>
        <span className="text-small text-text-muted">
          {[
            p.paidAt ? format.dateTime(new Date(p.paidAt)) : null,
            accountName(p.paymentAccountId),
            p.fee.amountMicros > 0 ? t('money.transaction.feeIncluded', { amount: money(p.fee) }) : null,
            p.refunded.amountMicros > 0 ? t('money.orderPanel.refunded', { amount: money(p.refunded) }) : null,
          ]
            .filter(Boolean)
            .join(' · ')}
        </span>
      </div>
      {p.status === 'succeeded' && left.amountMicros > 0 ? (
        <IfMay tool="payments.refunds.create">
          <Button size="sm" onClick={onRefund} data-testid="order-refund">
            <Icon icon={Undo2} size="sm" />
            {t('money.refund.action')}
          </Button>
        </IfMay>
      ) : null}
    </div>
  );
}

function ByHand({ order }: { order: OrderRow }) {
  const { t } = useApp();
  const today = useBusinessToday();
  const act = useAct();
  const [asking, setAsking] = useState<'paid' | 'unpaid' | null>(null);
  const [paidOn, setPaidOn] = useState<string>(today);
  const paymentId = order.paymentIds.at(-1);
  const waiting = useToolQuery('payments.payments.get', paymentId ? { id: paymentId } : null).data;
  const [picked, setPicked] = useState<string | null>(null);
  const method = picked ?? (waiting?.status === 'processing' ? waiting.method : 'cash');
  const [note, setNote] = useState('');
  const [busy, setBusy] = useState(false);
  const payment = useToolQuery('payments.payments.get', { id: order.paymentIds.at(-1)! });
  const receipt = useToolQuery('payments.settings.get', {}).data?.invoicing.messages?.receipt.on !== false;
  const run = async () => {
    setBusy(true);
    if (asking === 'paid')
      await act({ tool: 'payments.orders.mark-paid', input: { id: order.id, ...paidBy(method), ...(paidOn ? { paidOn } : {}), ...(note.trim() ? { note: note.trim() } : {}) }, done: () => t('money.orderPanel.markedPaid', { number: order.number }), refresh: PAYMENT_READS, undoable: false });
    else await act({ tool: 'payments.orders.mark-unpaid', input: { id: order.id, ...(note.trim() ? { reason: note.trim() } : {}) }, done: () => t('money.orderPanel.markedUnpaid', { number: order.number }), refresh: PAYMENT_READS, undoable: false });
    setBusy(false);
    setAsking(null);
    setNote('');
  };
  if (payment.data?.status !== 'processing') return null;
  return (
    <section className="flex flex-col gap-2 border-t border-border pt-4" data-testid="order-by-hand">
      <h3 className="text-heading text-text">{t('money.orderPanel.byHand')}</h3>
      <div className="flex flex-wrap gap-2">
        <Button variant="primary" onClick={() => setAsking('paid')} data-testid="order-mark-paid">
          {t('money.orderPanel.markPaid')}
        </Button>
        <Button onClick={() => setAsking('unpaid')} data-testid="order-mark-unpaid">
          {t('money.orderPanel.markUnpaid')}
        </Button>
      </div>
      <ConfirmDialog
        open={asking !== null}
        title={asking === 'paid' ? t('money.orderPanel.markPaidTitle', { number: order.number }) : t('money.orderPanel.markUnpaidTitle', { number: order.number })}
        {...(asking === 'paid' && !receipt ? {} : { description: asking === 'paid' ? t('money.orderPanel.markPaidDescription') : t('money.orderPanel.markUnpaidDescription') })}
        confirm={asking === 'paid' ? t('money.orderPanel.markPaid') : t('money.orderPanel.markUnpaid')}
        keep={t('records.cancel')}
        tone={asking === 'paid' ? 'primary' : 'danger'}
        busy={busy}
        onConfirm={() => void run()}
        onClose={() => setAsking(null)}
        testId="order-by-hand-confirm"
      >
        {asking === 'paid' ? (
          <>
            <FieldRow label={t('money.invoice.method')} htmlFor="order-paid-by">
              <PaidBySelect id="order-paid-by" value={method} onChange={setPicked} />
            </FieldRow>
            <FieldRow label={t('money.orderPanel.paidOn')} htmlFor="order-paid-on">
              <Input id="order-paid-on" type="date" value={paidOn} max={today} onChange={(e) => setPaidOn(e.target.value)} />
            </FieldRow>
          </>
        ) : null}
        <FieldRow label={asking === 'paid' ? t('money.orderPanel.note') : t('money.refund.reason')} htmlFor="order-by-hand-note">
          <Input id="order-by-hand-note" value={note} onChange={(e) => setNote(e.target.value)} />
        </FieldRow>
      </ConfirmDialog>
    </section>
  );
}

function TrackingFields({ id, carrier, number, onCarrier, onNumber }: { id: string; carrier: string; number: string; onCarrier: (next: string) => void; onNumber: (next: string) => void }) {
  const { t } = useApp();
  return (
    <div className="flex flex-wrap gap-3">
      <FieldRow className="min-w-48 flex-1" label={t('money.orderPanel.carrier')} htmlFor={`${id}-carrier`}>
        <Input id={`${id}-carrier`} value={carrier} onChange={(e) => onCarrier(e.target.value)} />
      </FieldRow>
      <FieldRow className="min-w-48 flex-1" label={t('money.orderPanel.trackingNumber')} htmlFor={`${id}-tracking`}>
        <Input id={`${id}-tracking`} value={number} onChange={(e) => onNumber(e.target.value)} />
      </FieldRow>
    </div>
  );
}

function Trackings({ order }: { order: OrderRow }) {
  const { t } = useApp();
  const act = useAct();
  const [editing, setEditing] = useState<{ replaces: string | null; carrier: string; number: string } | null>(null);
  const [notify, setNotify] = useState(true);
  const [error, setError] = useState<ToolCallError | null>(null);
  const [busy, setBusy] = useState(false);
  const save = async () => {
    if (!editing) return;
    setBusy(true);
    setError(null);
    const done = await act({
      tool: 'payments.orders.fulfil',
      input: { id: order.id, tracking: { number: editing.number.trim(), ...(editing.carrier.trim() ? { carrier: editing.carrier.trim() } : {}), ...(editing.replaces === null ? {} : { replaces: editing.replaces }) }, notify },
      done: () => t('money.orderPanel.trackingSaved'),
      refresh: PAYMENT_READS,
      undoable: false,
      onError: (caught) => {
        setError(caught);
        return true;
      },
    });
    setBusy(false);
    if (done) setEditing(null);
  };
  return (
    <span className="flex flex-col gap-2">
      {order.trackings.map((x) => (
        <span key={x.number} className="flex flex-wrap items-center gap-2">
          <a {...(x.url ? { href: x.url, className: 'text-text-accent hover:underline' } : {})} target="_blank" rel="noreferrer">
            <Mono>{x.carrier ? `${x.carrier} · ${x.number}` : x.number}</Mono>
          </a>
          <IfMay tool="payments.orders.fulfil">
            <Button size="icon-sm" variant="ghost" aria-label={t('money.orderPanel.changeTracking', { number: x.number })} onClick={() => setEditing({ replaces: x.number, carrier: x.carrier ?? '', number: x.number })} data-testid="order-tracking-change">
              <Icon icon={Pencil} size="sm" />
            </Button>
          </IfMay>
        </span>
      ))}
      {editing ? (
        <span className="flex flex-col gap-3 text-start">
          {error ? <Notice tone="danger" title={t('money.orderPanel.trackingNotSaved')} description={error.message} /> : null}
          <TrackingFields id="order" carrier={editing.carrier} number={editing.number} onCarrier={(carrier) => setEditing({ ...editing, carrier })} onNumber={(number) => setEditing({ ...editing, number })} />
          <span className="flex items-center gap-2">
            <Checkbox id="order-tracking-notify" checked={notify} onCheckedChange={(v) => setNotify(v === true)} />
            <Label htmlFor="order-tracking-notify">{t('money.orderPanel.tellTracking')}</Label>
          </span>
          <span className="flex gap-2">
            <Button variant="primary" size="sm" disabled={busy || editing.number.trim() === ''} onClick={() => void save()} data-testid="order-tracking-save">
              {t('wallet.save')}
            </Button>
            <Button variant="ghost" size="sm" onClick={() => setEditing(null)}>
              {t('records.cancel')}
            </Button>
          </span>
        </span>
      ) : (
        <IfMay tool="payments.orders.fulfil">
          <Button size="sm" className="self-start" onClick={() => setEditing({ replaces: null, carrier: '', number: '' })} data-testid="order-tracking-add">
            <Icon icon={Plus} size="sm" />
            {t('money.orderPanel.addTracking')}
          </Button>
        </IfMay>
      )}
    </span>
  );
}

function Fulfil({ order }: { order: OrderRow }) {
  const { t } = useApp();
  const act = useAct();
  const open = order.lines.filter((l) => leftToSend(l) > 0);
  const [counts, setCounts] = useState<Record<string, string>>(() => Object.fromEntries(open.map((l) => [l.id, String(leftToSend(l))])));
  const [carrier, setCarrier] = useState('');
  const [tracking, setTracking] = useState('');
  const [notify, setNotify] = useState(order.status !== 'refunded');
  const [error, setError] = useState<ToolCallError | null>(null);
  const [busy, setBusy] = useState(false);
  const lines = open.flatMap((l) => {
    const raw = counts[l.id] ?? '';
    const n = /^\d+$/.test(raw.trim()) ? Number(raw) : 0;
    return n > 0 ? [{ lineId: l.id, quantity: Math.min(n, leftToSend(l)) }] : [];
  });
  const send = async () => {
    setBusy(true);
    setError(null);
    await act({
      tool: 'payments.orders.fulfil',
      input: { id: order.id, lines, ...(tracking.trim() ? { tracking: { number: tracking.trim(), ...(carrier.trim() ? { carrier: carrier.trim() } : {}) } } : {}), notify },
      done: () => t(order.pickup ? 'money.order.readyDone' : 'money.order.fulfilled', { number: order.number }),
      refresh: PAYMENT_READS,
      undoable: false,
      onError: (caught) => {
        setError(caught);
        return true;
      },
    });
    setBusy(false);
  };
  return (
    <section className="flex flex-col gap-3 border-t border-border pt-4" data-testid="order-fulfil">
      <h3 className="text-heading text-text">{t(order.pickup ? 'money.order.ready' : 'money.orderPanel.fulfil')}</h3>
      {error ? <Notice tone="danger" title={t('money.orderPanel.notSent')} description={error.message} /> : null}
      {open.map((l) => (
        <div key={l.id} className="flex items-center justify-between gap-3">
          <label htmlFor={`fulfil-${l.id}`} className="min-w-0 flex-1 truncate text-body text-text">
            {l.description}
          </label>
          <Input id={`fulfil-${l.id}`} inputMode="numeric" className="w-20" value={counts[l.id] ?? ''} onChange={(e) => setCounts({ ...counts, [l.id]: e.target.value })} />
          <span className="w-16 text-small text-text-muted">{t('money.orderPanel.ofLeft', { left: leftToSend(l) })}</span>
        </div>
      ))}
      {order.pickup ? null : <TrackingFields id="fulfil" carrier={carrier} number={tracking} onCarrier={setCarrier} onNumber={setTracking} />}
      <div className="flex items-center gap-2">
        <Checkbox id="fulfil-notify" checked={notify} onCheckedChange={(v) => setNotify(v === true)} />
        <Label htmlFor="fulfil-notify">{t(order.pickup ? 'money.orderPanel.tellReady' : 'money.orderPanel.tellSent')}</Label>
      </div>
      <Button variant="primary" className="self-start" disabled={busy || lines.length === 0} onClick={() => void send()} data-testid="order-fulfil-submit">
        <Icon icon={PackageCheck} size="sm" />
        {t(order.pickup ? 'money.order.markReady' : 'money.orderPanel.markSent')}
      </Button>
    </section>
  );
}
