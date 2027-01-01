// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, Checkbox, Dialog, DialogContent, FieldRow, Icon, Input, Label, Mono, Notice, Sheet, SheetContent, Skeleton, Switch } from '@mados/ui';
import { Link, useParams } from '@tanstack/react-router';
import { Undo2 } from 'lucide-react';
import { useState } from 'react';
import { useToolQuery } from '../../api/api-context.tsx';
import type { ToolOutput } from '../../api/tools.generated.ts';
import type { ToolCallError } from '../../api/tools.ts';
import { useApp } from '../../app-context.tsx';
import { useShownContact } from '../../shared/contact-page.ts';
import { usePaidByWord } from '../../shared/paid-by.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { addMicros } from '../../i18n/format.ts';
import { MoneyInput } from '../../shared/money-input.tsx';
import { IfMay } from '../../shared/may.tsx';
import { ContactName, useAct, useIntent, useMoney, type Money } from '../common.tsx';
import { DetailList, DetailRow } from './list-parts.tsx';
import { type FeeHeld, halfUpShare, mostBack, refundGiving, refundOfPart } from './processing-fee.ts';
import { PAYMENT_READS, TONE } from './types.ts';
import { ProviderText } from '../../shared/provider-text.tsx';

type Listed = ToolOutput<'payments.transactions.list'>['transactions'][number];

export function shownStatus(x: Pick<Listed, 'kind' | 'status' | 'refunded' | 'refundable'>): string {
  if (x.kind !== 'payment' || x.status !== 'succeeded' || !x.refunded || x.refunded.amountMicros === 0) return x.status;
  return x.refundable !== null && x.refundable.amountMicros > 0 ? 'partly-refunded' : 'refunded';
}

export const leftOf = (p: Pick<ToolOutput<'payments.payments.get'>, 'amount' | 'tip' | 'fee' | 'refunded' | 'feeRefunded' | 'refundable'>): Money => ({ amountMicros: mostBack(p).back, currency: p.refundable.currency });

export function useAccountName(): (id: string | null) => string | null {
  const accounts = useToolQuery('payments.accounts.list', {});
  const providers = useToolQuery('payments.providers.list', {});
  return (id) => {
    const a = id ? accounts.data?.accounts.find((x) => x.id === id) : undefined;
    if (!a) return null;
    return providers.data?.providers.find((p) => p.id === a.provider)?.title ?? a.provider;
  };
}

