// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, Checkbox, FieldRow, Icon, Input, Label, Mono, Notice, Sheet, SheetContent, Skeleton, Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from '@mados/ui';
import { PackageCheck, Undo2 } from 'lucide-react';
import { useState } from 'react';
import { useToolQuery } from '../../api/api-context.tsx';
import type { ToolOutput } from '../../api/tools.generated.ts';
import type { ToolCallError } from '../../api/tools.ts';
import { useApp } from '../../app-context.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { ContactName, todayIn, useAct, useMoney } from '../common.tsx';
import { ConfirmDialog, DetailList, DetailRow } from './list-parts.tsx';
import { leftOf, RefundDialog, useAccountName } from './transaction-panel.tsx';
import { PAYMENT_READS, TONE } from './types.ts';

export type OrderRow = ToolOutput<'payments.orders.list'>['orders'][number];

export function useOrderSource(): (o: Pick<OrderRow, 'source' | 'imported'>) => string {
  const { t } = useApp();
  return (o) => (o.source === 'upsell' ? t('money.orderPanel.fromUpsell') : o.imported ? (o.source ?? t('money.orderPanel.fromImport')) : t('money.orderPanel.fromCheckout'));
}

export function OrderPanel({ order, onClose }: { order: OrderRow | null; onClose: () => void }) {
  const { t, format } = useApp();
  const sourceWord = useOrderSource();
  const money = useMoney();
  const [refunding, setRefunding] = useState<string | null>(null);
  const o = order;
  return (
    <Sheet open={o !== null} onOpenChange={(next) => (next ? null : onClose())}>
      <SheetContent title={o ? t('money.orderPanel.title', { number: o.number }) : ''} {...(o ? { description: format.dateTime(new Date(o.createdAt)) } : {})} closeLabel={t('shell.close')} className="w-160" data-testid="order-panel">
        {o ? (
          <div className="flex flex-col gap-6">
            <div className="flex flex-wrap items-center gap-2">
              <Badge tone={TONE[o.status] ?? 'neutral'}>{t(`money.status.${o.status}` as MessageKey)}</Badge>
              <Badge tone={TONE[o.fulfilment] ?? 'neutral'}>{t(`money.status.${o.fulfilment}` as MessageKey)}</Badge>
              {o.imported ? <Badge tone="neutral">{t('money.orderPanel.imported')}</Badge> : null}
            </div>
            <DetailList>
              <DetailRow label={t('money.invoice.contact')}>
                <ContactName id={o.contactId} />
              </DetailRow>
              <DetailRow label={t('money.orderPanel.source')}>{sourceWord(o)}</DetailRow>
              <DetailRow label={t('money.orderPanel.delivery')}>{o.pickup ? t('money.orderPanel.pickup') : o.shipping ? t('money.orderPanel.shipped') : '—'}</DetailRow>
              {o.tracking ? (
                <DetailRow label={t('money.orderPanel.tracking')}>
                  <Mono>{o.tracking.carrier ? `${o.tracking.carrier} · ${o.tracking.number}` : o.tracking.number}</Mono>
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
                    <TableHead className="text-end">{t('money.orderPanel.sent')}</TableHead>
                    <TableHead className="text-end">{t('money.orderPanel.unit')}</TableHead>
                    <TableHead className="text-end">{t('money.invoice.amount')}</TableHead>
                  </TableRow>
                </TableHeader>
                <TableBody>
                  {o.lines.map((l) => (
                    <TableRow key={l.id}>
                      <TableCell>{l.description}</TableCell>
                      <TableCell className="text-end">
                        <Mono>{format.number(l.quantity)}</Mono>
                      </TableCell>
                      <TableCell className="text-end">
                        <Mono>{format.number(l.fulfilled)}</Mono>
                      </TableCell>
                      <TableCell className="text-end">
                        <Mono>{money(l.unitAmount)}</Mono>
                      </TableCell>
                      <TableCell className="text-end">
                        <Mono>{money(l.total)}</Mono>
                      </TableCell>
                    </TableRow>
                  ))}
                </TableBody>
              </Table>
              <dl className="flex flex-col items-end gap-1 pt-2" data-testid="order-totals">
                {o.discount.amountMicros > 0 ? <Total label={o.couponCode ? t('money.orderPanel.discountCode', { code: o.couponCode }) : t('money.orderPanel.discount')} value={`−${money(o.discount)}`} /> : null}
                {o.shipping ? <Total label={t('money.orderPanel.shipping')} value={money(o.shipping)} /> : null}
                {o.tax.amountMicros > 0 ? <Total label={t('money.orderPanel.tax')} value={money(o.tax)} /> : null}
                <Total label={t('money.orderPanel.total')} value={money(o.total)} strong />
              </dl>
            </section>
            {o.paymentIds.length > 0 ? (
              <section className="flex flex-col gap-2">
                <h3 className="text-heading text-text">{t('money.orderPanel.payments')}</h3>
                {o.paymentIds.map((id) => (
                  <PaymentLine key={id} id={id} onRefund={() => setRefunding(id)} />
                ))}
              </section>
            ) : null}
            {o.status === 'unpaid' && o.paymentIds.length > 0 ? <ByHand order={o} /> : null}
            {o.fulfilment !== 'fulfilled' && o.status !== 'refunded' ? <Fulfil order={o} /> : null}
          </div>
        ) : null}
        <RefundDialog paymentId={refunding} onClose={() => setRefunding(null)} />
      </SheetContent>
    </Sheet>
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
          {p.dispute ? <Badge tone={p.dispute.lost ? 'danger' : 'warning'}>{t(`money.transactionPanel.dispute.${p.dispute.stage}` as MessageKey)}</Badge> : null}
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
        <Button size="sm" onClick={onRefund} data-testid="order-refund">
          <Icon icon={Undo2} size="sm" />
          {t('money.refund.action')}
        </Button>
      ) : null}
    </div>
  );
}

