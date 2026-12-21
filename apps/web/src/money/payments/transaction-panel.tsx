// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, Dialog, DialogContent, FieldRow, Icon, Input, Mono, Notice, Sheet, SheetContent, Skeleton } from '@mados/ui';
import { Link, useParams } from '@tanstack/react-router';
import { Undo2 } from 'lucide-react';
import { useState } from 'react';
import { useToolQuery } from '../../api/api-context.tsx';
import type { ToolOutput } from '../../api/tools.generated.ts';
import type { ToolCallError } from '../../api/tools.ts';
import { useApp } from '../../app-context.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { MoneyInput } from '../../shared/money-input.tsx';
import { ContactName, useAct, useIntent, useMoney, type Money } from '../common.tsx';
import { DetailList, DetailRow } from './list-parts.tsx';
import { mostBack, refundGiving } from './processing-fee.ts';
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
  const read = useToolQuery('payments.payments.get', transaction && transaction.kind !== 'payout' ? { id: transaction.id } : null);
  const p = read.data;
  const left = p ? leftOf(p) : null;
  const x = transaction;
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
              {p?.dispute ? <Badge tone={p.dispute.lost ? 'danger' : p.dispute.stage === 'won' ? 'success' : 'warning'} data-testid="transaction-dispute">{t(`money.transactionPanel.dispute.${p.dispute.stage}` as MessageKey)}</Badge> : null}
            </div>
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
              <DetailRow label={t('money.invoice.method')}>{t(`money.method.${x.method}` as MessageKey)}</DetailRow>
              <DetailRow label={t('money.transactionPanel.provider')}>{accountName(x.paymentAccountId) ?? '—'}</DetailRow>
              <DetailRow label={t('money.transaction.source')}>
                {x.invoiceId && subAccountId ? (
                  <Link className="text-text-accent hover:underline" to="/s/$subAccountId/payments/invoices/$invoiceId" params={{ subAccountId, invoiceId: x.invoiceId }}>
                    {t('money.transaction.invoice')}
                  </Link>
                ) : x.orderId ? (
                  t('money.transaction.order')
                ) : x.subscriptionId ? (
                  t('money.transaction.subscription')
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
              <Button variant="danger" className="self-start" onClick={() => onRefund(x.id)} data-testid="transaction-refund">
                <Icon icon={Undo2} size="sm" />
                {t('money.refund.action')}
              </Button>
            ) : null}
          </div>
        ) : null}
      </SheetContent>
    </Sheet>
  );
}