export function TransactionPanel({ transaction, onClose, onRefund }: { transaction: Listed | null; onClose: () => void; onRefund: (paymentId: string) => void }) {
  const { t, format } = useApp();
  const money = useMoney();
  const { subAccountId } = useParams({ strict: false });
  const accountName = useAccountName();
  const paidByWord = usePaidByWord();
  const read = useToolQuery('payments.payments.get', transaction && transaction.kind !== 'payout' ? { id: transaction.id } : null);
  const p = read.data;
  const left = p ? leftOf(p) : null;
  const x = transaction;
  const subscription = useToolQuery('payments.subscriptions.get', x?.subscriptionId ? { id: x.subscriptionId } : null);
  return (
    <Sheet open={x !== null} onOpenChange={(next) => (next ? null : onClose())}>
      <SheetContent
        title={x ? t('money.transactionPanel.title', { kind: t(`money.transaction.${x.kind}` as MessageKey), amount: money(x.amount) }) : ''}
        {...(x ? { description: format.dateTime(new Date(x.at)) } : {})}
        closeLabel={t('shell.close')}
        className="w-140"
        data-testid="transaction-panel"
      >
        {x ? (
          <div className="flex flex-col gap-6">
            <div className="flex flex-wrap items-center gap-2">
              <Badge tone={TONE[shownStatus(x)] ?? 'neutral'}>{t(`money.status.${shownStatus(x)}` as MessageKey)}</Badge>
              {p?.dispute ? <Badge tone={p.dispute.lost ? 'danger' : p.dispute.stage === 'won' ? 'success' : p.dispute.stage === 'closed' ? 'neutral' : 'warning'} data-testid="transaction-dispute">{t(`money.transactionPanel.dispute.${p.dispute.stage}` as MessageKey)}</Badge> : null}
            </div>
            {p?.dispute?.reason ? (
              <Notice
                tone={p.dispute.answerLink ? 'warning' : 'info'}
                title={p.dispute.reason}
                description={p.dispute.answerBy ? t('money.transactionPanel.answerBy', { date: format.dateTime(new Date(p.dispute.answerBy)) }) : undefined}
                action={
                  p.dispute.answerLink ? (
                    <Button size="sm" asChild>
                      <a href={p.dispute.answerLink} target="_blank" rel="noopener noreferrer" data-testid="dispute-answer">
                        {t('money.transactionPanel.answer')}
                      </a>
                    </Button>
                  ) : undefined
                }
                data-testid="dispute-reason"
              />
            ) : null}
            {read.error && !p ? <Notice tone="danger" title={t('money.readError')} description={read.error.message} /> : null}
            {x.kind === 'payment' || (x.fee && x.fee.amountMicros > 0) ? (
              <DetailList title={t('money.transactionPanel.amounts')}>
                {x.kind === 'payment' && x.tip && x.tip.amountMicros > 0 ? (
                  <DetailRow label={t('money.transactionPanel.tip')} testId="transaction-tip">
                    <Mono>{money(x.tip)}</Mono>
                  </DetailRow>
                ) : null}
                {x.fee && x.fee.amountMicros > 0 ? (
                  <DetailRow label={t('money.transactionPanel.fee')} testId="transaction-fee">
                    <Mono>{money(x.fee)}</Mono>
                  </DetailRow>
                ) : null}
                {x.kind === 'payment' ? (
                  <>
                    <DetailRow label={t('money.transactionPanel.refunded')} testId="transaction-refunded">
                      {p ? <Mono>{money(p.refunded)}</Mono> : <Skeleton className="h-4 w-16" />}
                    </DetailRow>
                    <DetailRow label={t('money.transactionPanel.left')} testId="transaction-left">
                      {left ? <Mono>{money(left)}</Mono> : <Skeleton className="h-4 w-16" />}
                    </DetailRow>
                  </>
                ) : null}
              </DetailList>
            ) : null}
            <DetailList title={t('money.transactionPanel.details')}>
              <DetailRow label={t('money.invoice.contact')}>
                <ContactName id={x.contactId} />
              </DetailRow>
              <DetailRow label={t('money.invoice.method')}>{paidByWord(x)}</DetailRow>
              <DetailRow label={t('money.transactionPanel.provider')}>{accountName(x.paymentAccountId) ?? '—'}</DetailRow>
              <DetailRow label={t('money.transaction.source')}>
                {x.invoiceId && subAccountId ? (
                  <Link className="text-text-accent hover:underline" to="/s/$subAccountId/payments/invoices/$invoiceId" params={{ subAccountId, invoiceId: x.invoiceId }}>
                    {t('money.transaction.invoice')}
                  </Link>
                ) : x.orderId ? (
                  t('money.transaction.order')
                ) : x.subscriptionId ? (
                  [t('money.transaction.subscription'), subscription.data?.productName].filter(Boolean).join(' · ')
                ) : x.reference ? (
                  x.reference.module
                ) : (
                  '—'
                )}
              </DetailRow>
              {p?.couponCode ? (
                <DetailRow label={t('money.transactionPanel.coupon')}>
                  <Mono>{p.couponCode}</Mono>
                </DetailRow>
              ) : null}
            </DetailList>
            {x.kind === 'payment' && x.status === 'succeeded' && left && left.amountMicros > 0 ? (
              <IfMay tool="payments.refunds.create">
                <Button variant="danger" className="self-start" onClick={() => onRefund(x.id)} data-testid="transaction-refund">
                  <Icon icon={Undo2} size="sm" />
                  {t('money.refund.action')}
                </Button>
              </IfMay>
            ) : null}
          </div>
        ) : null}
      </SheetContent>
    </Sheet>
  );
}