function ByHand({ order }: { order: OrderRow }) {
  const { t } = useApp();
  const act = useAct();
  const [asking, setAsking] = useState<'paid' | 'unpaid' | null>(null);
  const [paidOn, setPaidOn] = useState(() => todayIn(Intl.DateTimeFormat().resolvedOptions().timeZone));
  const [note, setNote] = useState('');
  const [busy, setBusy] = useState(false);
  const run = async () => {
    setBusy(true);
    if (asking === 'paid')
      await act({ tool: 'payments.orders.mark-paid', input: { id: order.id, ...(paidOn ? { paidOn } : {}), ...(note.trim() ? { note: note.trim() } : {}) }, done: () => t('money.orderPanel.markedPaid', { number: order.number }), refresh: PAYMENT_READS, undoable: false });
    else await act({ tool: 'payments.orders.mark-unpaid', input: { id: order.id, ...(note.trim() ? { reason: note.trim() } : {}) }, done: () => t('money.orderPanel.markedUnpaid', { number: order.number }), refresh: PAYMENT_READS, undoable: false });
    setBusy(false);
    setAsking(null);
    setNote('');
  };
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
        description={asking === 'paid' ? t('money.orderPanel.markPaidDescription') : t('money.orderPanel.markUnpaidDescription')}
        confirm={asking === 'paid' ? t('money.orderPanel.markPaid') : t('money.orderPanel.markUnpaid')}
        keep={t('records.cancel')}
        tone={asking === 'paid' ? 'primary' : 'danger'}
        busy={busy}
        onConfirm={() => void run()}
        onClose={() => setAsking(null)}
        testId="order-by-hand-confirm"
      >
        {asking === 'paid' ? (
          <FieldRow label={t('money.orderPanel.paidOn')} htmlFor="order-paid-on">
            <Input id="order-paid-on" type="date" value={paidOn} max={todayIn(Intl.DateTimeFormat().resolvedOptions().timeZone)} onChange={(e) => setPaidOn(e.target.value)} />
          </FieldRow>
        ) : null}
        <FieldRow label={asking === 'paid' ? t('money.orderPanel.note') : t('money.refund.reason')} htmlFor="order-by-hand-note">
          <Input id="order-by-hand-note" value={note} onChange={(e) => setNote(e.target.value)} />
        </FieldRow>
      </ConfirmDialog>
    </section>
  );
}

function Fulfil({ order }: { order: OrderRow }) {
  const { t } = useApp();
  const act = useAct();
  const open = order.lines.filter((l) => l.quantity > l.fulfilled);
  const [counts, setCounts] = useState<Record<string, string>>(() => Object.fromEntries(open.map((l) => [l.id, String(l.quantity - l.fulfilled)])));
  const [carrier, setCarrier] = useState('');
  const [tracking, setTracking] = useState('');
  const [notify, setNotify] = useState(true);
  const [error, setError] = useState<ToolCallError | null>(null);
  const [busy, setBusy] = useState(false);
  const lines = open.flatMap((l) => {
    const raw = counts[l.id] ?? '';
    const n = /^\d+$/.test(raw.trim()) ? Number(raw) : 0;
    return n > 0 ? [{ lineId: l.id, quantity: Math.min(n, l.quantity - l.fulfilled) }] : [];
  });
  const send = async () => {
    setBusy(true);
    setError(null);
    await act({
      tool: 'payments.orders.fulfil',
      input: { id: order.id, lines, ...(tracking.trim() ? { tracking: { number: tracking.trim(), ...(carrier.trim() ? { carrier: carrier.trim() } : {}) } } : {}), notify },
      done: () => t('money.order.fulfilled', { number: order.number }),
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
      <h3 className="text-heading text-text">{t('money.orderPanel.fulfil')}</h3>
      {error ? <Notice tone="danger" title={t('money.orderPanel.notSent')} description={error.message} /> : null}
      {open.map((l) => (
        <div key={l.id} className="flex items-center justify-between gap-3">
          <label htmlFor={`fulfil-${l.id}`} className="min-w-0 flex-1 truncate text-body text-text">
            {l.description}
          </label>
          <Input id={`fulfil-${l.id}`} inputMode="numeric" className="w-20" value={counts[l.id] ?? ''} onChange={(e) => setCounts({ ...counts, [l.id]: e.target.value })} />
          <span className="w-16 text-small text-text-muted">{t('money.orderPanel.ofLeft', { left: l.quantity - l.fulfilled })}</span>
        </div>
      ))}
      <div className="flex flex-wrap gap-3">
        <FieldRow className="min-w-40 flex-1" label={t('money.orderPanel.carrier')} htmlFor="fulfil-carrier">
          <Input id="fulfil-carrier" value={carrier} onChange={(e) => setCarrier(e.target.value)} />
        </FieldRow>
        <FieldRow className="min-w-40 flex-1" label={t('money.orderPanel.trackingNumber')} htmlFor="fulfil-tracking">
          <Input id="fulfil-tracking" value={tracking} onChange={(e) => setTracking(e.target.value)} />
        </FieldRow>
      </div>
      <div className="flex items-center gap-2">
        <Checkbox id="fulfil-notify" checked={notify} onCheckedChange={(v) => setNotify(v === true)} />
        <Label htmlFor="fulfil-notify">{t('money.orderPanel.notify')}</Label>
      </div>
      <Button variant="primary" className="self-start" disabled={busy || lines.length === 0} onClick={() => void send()} data-testid="order-fulfil-submit">
        <Icon icon={PackageCheck} size="sm" />
        {t('money.orderPanel.markSent')}
      </Button>
    </section>
  );
}
