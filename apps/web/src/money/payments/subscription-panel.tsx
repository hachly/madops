// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, Dialog, DialogContent, FieldRow, Icon, Input, Mono, Notice, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Sheet, SheetContent, Skeleton, Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from '@mados/ui';
import { ArrowRightLeft, CreditCard, Pause, Play, Plus, RefreshCw, Repeat, Send, Trash2, XCircle } from 'lucide-react';
import { Link, useParams } from '@tanstack/react-router';
import { useState } from 'react';
import { useApi, useToolQuery } from '../../api/api-context.tsx';
import type { ToolOutput } from '../../api/tools.generated.ts';
import type { ToolCallError } from '../../api/tools.ts';
import { useApp } from '../../app-context.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { contactKind } from '../../records/kinds.ts';
import { RecordPicker } from '../../shared/record-picker.tsx';
import { ContactName, errorOf, todayIn, useAct, useLocalDate, useMoney, type Money } from '../common.tsx';
import { CardLinkDialog } from './card-link-dialog.tsx';
import { useAllProducts } from './commerce-data.ts';
import { usePriceLabel } from './lines-editor.tsx';
import { useCopyLink } from './links-list.tsx';
import { ConfirmDialog, DetailList, DetailRow, sumByCurrency } from './list-parts.tsx';
import { shownStatus, useAccountName } from './transaction-panel.tsx';
import { PAYMENT_READS, TONE } from './types.ts';
import { paymentAccountNames } from '../../shared/payment-account-name.ts';

export type SubscriptionRow = ToolOutput<'payments.subscriptions.list'>['subscriptions'][number];
type PaymentOut = NonNullable<ToolOutput<'payments.subscriptions.create'>['payment']>;

const times = (m: Money, quantity: number): Money => ({ amountMicros: Number(BigInt(m.amountMicros) * BigInt(quantity)), currency: m.currency });

export function usePaidWords(): (payment: PaymentOut | null, paid: string) => string {
  const { t } = useApp();
  return (payment, paid) => (payment === null ? t('money.subscriptionPanel.nothingOwed') : payment.check ? t('money.subscriptionPanel.bankCheck') : payment.status === 'processing' ? t('money.subscriptionPanel.processing') : paid);
}

export function useCardLabel(): (card: { brand: string; last4: string; expMonth: number; expYear: number }) => string {
  const { t } = useApp();
  return (c) => t('money.card.label', { brand: c.brand.charAt(0).toUpperCase() + c.brand.slice(1), last4: c.last4, month: String(c.expMonth).padStart(2, '0'), year: String(c.expYear).slice(-2) });
}