export function RefundDialog({ paymentId, method: given, onClose }: { paymentId: string | null; method?: string | undefined; onClose: () => void }) {
  const { t } = useApp();
  const read = useToolQuery('payments.payments.get', paymentId ? { id: paymentId } : null);
  const payment = read.data && read.data.id === paymentId ? read.data : null;
  const methods = useToolQuery('payments.transactions.list', given === undefined && payment?.contactId ? { contactId: payment.contactId, kind: 'payment', limit: 200 } : null);
  const method = given ?? methods.data?.transactions.find((x) => x.id === paymentId)?.method;
  const cash = method === 'cash';
  const payer = useToolQuery('contacts.get', payment?.contactId ? { id: payment.contactId } : null);
  const payerName = payer.data ? [payer.data.firstName, payer.data.lastName].filter(Boolean).join(' ') || payer.data.email || null : null;
  const act = useAct();
  const intent = useIntent();
  const money = useMoney();
  const [amount, setAmount] = useState<number | null>(null);
  const [reason, setReason] = useState('');
  const [error, setError] = useState<ToolCallError | null>(null);
  const [busy, setBusy] = useState(false);
  const [seen, setSeen] = useState<string | null>(null);
  if (paymentId !== seen) {
    setSeen(paymentId);
    setAmount(null);
    setReason('');
    setError(null);
  }
  const most = payment ? mostBack(payment) : null;
  const left = payment && most ? { amountMicros: most.back, currency: payment.refundable.currency } : null;
  const asked = payment && amount !== null ? refundGiving(payment, amount) : most;
  const tooMuch = left !== null && amount !== null && amount > left.amountMicros;
  const nothing = amount !== null && (amount <= 0 || (asked?.part ?? 0) <= 0);
  const backWords = (r: { back: number; fee: number }, currency: string, plain: MessageKey, withFee: MessageKey) =>
    !cash && r.fee > 0 ? t(withFee, { amount: money({ amountMicros: r.back, currency }), fee: money({ amountMicros: r.fee, currency }) }) : t(plain, { amount: money({ amountMicros: r.back, currency }) });
  const refund = async () => {
    if (!payment || !left || !asked) return;
    setBusy(true);
    const done = await act({
      tool: 'payments.refunds.create',
      input: { paymentId: payment.id, ...(asked.all ? {} : { amount: { amountMicros: asked.part, currency: left.currency } }), ...(reason.trim() ? { reason: reason.trim() } : {}) },
      intent,
      done: () => t(cash ? 'money.refund.cashDone' : 'money.refund.done'),
      refresh: [...PAYMENT_READS, 'payments.payments.get'],
      undoable: false,
      onError: (caught) => {
        setError(caught);
        return true;
      },
    });
    setBusy(false);
    if (done) onClose();
  };
  const methodWord = method ? t(`money.method.${method}` as MessageKey).toLowerCase() : '';
  return (
    <Dialog open={paymentId !== null} onOpenChange={(next) => (next ? null : onClose())}>
      <DialogContent title={t('money.refund.title')} description={most && left ? backWords(most, left.currency, 'money.refund.description', 'money.refund.descriptionFee') : ''} closeLabel={t('shell.close')} data-testid="refund-dialog">
        <div className="flex flex-col gap-3">
          {error ? <Notice tone="danger" title={t('money.refund.refused')} description={<ProviderText message={error.message} />} /> : null}
          {read.error && !payment ? <Notice tone="danger" title={t('money.readError')} description={read.error.message} /> : null}
          {!payment ? <Skeleton className="h-24 w-full" /> : null}
          {payment && left && left.amountMicros === 0 ? <Notice tone="info" title={t('money.refund.allRefunded')} data-testid="refund-all-done" /> : null}
          {payment && left && left.amountMicros > 0 ? (
            <>
              <ul className="flex list-disc flex-col gap-1 ps-5 text-body text-text-secondary" data-testid="refund-terms">
                {cash ? (
                  <li>{payerName ? t('money.refund.cash', { name: payerName }) : t('money.refund.cashUnknown')}</li>
                ) : methodWord ? (
                  <>
                    <li>{payerName ? t('money.refund.who', { name: payerName, method: methodWord }) : t('money.refund.whoUnknown', { method: methodWord })}</li>
                    <li>{t('money.refund.fee')}</li>
                  </>
                ) : null}
                <li>{t('money.refund.final')}</li>
              </ul>
              {payment.refunded.amountMicros > 0 ? <p className="text-body text-text-secondary">{t('money.refund.already', { refunded: money(payment.refunded), left: money(left) })}</p> : null}
              <FieldRow label={t('money.refund.amount')} htmlFor="refund-amount" error={tooMuch ? t('money.refund.tooMuch', { left: money(left) }) : (error?.fieldMessage('amount') ?? null)}>
                <MoneyInput id="refund-amount" value={amount} onChange={setAmount} currency={left.currency} />
              </FieldRow>
              <FieldRow label={t('money.invoice.refundReason')} htmlFor="refund-reason">
                <Input id="refund-reason" value={reason} onChange={(e) => setReason(e.target.value)} />
              </FieldRow>
            </>
          ) : null}
          <div className="flex justify-end gap-2 pt-2">
            <Button variant="ghost" onClick={onClose}>
              {t('records.cancel')}
            </Button>
            {left && left.amountMicros > 0 ? (
              <Button variant="danger" disabled={busy || tooMuch || nothing} onClick={() => void refund()} data-testid="refund-submit">
                {backWords(asked && !tooMuch && !nothing ? asked : (most ?? { back: left.amountMicros, fee: 0 }), left.currency, cash ? 'money.refund.cashAction' : 'money.refund.actionAmount', 'money.refund.actionAmountFee')}
              </Button>
            ) : null}
          </div>
        </div>
      </DialogContent>
    </Dialog>
  );
}
