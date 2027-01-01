// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, Dialog, DialogContent, FieldRow, Input, Mono, Notice, Skeleton, Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from '@mados/ui';
import { useState, type ReactNode } from 'react';
import { useToolQuery } from '../../api/api-context.tsx';
import type { ToolOutput } from '../../api/tools.generated.ts';
import type { ToolCallError } from '../../api/tools.ts';
import { useApp } from '../../app-context.tsx';
import { usePaidByWord } from '../../shared/paid-by.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { PersonName } from '../../shared/people.tsx';
import { MoneyInput } from '../../shared/money-input.tsx';
import { useAct, useIntent, useMoney } from '../common.tsx';
import { mostBack, refundGiving } from './processing-fee.ts';
import { useHandBack, useLeftAtOpen, useRefundedSoFar } from './transaction-panel.tsx';
import { PAYMENT_READS, TONE } from './types.ts';
import { ProviderText, plainOf } from '../../shared/provider-text.tsx';
import { usePagedList } from '../../shared/pages.tsx';

type Invoice = ToolOutput<'payments.invoices.pdf'>['invoice'];
type Transaction = ToolOutput<'payments.transactions.list'>['transactions'][number];

export const REFUND_READS = [...PAYMENT_READS, 'activity-log.list'] as const;

function Part({ title, testId, children }: { title: string; testId: string; children: ReactNode }) {
  return (
    <section className="flex flex-col gap-4" data-testid={testId}>
      <h2 className="min-w-0 text-title-sm text-text">{title}</h2>
      {children}
    </section>
  );
}

export function InvoicePayments({ invoice }: { invoice: Invoice }) {
  const { t } = useApp();
  const list = useToolQuery('payments.transactions.list', { invoiceId: invoice.id, limit: 200 });
  const [refunding, setRefunding] = useState<Transaction | null>(null);
  const rows = (list.data?.transactions ?? []).filter((x) => x.kind !== 'payout');
  if ((list.error && !list.data) || (list.data && rows.length === 0)) return null;
  return (
    <Part title={t('money.invoice.paymentsTitle')} testId="invoice-payments">
      {list.loading && !list.data ? <Skeleton className="h-16 w-full" /> : null}
      {rows.length > 0 ? (
        <div className="overflow-x-auto rounded-md border border-border">
          <Table phone={[1, 4, 5, 6]}>
            <TableHeader>
              <TableRow>
                <TableHead>{t('money.invoice.paymentDate')}</TableHead>
                <TableHead>{t('money.invoice.paymentKind')}</TableHead>
                <TableHead>{t('money.invoice.method')}</TableHead>
                <TableHead className="text-end">{t('money.invoice.amount')}</TableHead>
                <TableHead>{t('money.invoice.paymentStatus')}</TableHead>
                <TableHead className="w-28">
                  <span className="sr-only">{t('money.payments.actions')}</span>
                </TableHead>
              </TableRow>
            </TableHeader>
            <TableBody>
              {rows.map((x) => (
                <PaymentRow key={x.id} transaction={x} onRefund={() => setRefunding(x)} />
              ))}
            </TableBody>
          </Table>
        </div>
      ) : null}
      {refunding ? <RefundDialog invoice={invoice} transaction={refunding} onClose={() => setRefunding(null)} /> : null}
    </Part>
  );
}

function PaymentRow({ transaction: x, onRefund }: { transaction: Transaction; onRefund: () => void }) {
  const { t, format } = useApp();
  const paidByWord = usePaidByWord();
  const money = useMoney();
  const left = x.refundable?.amountMicros ?? 0;
  const refundable = x.kind === 'payment' && x.status === 'succeeded' && left > 0 && (x.dispute === null || x.dispute.status === 'inquiry' || x.dispute.status === 'closed');
  const status = x.kind === 'payment' && (x.refunded?.amountMicros ?? 0) > 0 ? (left > 0 ? 'partly-refunded' : 'refunded') : x.status;
  return (
    <TableRow data-testid={`invoice-payment-${x.kind}`}>
      <TableCell className="whitespace-nowrap">{format.date(new Date(x.at))}</TableCell>
      <TableCell>{t(x.kind === 'refund' ? 'money.invoice.kind.refund' : 'money.invoice.kind.payment')}</TableCell>
      <TableCell>{paidByWord(x)}</TableCell>
      <TableCell className="text-end">
        <span className="flex flex-col items-end">
          <Mono className={x.kind === 'refund' ? 'text-text-secondary' : 'text-text'}>{x.kind === 'refund' ? `−${money(x.amount)}` : money(x.amount)}</Mono>
          {x.fee && x.fee.amountMicros > 0 ? (
            <span className="text-small text-text-muted" data-testid="invoice-payment-fee">
              {t('money.transaction.feeIncluded', { amount: money(x.fee) })}
            </span>
          ) : null}
        </span>
      </TableCell>
      <TableCell>
        <span className="flex flex-wrap items-center gap-1.5">
          <Badge tone={TONE[status] ?? 'neutral'}>{t(`money.status.${status}` as MessageKey)}</Badge>
          {x.dispute ? <Badge tone={x.dispute.status === 'won' || x.dispute.status === 'closed' ? 'neutral' : x.dispute.status === 'inquiry' ? 'warning' : 'danger'}>{t(`money.invoice.dispute.${x.dispute.status}` as MessageKey)}</Badge> : null}
        </span>
      </TableCell>
      <TableCell className="text-end">
        {refundable ? (
          <Button size="sm" variant="ghost" onClick={onRefund} data-testid="invoice-refund">
            {t('money.invoice.refund')}
          </Button>
        ) : null}
      </TableCell>
    </TableRow>
  );
}