type OrderLine = ToolOutput<'payments.orders.list'>['orders'][number]['lines'][number];
const notRefunded = (l: OrderLine) => l.quantity - l.refunded;
type SoldGiftCard = ToolOutput<'payments.orders.list'>['orders'][number]['giftCards'][number];
const unspentOf = (l: OrderLine, cards: SoldGiftCard[]) => cards.filter((g) => g.lineId === l.id && g.balance.amountMicros > 0).map((g) => g.balance.amountMicros).sort((a, b) => b - a);
const canReturn = (l: OrderLine, cards: SoldGiftCard[]) => (l.giftCard ? Math.min(notRefunded(l), unspentOf(l, cards).length) : notRefunded(l));
const paidFor = (l: OrderLine, count: number) => (l.paid ? halfUpShare(l.paid.amountMicros, count, l.quantity, l.paid.currency) : 0);
const worthOf = (l: OrderLine, count: number, cards: SoldGiftCard[]) => (l.giftCard ? addMicros(...unspentOf(l, cards).slice(0, count)) : paidFor(l, l.refunded + count) - paidFor(l, l.refunded));

const keptOf = (payment: FeeHeld & { id: string; itemsRefunded: Money }, order: ToolOutput<'payments.orders.list'>['orders'][number] | undefined) => {
  if (!order?.paymentIds.includes(payment.id) || payment.amount.amountMicros - payment.tip.amountMicros - payment.fee.amountMicros !== order.total?.amountMicros) return 0;
  const cameBack = order.lines.reduce((sum, l) => sum + (l.giftCard ? 0 : paidFor(l, l.refunded)), 0);
  return Math.max(0, cameBack - payment.itemsRefunded.amountMicros);
};

export function useLeftAtOpen(payment: { id: string; refundable: Money } | null): { left: Money | null; renew: () => void } {
  const [seen, setSeen] = useState<{ id: string; left: Money } | null>(null);
  if ((payment?.id ?? null) !== (seen?.id ?? null)) setSeen(payment && { id: payment.id, left: payment.refundable });
  return { left: seen?.left ?? null, renew: () => setSeen(null) };
}

export function useRefundedSoFar(payment: (FeeHeld & { refunding?: Money }) | null): string {
  const { t } = useApp();
  const money = useMoney();
  if (!payment) return '';
  const waits = payment.refunding?.amountMicros ?? 0;
  const back = payment.refunded.amountMicros - waits;
  const already = back > 0 ? t('money.refund.already', { refunded: money({ ...payment.refunded, amountMicros: back }), left: money({ ...payment.refundable, amountMicros: mostBack(payment).back }) }) : '';
  return [already, waits > 0 ? t('money.invoice.refundPending', { amount: money({ ...payment.refunded, amountMicros: waits }) }) : ''].filter(Boolean).join(' · ');
}

export function useHandBack(payment: Pick<ToolOutput<'payments.payments.get'>, 'contactId' | 'method' | 'paymentAccountId'> | null): { payer: string | null; loading: boolean; handBack: ((amount: string) => string) | null } {
  const { t } = useApp();
  const { data: contact, loading } = useShownContact(payment?.contactId ?? null);
  const payer = contact ? [contact.firstName, contact.lastName].filter(Boolean).join(' ') || contact.email || null : null;
  const byHand = payment !== null && payment.paymentAccountId === null && payment.method !== 'gift-card';
  return { payer, loading, handBack: byHand ? (amount) => (payer ? t('money.refund.byHand', { amount, name: payer }) : t('money.refund.byHandUnknown', { amount })) : null };
}

function GiftCardToo({ id }: { id: string }) {
  const { t } = useApp();
  const money = useMoney();
  const other = useToolQuery('payments.payments.get', { id }).data;
  if (other?.method !== 'gift-card' || other.refundable.amountMicros <= 0) return null;
  return <Notice tone="info" title={t('money.refund.giftCardToo', { amount: money(other.refundable) })} data-testid="refund-gift-card-too" />;
}