export function SubscriptionPanel({ subscription, onClose }: { subscription: SubscriptionRow | null; onClose: () => void }) {
  const { t, format } = useApp();
  const act = useAct();
  const money = useMoney();
  const localDate = useLocalDate();
  const paidWords = usePaidWords();
  const priceLabel = usePriceLabel();
  const cardLabel = useCardLabel();
  const accountName = useAccountName();
  const { prices } = useAllProducts();
  const { subAccountId = '' } = useParams({ strict: false });
  const s = subscription;
  const detail = useToolQuery('payments.subscriptions.get', s ? { id: s.id } : null).data ?? null;
  const cards = useToolQuery('payments.cards.list', s ? { contactId: s.contactId } : null);
  const charges = useToolQuery('payments.transactions.list', s ? { contactId: s.contactId, limit: 200 } : null);
  const accounts = useToolQuery('payments.accounts.list', {});
  const [changing, setChanging] = useState(false);
  const [moving, setMoving] = useState(false);
  const [confirm, setConfirm] = useState<'cancel-now' | 'retry' | null>(null);
  const [busy, setBusy] = useState(false);
  const priced = s ? prices.get(s.priceId) : undefined;
  const scheduled = s?.scheduledChange ? prices.get(s.scheduledChange.priceId) : undefined;
  const card = detail?.card ?? (s?.paymentMethodId ? cards.data?.cards.find((c) => c.id === s.paymentMethodId) : undefined);
  const mine = (charges.data?.transactions ?? []).filter((x) => s !== null && x.subscriptionId === s.id);
  const otherAccounts = (accounts.data?.accounts ?? []).filter((a) => s !== null && a.id !== s.paymentAccountId && a.status === 'ready');
  const live = s !== null && s.status !== 'cancelled';
  const run = async (fn: () => Promise<unknown>) => {
    setBusy(true);
    await fn();
    setBusy(false);
    setConfirm(null);
  };
  const pause = (action: 'pause' | 'resume') => s && void act({ tool: 'payments.subscriptions.pause', input: { id: s.id, action }, done: () => t(action === 'pause' ? 'money.subscription.paused' : 'money.subscription.resumed'), refresh: PAYMENT_READS });
  const cancelAtEnd = () => s && void act({ tool: 'payments.subscriptions.cancel', input: { id: s.id, at: 'period-end' }, done: () => t('money.subscription.cancelling'), refresh: PAYMENT_READS });
  const cancelNow = () => s && void run(() => act({ tool: 'payments.subscriptions.cancel', input: { id: s.id, at: 'now' }, done: () => t('money.subscription.cancelled'), refresh: PAYMENT_READS, undoable: false }));
  const [updatingCard, setUpdatingCard] = useState(false);
  const startsLater = detail?.startsAt ? detail.startsAt.slice(0, 10) > todayIn('UTC') : false;
  const retry = () =>
    s && void run(() => act({ tool: 'payments.subscriptions.retry', input: { id: s.id }, done: (r) => paidWords(r.payment, t('money.subscriptionPanel.retried')), refresh: PAYMENT_READS, undoable: false }));
  return (
    <Sheet open={s !== null} onOpenChange={(next) => (next ? null : onClose())}>
      <SheetContent title={detail?.productName ?? (priced ? priced.product.name : t('money.transaction.subscription'))} {...(s ? { description: <ContactName id={s.contactId} /> } : {})} closeLabel={t('shell.close')} className="w-140" data-testid="subscription-panel">
        {s ? (
          <div className="flex flex-col gap-6">
            <div className="flex flex-wrap items-center gap-2">
              <Badge tone={TONE[s.status] ?? 'neutral'}>{t(`money.status.${s.status}` as MessageKey)}</Badge>
              {startsLater && detail?.startsAt ? <Badge tone="accent">{t('money.subscriptionPanel.startsBadge', { date: localDate(detail.startsAt.slice(0, 10)) })}</Badge> : null}
              {s.cancelAtPeriodEnd && s.status === 'paused' ? <Badge tone="warning">{t('money.subscription.endsAtPeriodEnd')}</Badge> : null}
            </div>
            {s.scheduledChange ? (
              <Notice
                tone="info"
                title={t('money.subscriptionPanel.scheduledTitle', { date: format.date(new Date(s.scheduledChange.at)) })}
                description={t('money.subscriptionPanel.scheduled', { price: scheduled ? `${scheduled.product.name}, ${priceLabel(scheduled.price)}` : '—', quantity: format.number(s.scheduledChange.quantity) })}
                data-testid="subscription-scheduled"
              />
            ) : null}
            <div className="flex flex-wrap gap-2">
              {live ? (
                <Button size="sm" onClick={() => setChanging(true)} data-testid="subscription-change">
                  <Icon icon={Repeat} size="sm" />
                  {t('money.subscriptionPanel.change')}
                </Button>
              ) : null}
              {s.status === 'past-due' ? (
                <Button size="sm" onClick={() => setConfirm('retry')} data-testid="subscription-retry">
                  <Icon icon={RefreshCw} size="sm" />
                  {t('money.subscriptionPanel.retry')}
                </Button>
              ) : null}
              {live && s.status !== 'moving' ? (
                s.status === 'paused' ? (
                  <Button size="sm" onClick={() => pause('resume')} data-testid="subscription-resume">
                    <Icon icon={Play} size="sm" />
                    {t('money.subscription.resume')}
                  </Button>
                ) : (
                  <Button size="sm" onClick={() => pause('pause')} data-testid="subscription-pause">
                    <Icon icon={Pause} size="sm" />
                    {t('money.subscription.pause')}
                  </Button>
                )
              ) : null}
              {live && otherAccounts.length > 0 && s.status !== 'moving' ? (
                <Button size="sm" onClick={() => setMoving(true)} data-testid="subscription-move">
                  <Icon icon={ArrowRightLeft} size="sm" />
                  {t('money.subscriptionPanel.move')}
                </Button>
              ) : null}
              {live && !s.cancelAtPeriodEnd ? (
                <Button size="sm" onClick={cancelAtEnd} data-testid="subscription-cancel-end">
                  {t('money.subscription.cancelAtEnd')}
                </Button>
              ) : null}
              {live ? (
                <Button size="sm" variant="danger" onClick={() => setConfirm('cancel-now')} data-testid="subscription-cancel-now">
                  <Icon icon={XCircle} size="sm" />
                  {t('money.subscription.cancelNow')}
                </Button>
              ) : null}
            </div>
            <DetailList title={t('money.subscriptionPanel.plan')}>
              <DetailRow label={t('money.subscriptionPanel.price')} testId="subscription-sold-at">
                <Mono>{detail?.unitAmount && detail.recurring ? priceLabel({ id: detail.priceId, amount: detail.unitAmount, recurring: detail.recurring, active: true }) : priced ? priceLabel(priced.price) : '—'}</Mono>
              </DetailRow>
              <DetailRow label={t('money.lines.quantity')}>
                <Mono>{format.number(s.quantity)}</Mono>
              </DetailRow>
              <DetailRow label={t('money.subscriptionPanel.each')} testId="subscription-amount">
                <Mono>{detail?.unitAmount ? money(times(detail.unitAmount, s.quantity)) : priced ? money(times(priced.price.amount, s.quantity)) : '—'}</Mono>
              </DetailRow>
              {detail?.startsAt ? (
                <DetailRow label={t('money.subscriptionPanel.billsFrom')} testId="subscription-starts">
                  {localDate(detail.startsAt.slice(0, 10))}
                </DetailRow>
              ) : null}
              {s.couponCode ? (
                <DetailRow label={t('money.subscriptionPanel.coupon')}>
                  <Mono>{s.couponCode}</Mono>
                </DetailRow>
              ) : null}
              <DetailRow label={s.status === 'paused' ? t('money.subscriptionPanel.resumes') : s.cancelAtPeriodEnd ? t('money.subscriptionPanel.ends') : t('money.subscription.renews')}>
                {s.status === 'cancelled' ? '—' : s.status === 'paused' ? (s.resumesOn ? format.date(new Date(`${s.resumesOn}T12:00:00`)) : t('money.subscriptionPanel.byHand')) : format.date(new Date(s.currentPeriodEnd))}
              </DetailRow>
              {detail?.nextCharge ? (
                <DetailRow label={t('money.subscriptionPanel.nextCharge')} testId="subscription-next-charge">
                  <span className="flex flex-col items-end">
                    <Mono>{money(detail.nextCharge.total)}</Mono>
                    <span className="text-small text-text-muted">
                      {(() => {
                        const date = format.date(new Date(detail.nextCharge.at));
                        const taxed = detail.nextCharge.tax.amountMicros > 0;
                        if (detail.couponCode) return taxed ? t('money.subscriptionPanel.nextChargeCouponTax', { date, code: detail.couponCode, tax: money(detail.nextCharge.tax) }) : t('money.subscriptionPanel.nextChargeCoupon', { date, code: detail.couponCode });
                        return taxed ? t('money.subscriptionPanel.nextChargeWithTax', { date, tax: money(detail.nextCharge.tax) }) : t('money.subscriptionPanel.nextChargeOn', { date });
                      })()}
                    </span>
                  </span>
                </DetailRow>
              ) : null}
            </DetailList>
            <DetailList title={t('money.subscriptionPanel.payment')}>
              <DetailRow label={t('money.subscriptionPanel.card')} testId="subscription-card">
                {s.paymentMethodId === null ? (
                  <span className="text-text-muted">{t('money.subscriptionPanel.noCard')}</span>
                ) : card ? (
                  <span className="inline-flex items-center gap-1.5">
                    <Icon icon={CreditCard} size="sm" className="text-text-muted" />
                    {cardLabel(card)}
                  </span>
                ) : (
                  <Skeleton className="h-4 w-24" />
                )}
              </DetailRow>
              {live ? (
                <div className="flex justify-end">
                  <Button size="sm" onClick={() => setUpdatingCard(true)} data-testid="subscription-update-card">
                    <Icon icon={CreditCard} size="sm" />
                    {t('money.subscriptionPanel.updateCard')}
                  </Button>
                </div>
              ) : null}
              <DetailRow label={t('money.transactionPanel.provider')}>{accountName(s.paymentAccountId) ?? '—'}</DetailRow>
            </DetailList>
            {charges.data && mine.length === 0 ? null : (
              <section className="flex flex-col gap-2">
                <h3 className="text-heading text-text">{t('money.subscriptionPanel.charges')}</h3>
                {!charges.data ? (
                  <Skeleton className="h-row w-full" />
                ) : (
                  <Table data-testid="subscription-charges">
                    <TableHeader>
                      <TableRow>
                        <TableHead>{t('money.transaction.date')}</TableHead>
                        <TableHead>{t('money.transaction.kind')}</TableHead>
                        <TableHead className="text-end">{t('money.invoice.amount')}</TableHead>
                        <TableHead>{t('money.payments.status')}</TableHead>
                      </TableRow>
                    </TableHeader>
                    <TableBody>
                      {mine.map((x) => (
                        <TableRow key={x.id}>
                          <TableCell>{format.date(new Date(x.at))}</TableCell>
                          <TableCell>{t(`money.transaction.${x.kind}` as MessageKey)}</TableCell>
                          <TableCell className="text-end">
                            <Mono>{x.kind === 'refund' ? `−${money(x.amount)}` : money(x.amount)}</Mono>
                          </TableCell>
                          <TableCell>
                            <Badge tone={TONE[shownStatus(x)] ?? 'neutral'}>{t(`money.status.${shownStatus(x)}` as MessageKey)}</Badge>
                          </TableCell>
                        </TableRow>
                      ))}
                    </TableBody>
                  </Table>
                )}
              </section>
            )}
            {detail && detail.invoices.length > 0 ? (
              <section className="flex flex-col gap-2" data-testid="subscription-invoices">
                <h3 className="text-heading text-text">{t('money.subscriptionPanel.invoices')}</h3>
                <ul className="flex flex-col divide-y divide-border rounded-md border border-border">
                  {detail.invoices.map((inv) => (
                    <li key={inv.id} className="flex items-center justify-between gap-3 px-3 py-2 text-body">
                      <Link to="/s/$subAccountId/payments/invoices/$invoiceId" params={{ subAccountId, invoiceId: inv.id }} className="truncate text-text-accent hover:underline">
                        {inv.name ?? inv.number}
                      </Link>
                      <span className="flex shrink-0 items-center gap-3">
                        <Badge tone={TONE[inv.status] ?? 'neutral'}>{t(`money.status.${inv.status}` as MessageKey)}</Badge>
                        <Mono>{money(inv.total)}</Mono>
                      </span>
                    </li>
                  ))}
                </ul>
              </section>
            ) : null}
          </div>
        ) : null}
        {s ? <CardLinkDialog open={updatingCard} contactId={s.contactId} subscriptionId={s.id} onClose={() => setUpdatingCard(false)} /> : null}
        <ChangePlanDialog open={changing} subscription={s} onClose={() => setChanging(false)} />
        <MoveDialog open={moving} subscription={s} accounts={otherAccounts} onClose={() => setMoving(false)} />
        <ConfirmDialog
          open={confirm === 'cancel-now'}
          title={t('money.subscriptionPanel.cancelNowTitle')}
          description={t('money.subscriptionPanel.cancelNowDescription')}
          confirm={t('money.subscription.cancelNow')}
          keep={t('money.subscriptionPanel.keep')}
          busy={busy}
          onConfirm={cancelNow}
          onClose={() => setConfirm(null)}
          testId="subscription-cancel-now-confirm"
        />
        <ConfirmDialog
          open={confirm === 'retry'}
          title={t('money.subscriptionPanel.retryTitle')}
          {...(card ? { description: t('money.subscriptionPanel.retryDescription', { card: cardLabel(card) }) } : {})}
          confirm={t('money.subscriptionPanel.retry')}
          keep={t('records.cancel')}
          tone="primary"
          busy={busy}
          onConfirm={retry}
          onClose={() => setConfirm(null)}
          testId="subscription-retry-confirm"
        />
      </SheetContent>
    </Sheet>
  );
}