function RefundDialog({ invoice, transaction, onClose }: { invoice: Invoice; transaction: Transaction; onClose: () => void }) {
  const { t } = useApp();
  const act = useAct();
  const intent = useIntent();
  const money = useMoney();
  const read = useToolQuery('payments.payments.get', { id: transaction.id });
  const payment = read.data && read.data.id === transaction.id ? read.data : null;
  const [typed, setTyped] = useState<number | null | undefined>(undefined);
  const [reason, setReason] = useState('');
  const [error, setError] = useState<Pick<ToolCallError, 'message' | 'fieldMessage'> | null>(null);
  const [busy, setBusy] = useState(false);
  const atOpen = useLeftAtOpen(payment);
  const soFar = useRefundedSoFar(payment);
  const currency = transaction.amount.currency;
  const most = payment ? mostBack(payment) : null;
  const left = most?.back ?? 0;
  const amount = typed === undefined ? (most ? most.back : null) : typed;
  const asked = payment && amount !== null ? refundGiving(payment, amount) : null;
  const tooMuch = amount !== null && amount > left;
  const nothing = amount === null || amount <= 0 || !asked || asked.part <= 0;
  const said = (micros: number) => money({ amountMicros: micros, currency });
  const { handBack } = useHandBack(payment);
  const refund = async () => {
    if (nothing || tooMuch || !asked) return;
    setBusy(true);
    setError(null);
    const done = await act({
      tool: 'payments.refunds.create',
      input: { paymentId: transaction.id, amount: { amountMicros: asked.part, currency }, ...(atOpen.left && !handBack ? { left: atOpen.left } : {}), ...(reason.trim() ? { reason: reason.trim() } : {}) },
      intent,
      done: (out) =>
        out.refund.status === 'failed'
          ? t('money.invoice.refundFailed', { reason: plainOf(out.refund.failure ?? '') })
          : out.refund.status === 'pending'
            ? t('money.invoice.refundPending', { amount: money(out.refund.amount) })
            : t('money.invoice.refundDone', { amount: money(out.refund.amount), number: invoice.number }),
      refresh: REFUND_READS,
      undoable: false,
      onError: (caught) => {
        setError(caught);
        if (caught.fieldMessage('left') !== null) void read.refresh().then(atOpen.renew);
        return true;
      },
    });
    setBusy(false);
    if (done?.earlier) setError({ message: '', fieldMessage: (path) => (path === 'left' ? '' : null) });
    else if (done) onClose();
  };
  return (
    <Dialog open={payment !== null || read.error !== null} onOpenChange={(next) => (next || busy ? null : onClose())}>
      <DialogContent
        title={t('money.invoice.refundTitle')}
        description={most ? (most.fee > 0 ? t('money.invoice.refundDescriptionFee', { amount: said(most.back), fee: said(most.fee) }) : t('money.invoice.refundDescription', { amount: said(most.back) })) : ''}
        closeLabel={t('shell.close')}
        data-testid="refund-dialog"
      >
        <div className="flex flex-col gap-3">
          {read.error && !payment ? <Notice tone="danger" title={t('money.readError')} description={read.error.message} /> : null}
          {error && !error.fieldMessage('amount') ? <Notice tone="danger" title={t('money.invoice.refundRefused')} description={(error.fieldMessage('left') !== null && soFar) || <ProviderText message={error.message} />} /> : null}
          {soFar && !error ? <p className="text-body text-text-secondary">{soFar}</p> : null}
          {handBack ? <p className="text-body text-text-secondary">{handBack(said(asked?.back ?? left))}</p> : null}
          <FieldRow label={t('money.invoice.amount')} htmlFor="refund-amount" error={tooMuch ? t('money.invoice.refundTooMuch', { amount: said(left) }) : (error?.fieldMessage('amount') ?? null)}>
            <MoneyInput id="refund-amount" value={amount} onChange={setTyped} currency={currency} />
          </FieldRow>
          <FieldRow label={t('money.invoice.refundReason')} htmlFor="refund-reason">
            <Input id="refund-reason" value={reason} onChange={(e) => setReason(e.target.value)} />
          </FieldRow>
          <div className="flex justify-end gap-2 pt-2">
            <Button variant="ghost" disabled={busy} onClick={onClose}>
              {t('records.cancel')}
            </Button>
            <Button variant="danger" disabled={busy || nothing || tooMuch} onClick={() => void refund()} data-testid="refund-submit">
              {handBack ? t('money.refund.byHandAction', { amount: said(amount ?? 0) }) : asked && asked.fee > 0 && !tooMuch ? t('money.invoice.refundWithFee', { amount: said(asked.back), fee: said(asked.fee) }) : amount === left ? t('money.invoice.refundAll') : t('money.invoice.refundPart')}
            </Button>
          </div>
        </div>
      </DialogContent>
    </Dialog>
  );
}