export function RefundDialog({ paymentId, onClose }: { paymentId: string | null; onClose: () => void }) {
  const { t } = useApp();
  const read = useToolQuery('payments.payments.get', paymentId ? { id: paymentId } : null);
  const paid = read.data && read.data.id === paymentId ? read.data : null;
  const { payer, loading: naming, handBack } = useHandBack(paid);
  const payment = naming ? null : paid;
  const subscription = useToolQuery('payments.subscriptions.get', payment?.subscriptionId ? { id: payment.subscriptionId } : null).data ?? null;
  const renews = subscription !== null && subscription.status !== 'cancelled' && !subscription.cancelAtPeriodEnd;
  const orders = useToolQuery('payments.orders.list', payment?.orderId ? { ids: [payment.orderId] } : null);
  const cards = payment?.giftCards ? (orders.data?.orders[0]?.giftCards ?? []) : [];
  const items = (orders.data?.orders[0]?.lines ?? []).filter((l) => canReturn(l, cards) > 0);
  const loading = payment === null || (payment.orderId !== null && !orders.data && !orders.error);
  const atOpen = useLeftAtOpen(paid);
  const soFar = useRefundedSoFar(payment);
  const act = useAct();
  const intent = useIntent();
  const money = useMoney();
  const [counts, setCounts] = useState<Record<string, number> | null>(null);
  const [restock, setRestock] = useState(true);
  const [ending, setEnding] = useState(false);
  const [typed, setTyped] = useState<number | null>();
  const [reason, setReason] = useState('');
  const [error, setError] = useState<Pick<ToolCallError, 'message' | 'fieldMessage'> | null>(null);
  const [busy, setBusy] = useState(false);
  const [seen, setSeen] = useState<string | null>(null);
  if (paymentId !== seen) {
    setSeen(paymentId);
    setTyped(undefined);
    setCounts(null);
    setRestock(true);
    setReason('');
    setEnding(false);
    setError(null);
  }
  const most = payment ? mostBack(payment) : null;
  const left = payment && most ? { amountMicros: most.back, currency: payment.refundable.currency } : null;
  const countOf = (l: OrderLine) => (counts ? (counts[l.id] ?? 0) : canReturn(l, cards));
  const picked = items.filter((l) => countOf(l) > 0);
  const everything = items.every((l) => countOf(l) === canReturn(l, cards));
  const kept = payment ? keptOf(payment, orders.data?.orders[0]) : 0;
  const open = payment ? Math.max(0, payment.refundable.amountMicros - kept) : 0;
  const worth = everything ? open : Math.min(open, picked.reduce((sum, l) => sum + worthOf(l, countOf(l), cards), 0));
  const forPicked = payment && (items.length === 0 ? kept === 0 : picked.length > 0) ? refundOfPart(payment, worth) : null;
  const amount = typed === undefined ? (forPicked?.back ?? null) : typed;
  const asked = !payment || amount === null ? null : typed === undefined ? forPicked : refundGiving(payment, amount);
  const shelves = picked.some((l) => l.restockable > 0);
  const pick = (l: OrderLine, count: number) => {
    setCounts({ ...Object.fromEntries(items.map((x) => [x.id, countOf(x)])), [l.id]: count });
    setTyped(undefined);
  };
  const type = (micros: number | null) => {
    setTyped(micros);
    if (counts === null) setCounts({});
  };
  const named = Math.min(asked?.part ?? 0, picked.filter((l) => l.giftCard).reduce((sum, l) => sum + worthOf(l, countOf(l), cards), 0));
  const offCards = payment?.giftCards ? named + Math.max(0, (asked?.part ?? 0) - named - payment.giftCards.spare.amountMicros) : 0;
  const spent = payment?.giftCards && payment.giftCards.spent.amountMicros > 0 ? payment.giftCards.spent : null;
  const tooMuch = left !== null && amount !== null && amount > left.amountMicros;
  const nothing = amount === null || amount <= 0 || (asked?.part ?? 0) <= 0;
  const request =
    payment && left && asked && !tooMuch && !nothing
      ? { paymentId: payment.id, ...(picked.length > 0 ? { items: picked.map((l) => ({ lineId: l.id, quantity: countOf(l) })) } : {}), amount: { amountMicros: asked.part, currency: left.currency } }
      : null;
  const ends = useToolQuery('memberships.visits.refund-check', payment?.contactId ? request : null);
  const backWords = (r: { back: number; fee: number }, currency: string, plain: MessageKey, withFee: MessageKey) =>
    !handBack && r.fee > 0 ? t(withFee, { amount: money({ amountMicros: r.back, currency }), fee: money({ amountMicros: r.fee, currency }) }) : t(plain, { amount: money({ amountMicros: r.back, currency }) });
  const refund = async () => {
    if (!request) return;
    setBusy(true);
    setError(null);
    const done = await act({
      tool: 'payments.refunds.create',
      input: { ...request, ...(atOpen.left && !handBack ? { left: atOpen.left } : {}), ...(picked.length > 0 ? { restock } : {}), ...(reason.trim() ? { reason: reason.trim() } : {}) },
      intent,
      done: (out) => (out.refund.status === 'pending' ? t('money.invoice.refundPending', { amount: money(out.refund.amount) }) : t(handBack ? 'money.refund.byHandDone' : 'money.refund.done')),
      refresh: [...PAYMENT_READS, 'payments.payments.get'],
      undoable: false,
      onError: (caught) => {
        setError(caught);
        if (caught.fieldMessage('left') !== null) void read.refresh().then(atOpen.renew);
        return true;
      },
    });
    const earlier = done?.earlier === true;
    if (earlier) setError({ message: '', fieldMessage: (path) => (path === 'left' ? '' : null) });
    if (done && !earlier && ending && renews)
      await act({ tool: 'payments.subscriptions.cancel', input: { id: subscription.id, at: 'now' }, done: () => t('money.refund.subscriptionCancelled'), refresh: PAYMENT_READS, undoable: false });
    setBusy(false);
    if (done && !earlier) onClose();
  };
  const methodWord = payment ? t(`money.method.${payment.method}` as MessageKey).toLowerCase() : '';
  return (
    <Dialog open={paymentId !== null} onOpenChange={(next) => (next ? null : onClose())}>
      <DialogContent title={t('money.refund.title')} description={most && left ? backWords(most, left.currency, 'money.refund.description', 'money.refund.descriptionFee') : ''} closeLabel={t('shell.close')} data-testid="refund-dialog">
        <div className="flex flex-col gap-3">
          {error ? <Notice tone="danger" title={t('money.refund.refused')} description={(error.fieldMessage('left') !== null && soFar) || <ProviderText message={error.message} />} /> : null}
          {read.error && !payment ? <Notice tone="danger" title={t('money.readError')} description={read.error.message} /> : null}
          {loading ? <Skeleton className="h-24 w-full" /> : null}
          {payment && left && left.amountMicros === 0 ? <Notice tone="info" title={spent ? t('money.refund.cardsSpent', { amount: money(spent) }) : t('money.refund.allRefunded')} data-testid="refund-all-done" /> : null}
          {payment && !loading ? orders.data?.orders[0]?.paymentIds.filter((id) => id !== payment.id).map((id) => <GiftCardToo key={id} id={id} />) : null}
          {payment && !loading && left && left.amountMicros > 0 ? (
            <>
              <ul className="flex list-disc flex-col gap-1 ps-5 text-body text-text-secondary" data-testid="refund-terms">
                {handBack ? (
                  asked && <li>{handBack(money({ amountMicros: asked.back, currency: left.currency }))}</li>
                ) : (
                  <>
                    <li>{payer ? t('money.refund.who', { name: payer, method: methodWord }) : t('money.refund.whoUnknown', { method: methodWord })}</li>
                    {payment.method === 'gift-card' ? null : <li>{t('money.refund.fee')}</li>}
                  </>
                )}
                {ends.data && (ends.data.visits > 0 || ends.data.unlimited) ? <li data-testid="refund-visits">{ends.data.unlimited ? t('money.refund.visitsUnlimited') : t('money.refund.visits', { count: ends.data.visits })}</li> : null}
                <li>{t('money.refund.final')}</li>
              </ul>
              {spent ? <Notice tone="info" title={t('money.refund.cardsSpent', { amount: money(spent) })} data-testid="refund-cards-spent" /> : null}
              {soFar && !error ? <p className="text-body text-text-secondary">{soFar}</p> : null}
              {items.length > 0 ? (
                <fieldset className="flex flex-col gap-2" data-testid="refund-items">
                  <legend className="pb-1 text-small-medium text-text-secondary">{t('money.orderPanel.items')}</legend>
                  {items.map((l) => (
                    <div key={l.id} className="flex min-h-control items-center gap-3">
                      <Checkbox id={`refund-item-${l.id}`} checked={countOf(l) > 0} onCheckedChange={(v) => pick(l, v === true ? canReturn(l, cards) : 0)} />
                      <Label htmlFor={`refund-item-${l.id}`} className="min-w-0 flex-1 truncate">
                        {l.description}
                      </Label>
                      {canReturn(l, cards) > 1 ? (
                        <>
                          <Input inputMode="numeric" className="w-20" aria-label={t('money.refund.howMany', { item: l.description })} value={String(countOf(l))} onChange={(e) => pick(l, Math.min(canReturn(l, cards), Number(e.target.value.replace(/\D/g, ''))))} />
                          <span className="w-16 text-small text-text-muted">{t('money.orderPanel.ofLeft', { left: canReturn(l, cards) })}</span>
                        </>
                      ) : null}
                    </div>
                  ))}
                  {shelves ? (
                    <div className="flex items-center gap-3">
                      <Switch id="refund-restock" checked={restock} onCheckedChange={setRestock} data-testid="refund-restock" />
                      <Label htmlFor="refund-restock">{t('money.refund.restock')}</Label>
                    </div>
                  ) : null}
                </fieldset>
              ) : null}
              <FieldRow label={t('money.refund.amount')} htmlFor="refund-amount" error={tooMuch ? t('money.refund.tooMuch', { left: money(left) }) : (error?.fieldMessage('amount') ?? null)}>
                <MoneyInput id="refund-amount" value={amount} onChange={type} currency={left.currency} />
              </FieldRow>
              {offCards > 0 && !tooMuch ? <p className="text-body text-text-secondary" data-testid="refund-off-cards">{t('money.refund.offCards', { amount: money({ amountMicros: offCards, currency: left.currency }) })}</p> : null}
              <FieldRow label={t('money.invoice.refundReason')} htmlFor="refund-reason">
                <Input id="refund-reason" value={reason} onChange={(e) => setReason(e.target.value)} />
              </FieldRow>
              {renews ? (
                <Notice
                  tone="warning"
                  title={t('money.refund.subscription')}
                  data-testid="refund-subscription"
                  action={
                    <span className="flex items-center gap-2">
                      <Checkbox id="refund-cancel" checked={ending} disabled={busy} onCheckedChange={(v) => setEnding(v === true)} data-testid="refund-cancel" />
                      <Label htmlFor="refund-cancel">{t('money.refund.cancelSubscription')}</Label>
                    </span>
                  }
                />
              ) : null}
            </>
          ) : null}
          <div className="flex justify-end gap-2 pt-2">
            <Button variant="ghost" onClick={onClose}>
              {t('records.cancel')}
            </Button>
            {left && left.amountMicros > 0 ? (
              <Button variant="danger" disabled={busy || loading || tooMuch || nothing || ends.refreshing} onClick={() => void refund()} data-testid="refund-submit">
                {asked && !tooMuch && !nothing ? backWords(asked, left.currency, handBack ? 'money.refund.byHandAction' : 'money.refund.actionAmount', 'money.refund.actionAmountFee') : t('money.refund.action')}
              </Button>
            ) : null}
          </div>
        </div>
      </DialogContent>
    </Dialog>
  );
}