function useRecurringPrices() {
  const { products } = useAllProducts();
  return products.flatMap((p) => p.prices.filter((x) => x.active && x.recurring !== null).map((price) => ({ product: p, price })));
}

function ChangePlanDialog({ open, subscription, onClose }: { open: boolean; subscription: SubscriptionRow | null; onClose: () => void }) {
  const { t, format } = useApp();
  const act = useAct();
  const money = useMoney();
  const priceLabel = usePriceLabel();
  const recurring = useRecurringPrices();
  const { prices } = useAllProducts();
  const [seen, setSeen] = useState<string | null>(null);
  const [priceId, setPriceId] = useState('');
  const [quantity, setQuantity] = useState('1');
  const [coupon, setCoupon] = useState('');
  const [at, setAt] = useState<'now' | 'period-end'>('now');
  const [error, setError] = useState<ToolCallError | null>(null);
  const [busy, setBusy] = useState(false);
  const s = subscription;
  const stamp = open && s ? s.id : null;
  if (stamp !== seen) {
    setSeen(stamp);
    setPriceId(s?.priceId ?? '');
    setQuantity(String(s?.quantity ?? 1));
    setCoupon(s?.couponCode ?? '');
    setAt('now');
    setError(null);
  }
  const qty = /^\d+$/.test(quantity.trim()) && Number(quantity) >= 1 ? Number(quantity) : null;
  const picked = prices.get(priceId);
  const planChanged = s !== null && (priceId !== s.priceId || qty !== s.quantity);
  const couponChanged = s !== null && coupon.trim().toUpperCase() !== (s.couponCode ?? '');
  const current = s ? prices.get(s.priceId) : undefined;
  const options = current && !recurring.some((r) => r.price.id === current.price.id) ? [current, ...recurring] : recurring;
  const save = async () => {
    if (!s || qty === null) return;
    setBusy(true);
    setError(null);
    const done = await act({
      tool: 'payments.subscriptions.update',
      input: { id: s.id, ...(planChanged ? { priceId, quantity: qty, at } : {}), ...(couponChanged ? { couponCode: coupon.trim() ? coupon.trim().toUpperCase() : null } : {}) },
      done: (r) => (r.proration ? t('money.subscriptionPanel.changedInvoiced', { number: r.proration.number, amount: money(r.proration.total) }) : planChanged && at === 'period-end' ? t('money.subscriptionPanel.changeScheduled') : t('money.subscriptionPanel.changed')),
      refresh: PAYMENT_READS,
      undoable: !(planChanged && at === 'now'),
      onError: (caught) => {
        setError(caught);
        return true;
      },
    });
    setBusy(false);
    if (done) onClose();
  };
  return (
    <Dialog open={open} onOpenChange={(next) => (next ? null : onClose())}>
      <DialogContent title={t('money.subscriptionPanel.changeTitle')} closeLabel={t('shell.close')} data-testid="subscription-change-dialog">
        <form
          className="flex flex-col gap-3"
          onSubmit={(e) => {
            e.preventDefault();
            void save();
          }}
        >
          {error && error.body.fields === undefined ? <Notice tone="danger" title={t('money.subscriptionPanel.refused')} description={error.message} /> : null}
          <FieldRow label={t('money.subscriptionPanel.price')} htmlFor="change-price" error={error?.fieldMessage('priceId') ?? null}>
            <Select value={priceId} onValueChange={setPriceId}>
              <SelectTrigger id="change-price" data-testid="change-price">
                <SelectValue placeholder={t('money.link.pickPrice')} />
              </SelectTrigger>
              <SelectContent>
                {options.map((o) => (
                  <SelectItem key={o.price.id} value={o.price.id}>
                    {t('money.link.priceOption', { name: o.product.name, price: priceLabel(o.price) })}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
          </FieldRow>
          <div className="grid gap-3 sm:grid-cols-2">
            <FieldRow label={t('money.lines.quantity')} htmlFor="change-quantity" error={error?.fieldMessage('quantity') ?? null}>
              <Input id="change-quantity" inputMode="numeric" value={quantity} onChange={(e) => setQuantity(e.target.value)} data-testid="change-quantity" />
            </FieldRow>
            <FieldRow label={t('money.subscriptionPanel.coupon')} htmlFor="change-coupon" error={error?.fieldMessage('couponCode') ?? null}>
              <Input id="change-coupon" value={coupon} onChange={(e) => setCoupon(e.target.value.toUpperCase())} placeholder={t('money.subscriptionPanel.couponNone')} data-testid="change-coupon" />
            </FieldRow>
          </div>
          {planChanged ? (
            <FieldRow label={t('money.subscriptionPanel.when')} htmlFor="change-when">
              <Select value={at} onValueChange={(v) => setAt(v as 'now' | 'period-end')}>
                <SelectTrigger id="change-when" data-testid="change-when">
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  <SelectItem value="now">{t('money.subscriptionPanel.whenNow')}</SelectItem>
                  <SelectItem value="period-end">{t('money.subscriptionPanel.whenEnd', { date: s ? format.date(new Date(s.currentPeriodEnd)) : '' })}</SelectItem>
                </SelectContent>
              </Select>
            </FieldRow>
          ) : null}
          {planChanged && picked && qty !== null ? (
            <p className="text-body text-text-secondary" data-testid="change-summary">
              {at === 'now' ? t('money.subscriptionPanel.nowSummary', { amount: money(times(picked.price.amount, qty)) }) : t('money.subscriptionPanel.endSummary', { amount: money(times(picked.price.amount, qty)) })}
            </p>
          ) : null}
          <div className="flex justify-end gap-2 pt-2">
            <Button variant="ghost" onClick={onClose}>
              {t('records.cancel')}
            </Button>
            <Button variant="primary" type="submit" disabled={busy || qty === null || !priceId || (!planChanged && !couponChanged)} data-testid="change-submit">
              {planChanged && at === 'now' ? t('money.subscriptionPanel.changeNow') : t('money.subscriptionPanel.save')}
            </Button>
          </div>
        </form>
      </DialogContent>
    </Dialog>
  );
}

function MoveDialog({ open, subscription, accounts, onClose }: { open: boolean; subscription: SubscriptionRow | null; accounts: ToolOutput<'payments.accounts.list'>['accounts']; onClose: () => void }) {
  const { t } = useApp();
  const act = useAct();
  const copy = useCopyLink();
  const accountName = useAccountName();
  const [to, setTo] = useState('');
  const [cardUrl, setCardUrl] = useState<string | null>(null);
  const [error, setError] = useState<ToolCallError | null>(null);
  const close = () => {
    setTo('');
    setCardUrl(null);
    setError(null);
    onClose();
  };
  const chosen = to || accounts[0]?.id || '';
  const move = async () => {
    if (!subscription || !chosen) return;
    const done = await act({
      tool: 'payments.subscriptions.move',
      input: { id: subscription.id, toPaymentAccountId: chosen },
      done: () => t('money.subscriptionPanel.moveStarted'),
      refresh: PAYMENT_READS,
      undoable: false,
      onError: (caught) => {
        setError(caught);
        return true;
      },
    });
    if (done) setCardUrl(done.cardUrl);
  };
  return (
    <Dialog open={open} onOpenChange={(next) => (next ? null : close())}>
      <DialogContent title={t('money.subscriptionPanel.moveTitle')} description={t('money.subscriptionPanel.moveDescription')} closeLabel={t('shell.close')} data-testid="subscription-move-dialog">
        <div className="flex flex-col gap-3">
          {error ? <Notice tone="danger" title={t('money.subscriptionPanel.refused')} description={error.message} /> : null}
          {cardUrl ? (
            <>
              <Notice tone="success" title={t('money.subscriptionPanel.moveStarted')} description={t('money.subscriptionPanel.moveLink')} />
              <div className="flex items-center gap-2 rounded-md border border-border p-3">
                <Mono className="min-w-0 flex-1 truncate" data-testid="subscription-move-link">
                  {cardUrl}
                </Mono>
                <Button size="sm" onClick={() => copy(cardUrl)}>
                  {t('money.link.copy')}
                </Button>
              </div>
              <div className="flex justify-end">
                <Button variant="primary" onClick={close}>
                  {t('money.gift.done')}
                </Button>
              </div>
            </>
          ) : (
            <>
              <FieldRow label={t('money.subscriptionPanel.moveTo')} htmlFor="move-to">
                <Select value={chosen} onValueChange={setTo}>
                  <SelectTrigger id="move-to">
                    <SelectValue />
                  </SelectTrigger>
                  <SelectContent>
                    {accounts.map((a) => (
                      <SelectItem key={a.id} value={a.id}>
                        {a.name === null ? t('money.subscriptionPanel.accountOption', { provider: accountName(a.id) ?? a.provider, account: a.providerAccountId }) : paymentAccountNames(accounts, (p) => accountName(a.id) ?? p)(a)}
                      </SelectItem>
                    ))}
                  </SelectContent>
                </Select>
              </FieldRow>
              <div className="flex justify-end gap-2 pt-2">
                <Button variant="ghost" onClick={close}>
                  {t('records.cancel')}
                </Button>
                <Button variant="primary" disabled={!chosen} onClick={() => void move()} data-testid="move-submit">
                  {t('money.subscriptionPanel.move')}
                </Button>
              </div>
            </>
          )}
        </div>
      </DialogContent>
    </Dialog>
  );
}

interface PlanRow {
  key: string;
  priceId: string;
  quantity: string;
}

type RowResult = { key: string; ok: true; words: string } | { key: string; ok: false; words: string };

const newPlanRow = (): PlanRow => ({ key: crypto.randomUUID(), priceId: '', quantity: '1' });
const quantityOf = (text: string): number | null => (/^\d+$/.test(text.trim()) && Number(text) >= 1 ? Number(text) : null);

export function AddSubscriptionDialog({ open, contactId: fixedContact, onClose }: { open: boolean; contactId?: string; onClose: () => void }) {
  const { t, format } = useApp();
  const api = useApi();
  const act = useAct();
  const money = useMoney();
  const paidWords = usePaidWords();
  const priceLabel = usePriceLabel();
  const cardLabel = useCardLabel();
  const recurring = useRecurringPrices();
  const [contactId, setContactId] = useState<string | null>(fixedContact ?? null);
  const [rows, setRows] = useState<PlanRow[]>(() => [newPlanRow()]);
  const [coupon, setCoupon] = useState('');
  const { prefs } = useApp();
  const today = todayIn(prefs.timeZone);
  const [startsOn, setStartsOn] = useState(today);
  const later = startsOn > today;
  const [cardId, setCardId] = useState('');
  const [results, setResults] = useState<RowResult[] | null>(null);
  const [busy, setBusy] = useState(false);
  const [sent, setSent] = useState(false);
  const who = fixedContact ?? contactId;
  const cards = useToolQuery('payments.cards.list', who ? { contactId: who } : null);
  const saved = (cards.data?.cards ?? []).filter((c) => c.removedAt === null);
  const chosenCard = cardId || saved[0]?.id || '';
  const priceOf = (id: string) => recurring.find((r) => r.price.id === id);
  const ready = rows.filter((r) => priceOf(r.priceId) !== undefined && quantityOf(r.quantity) !== null);
  const totals = sumByCurrency(ready.flatMap((r) => {
    const p = priceOf(r.priceId);
    const q = quantityOf(r.quantity);
    return p && q !== null ? [times(p.price.amount, q)] : [];
  }));
  const close = () => {
    setContactId(fixedContact ?? null);
    setRows([newPlanRow()]);
    setCoupon('');
    setStartsOn(today);
    setCardId('');
    setResults(null);
    setSent(false);
    onClose();
  };
  const setRow = (key: string, change: Partial<PlanRow>) => setRows(rows.map((r) => (r.key === key ? { ...r, ...change } : r)));
  const sendCardLink = async () => {
    if (!who) return;
    const done = await act({ tool: 'payments.card-links.create', input: { contactId: who, channels: ['email'] }, done: (r) => (r.results.some((x) => x.sent) ? t('money.subscriptionPanel.cardLinkSent') : t('money.subscriptionPanel.cardLinkMade')), refresh: ['payments.cards.list'], undoable: false });
    if (done) setSent(true);
  };
  const create = async () => {
    if (!who || !chosenCard || ready.length === 0) return;
    setBusy(true);
    const out: RowResult[] = [];
    for (const r of ready) {
      const p = priceOf(r.priceId);
      const q = quantityOf(r.quantity);
      if (!p || q === null) continue;
      try {
        const { data } = await api.change('payments.subscriptions.create', { contactId: who, priceId: p.price.id, quantity: q, paymentMethodId: chosenCard, ...(coupon.trim() ? { couponCode: coupon.trim().toUpperCase() } : {}), ...(later ? { startsOn } : {}) });
        out.push({ key: r.key, ok: true, words: paidWords(data.payment, t('money.subscriptionPanel.created')) });
      } catch (caught) {
        out.push({ key: r.key, ok: false, words: errorOf(caught).message });
      }
    }
    api.cache.invalidate(...PAYMENT_READS);
    setResults(out);
    setBusy(false);
  };
  const resultOf = (key: string) => results?.find((x) => x.key === key) ?? null;
  return (
    <Dialog open={open} onOpenChange={(next) => (next ? null : close())}>
      <DialogContent title={t('money.subscription.new')} closeLabel={t('shell.close')} className="sm:max-w-3xl" data-testid="subscription-dialog">
        <form
          className="flex flex-col gap-3"
          onSubmit={(e) => {
            e.preventDefault();
            if (results) close();
            else void create();
          }}
        >
          {recurring.length === 0 ? <Notice tone="warning" title={t('money.subscriptionPanel.noPlans')} description={t('money.subscriptionPanel.noPlansDescription')} /> : null}
          {fixedContact ? null : (
            <FieldRow label={t('money.subscriptionPanel.customer')} htmlFor="subscription-contact">
              <RecordPicker id="subscription-contact" kind={contactKind} value={contactId} onChange={(id) => setContactId(id)} label={t('money.subscriptionPanel.customer')} />
            </FieldRow>
          )}
          <Table data-testid="subscription-rows">
            <TableHeader>
              <TableRow>
                <TableHead>{t('money.orderPanel.item')}</TableHead>
                <TableHead>{t('money.subscriptionPanel.price')}</TableHead>
                <TableHead className="w-24">{t('money.lines.quantity')}</TableHead>
                <TableHead className="text-end">{t('money.subscriptionPanel.subtotal')}</TableHead>
                <TableHead className="w-10">
                  <span className="sr-only">{t('money.payments.actions')}</span>
                </TableHead>
              </TableRow>
            </TableHeader>
            <TableBody>
              {rows.map((r, i) => {
                const p = priceOf(r.priceId);
                const q = quantityOf(r.quantity);
                const result = resultOf(r.key);
                return (
                  <TableRow key={r.key} data-testid={`subscription-row-${i}`}>
                    <TableCell>
                      {results ? (
                        <span className="text-text">{p?.product.name ?? '—'}</span>
                      ) : (
                        <Select value={r.priceId} onValueChange={(v) => setRow(r.key, { priceId: v })}>
                          <SelectTrigger className="min-w-56" aria-label={t('money.link.priceN', { n: i + 1 })} data-testid={i === 0 ? 'subscription-price' : `subscription-price-${i}`}>
                            <SelectValue placeholder={t('money.link.pickPrice')} />
                          </SelectTrigger>
                          <SelectContent>
                            {recurring.map((o) => (
                              <SelectItem key={o.price.id} value={o.price.id}>
                                {t('money.link.priceOption', { name: o.product.name, price: priceLabel(o.price) })}
                              </SelectItem>
                            ))}
                          </SelectContent>
                        </Select>
                      )}
                    </TableCell>
                    <TableCell>
                      <Mono>{p ? priceLabel(p.price) : '—'}</Mono>
                    </TableCell>
                    <TableCell>
                      <Input inputMode="numeric" className="w-20" disabled={results !== null} aria-label={t('money.subscriptionPanel.quantityN', { n: i + 1 })} value={r.quantity} onChange={(e) => setRow(r.key, { quantity: e.target.value })} data-testid={i === 0 ? 'subscription-quantity' : `subscription-quantity-${i}`} />
                    </TableCell>
                    <TableCell className="text-end">
                      {result ? (
                        <span className={result.ok ? 'text-small text-success' : 'text-small text-danger'} data-testid="subscription-row-result">
                          {result.words}
                        </span>
                      ) : (
                        <Mono>{p && q !== null ? money(times(p.price.amount, q)) : '—'}</Mono>
                      )}
                    </TableCell>
                    <TableCell>
                      {results ? null : (
                        <Button size="icon-sm" variant="ghost" aria-label={t('money.link.removeN', { n: i + 1 })} disabled={rows.length === 1} onClick={() => setRows(rows.filter((x) => x.key !== r.key))}>
                          <Icon icon={Trash2} size="sm" />
                        </Button>
                      )}
                    </TableCell>
                  </TableRow>
                );
              })}
            </TableBody>
          </Table>
          {results ? null : (
            <Button size="sm" variant="ghost" className="self-start" onClick={() => setRows([...rows, newPlanRow()])} data-testid="subscription-add-row">
              <Icon icon={Plus} size="sm" />
              {t('money.subscriptionPanel.addRow')}
            </Button>
          )}
          {results ? null : (
            <>
              <FieldRow label={t('money.subscriptionPanel.coupon')} htmlFor="subscription-coupon">
                <Input id="subscription-coupon" value={coupon} onChange={(e) => setCoupon(e.target.value.toUpperCase())} placeholder={t('money.subscriptionPanel.couponOptional')} />
              </FieldRow>
              <FieldRow label={t('money.subscriptionPanel.startsOn')} htmlFor="subscription-starts">
                <Input id="subscription-starts" type="date" min={today} value={startsOn} onChange={(e) => setStartsOn(e.target.value || today)} className="w-48" data-testid="subscription-starts-on" />
              </FieldRow>
              <FieldRow label={t('money.subscriptionPanel.paymentMethod')} htmlFor="subscription-card">
                {!who ? (
                  <p className="text-body text-text-muted">{t('money.subscriptionPanel.pickCustomerFirst')}</p>
                ) : !cards.data ? (
                  <Skeleton className="h-control w-full" />
                ) : saved.length === 0 ? (
                  <div className="flex flex-wrap items-center gap-2" data-testid="subscription-no-card">
                    <span className="text-body text-text-muted">{sent ? t('money.subscriptionPanel.cardLinkWaiting') : t('money.subscriptionPanel.noSavedCard')}</span>
                    <Button size="sm" onClick={() => void sendCardLink()} data-testid="subscription-send-card-link">
                      <Icon icon={Send} size="sm" />
                      {sent ? t('money.subscriptionPanel.sendAgain') : t('money.subscriptionPanel.sendCardLink')}
                    </Button>
                  </div>
                ) : (
                  <Select value={chosenCard} onValueChange={setCardId}>
                    <SelectTrigger id="subscription-card" data-testid="subscription-card">
                      <SelectValue />
                    </SelectTrigger>
                    <SelectContent>
                      {saved.map((c) => (
                        <SelectItem key={c.id} value={c.id}>
                          {cardLabel(c)}
                        </SelectItem>
                      ))}
                    </SelectContent>
                  </Select>
                )}
              </FieldRow>
              {totals.length > 0 ? (
                <div className="flex items-center justify-between rounded-md border border-border p-3" data-testid="subscription-summary">
                  <span className="text-body text-text-secondary">
                    {later ? t('money.subscriptionPanel.firstChargeOn', { date: format.date(new Date(`${startsOn}T12:00:00`)) }) : t('money.subscriptionPanel.firstChargeRows', { count: format.number(ready.length) })}
                  </span>
                  <Mono className="text-text">{totals.map(money).join(' · ')}</Mono>
                </div>
              ) : null}
            </>
          )}
          <div className="flex justify-end gap-2 pt-2">
            {results ? (
              <Button variant="primary" type="submit" data-testid="subscription-done">
                {t('money.gift.done')}
              </Button>
            ) : (
              <>
                <Button variant="ghost" onClick={close}>
                  {t('records.cancel')}
                </Button>
                <Button variant="primary" type="submit" disabled={busy || !who || ready.length === 0 || !chosenCard} data-testid="subscription-submit">
                  {totals.length > 0 && !later ? t('money.subscriptionPanel.createAndCharge', { amount: totals.map(money).join(' · ') }) : t('money.subscriptionPanel.create')}
                </Button>
              </>
            )}
          </div>
        </form>
      </DialogContent>
    </Dialog>
  );
}