const DID: Record<string, MessageKey> = {
  'payments.invoices.create': 'money.invoice.did.create',
  'payments.invoices.update': 'money.invoice.did.update',
  'payments.invoices.send': 'money.invoice.did.send',
  'payments.invoices.revise': 'money.invoice.did.update',
  'payments.payment-link.send': 'money.invoice.did.send',
  'payments.invoices.void': 'money.invoice.did.void',
  'payments.invoices.close': 'money.invoice.did.close',
  'payments.invoices.record-payment': 'money.invoice.did.recordPayment',
  'calendars.bookings.mark-paid': 'money.invoice.did.recordPayment',
  'payments.invoices.pay': 'money.invoice.did.pay',
  'payments.refunds.create': 'money.invoice.did.refund',
  'payments.invoices.reminders.run': 'money.invoice.did.reminder',
  'payments.invoices.schedules.issue': 'money.invoice.did.issued',
  'payments.estimates.respond': 'money.invoice.did.fromEstimate',
  'payments.events.receive': 'money.invoice.did.provider',
  'activity-log.undo': 'money.invoice.did.undo',
};

const BY: Record<string, MessageKey> = {
  visitor: 'money.invoice.by.visitor',
  member: 'money.invoice.by.member',
  system: 'money.invoice.by.system',
  provider: 'money.invoice.by.provider',
  workflow: 'money.invoice.by.workflow',
  app: 'money.invoice.by.app',
  import: 'money.invoice.by.import',
};

function didOf(e: ToolOutput<'activity-log.list'>['entries'][number]): MessageKey {
  const did = DID[e.action] ?? 'money.invoice.did.update';
  const rose = (l: (typeof e.lines)[number], field: string) => {
    const of = (row: unknown) => Number((row as Record<string, unknown> | null)?.[field] ?? 0);
    return of(l.after) - of(l.before);
  };
  const calledOff = did === 'money.invoice.did.recordPayment' && e.lines.some((l) => rose(l, 'processing_micros') < 0 && rose(l, 'paid_micros') === 0);
  return calledOff ? 'money.invoice.did.recordPaymentCalledOff' : did;
}

export function InvoiceHistory({ invoiceId }: { invoiceId: string }) {
  const { t, format } = useApp();
  const log = usePagedList('activity-log.list', { recordId: invoiceId, limit: 50 });
  const entries = log.data?.entries ?? [];
  if (log.error || (log.data && entries.length === 0)) return null;
  return (
    <Part title={t('money.invoice.historyTitle')} testId="invoice-history">
      {log.loading && !log.data ? <Skeleton className="h-10 w-full" /> : null}
      <ol className="flex flex-col gap-3 border-s border-border ps-4">
        {entries.map((e) => (
          <li key={e.id} className="flex flex-col" data-testid="invoice-history-entry">
            <span className="text-body text-text">{t(didOf(e))}</span>
            <span className="text-small text-text-muted">
              {format.dateTime(new Date(e.at))}
              {' · '}
              {e.principal.kind === 'user' ? <PersonName userId={e.principal.id} /> : t(BY[e.principal.kind] ?? 'money.invoice.by.other')}
            </span>
          </li>
        ))}
      </ol>
      {log.pager}
    </Part>
  );
}
