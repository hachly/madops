// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Input, Label, Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from '@mados/ui';
import { Fragment, type ReactNode, useEffect, useRef, useState } from 'react';
import type { ToolInput, ToolOutput } from '../../api/tools.generated.ts';
import { useApp } from '../../app-context.tsx';
import { addMicros } from '../../i18n/format.ts';
import type { MessageKey } from '../../i18n/translator.ts';
import { useDepositWords } from '../../shared/deposit-words.ts';
import { useLocalDate, useMoney, type Money } from '../common.tsx';
import { taxIncluded } from './types.ts';

export type CheckoutPage = ToolOutput<'payments.checkout-pages.get'>;
type Choice = CheckoutPage['choices'][number];
type ItemChange = NonNullable<ToolInput<'payments.checkouts.update'>['items']>[number];

export const optionMissing = (choice: Choice): boolean => choice.variantId === null && choice.variants.length > 0;

type Line = CheckoutPage['checkout']['lines'][number];

function useLinePrice(): (line: Pick<Line, 'recurring'>, amount: Money) => string {
  const { t } = useApp();
  const money = useMoney();
  return ({ recurring }, amount) =>
    recurring && !recurring.payments
      ? recurring.every === 1
        ? t('money.price.every', { amount: money(amount), interval: t(`money.interval.${recurring.interval}` as MessageKey) })
        : t(`portal.plan.everyN.${recurring.interval}` as MessageKey, { price: money(amount), count: recurring.every })
      : money(amount);
}

function PaymentsLine({ page, line }: { page: CheckoutPage; line: CheckoutPage['checkout']['lines'][number] }) {
  const { t } = useApp();
  const money = useMoney();
  const { recurring, total } = line;
  if (!recurring?.payments) return null;
  const c = page.checkout;
  const whole = c.discount.amountMicros === 0 && c.total.amountMicros === c.subtotal.amountMicros + (c.shipping?.amountMicros ?? 0);
  const count = recurring.payments;
  return (
    <p className="text-small text-text-muted" data-testid="checkout-payments">
      {t(whole ? 'money.checkout.paymentsTotal' : 'money.price.payments', { count, amount: money(total), total: money({ ...total, amountMicros: total.amountMicros * count }) })}.{' '}
      {t(recurring.every === 1 ? 'money.checkout.paymentsThen' : 'money.checkout.paymentsThenN', { every: recurring.every, interval: t(`money.interval.${recurring.interval}` as MessageKey) })}
    </p>
  );
}

export function CheckoutItems({ page, busy, onChange }: { page: CheckoutPage; busy: boolean; onChange: (item: ItemChange) => void }) {
  const { t } = useApp();
  const money = useMoney();
  const day = useLocalDate();
  const linePrice = useLinePrice();
  const deposit = useDepositWords();
  const { lines } = page.checkout;
  const rows = [
    ...lines.map((line) => ({ id: line.id, line, choice: page.choices.find((c) => c.lineId === line.id) ?? null })),
    ...page.choices.filter((c) => !lines.some((line) => line.id === c.lineId)).map((choice) => ({ id: choice.lineId, line: null, choice })),
  ];
  return (
    <ul className="flex flex-col gap-3">
      {rows.map(({ id, line, choice }) => {
        const name = choice?.name ?? line?.description ?? '';
        const quantity = choice?.quantity ?? line?.quantity ?? 1;
        const adjustable = choice?.adjustable ?? null;
        const sold = page.sold.find((s) => s.lineId === id);
        const priced = new Set(choice?.variants.map((v) => v.amount.amountMicros)).size > 1;
        return (
          <li key={id} className="flex flex-col gap-2 text-body" data-testid="checkout-line">
            {sold?.imageUrl ? <img src={sold.imageUrl} alt="" className={rows.length === 1 ? 'max-h-64 w-full rounded-md object-cover' : 'size-16 rounded-md object-cover'} data-testid="checkout-picture" /> : null}
            <div className="flex items-start justify-between gap-3">
              <bdi className="min-w-0 break-words">{quantity === 1 || adjustable ? name : `${quantity} × ${name}`}</bdi>
              {line ? <span className="shrink-0">{line.trial ? t('money.checkout.trial', { days: line.trial.days }) : linePrice(line, line.total)}</span> : null}
            </div>
            {sold?.description ? <p className="truncate text-small text-text-muted" data-testid="checkout-description">{sold.description}</p> : null}
            {sold && sold.dates.length > 0 ? (
              <ul className="flex flex-col gap-1 text-small text-text-muted" data-testid="checkout-dates">
                {sold.dates.map((date) => (
                  <li key={date} className="flex justify-between gap-3">
                    <span>{day(date)}</span>
                    {line && quantity === sold.dates.length ? <span>{money({ ...line.total, amountMicros: line.total.amountMicros / quantity })}</span> : null}
                  </li>
                ))}
              </ul>
            ) : null}
            {sold?.rest ? <p className="text-small text-text-muted" data-testid="checkout-rest">{deposit.rest(sold.rest, day)}</p> : null}
            {sold?.rest?.refund ? <p className="text-small text-text-muted" data-testid="checkout-refund">{deposit.refund(sold.rest)}</p> : null}
            {line ? <PaymentsLine page={page} line={line} /> : null}
            {line?.opens ? <span className="text-small text-text-muted">{t('money.checkout.opens', { date: day(line.opens.on) })}</span> : null}
            {choice ? (
              <div className="flex flex-wrap items-center gap-2">
                {choice.variants.length > 0 ? (
                  <Select value={choice.variantId ?? ''} disabled={busy} onValueChange={(variantId) => onChange({ lineId: id, variantId })}>
                    <SelectTrigger className="w-auto min-w-40 flex-1" aria-label={t('money.checkout.option', { name })} data-testid="checkout-option">
                      <SelectValue placeholder={t('money.checkout.chooseOption')} />
                    </SelectTrigger>
                    <SelectContent>
                      {choice.variants.map((v) => (
                        <SelectItem key={v.id} value={v.id} disabled={v.left === 0}>
                          {[v.name, priced ? money(v.amount) : null, v.left === 0 ? t('money.checkout.soldOut') : null].filter(Boolean).join(' · ')}
                        </SelectItem>
                      ))}
                    </SelectContent>
                  </Select>
                ) : null}
                {adjustable ? <Quantity label={t('money.checkout.quantity', { name })} value={quantity} min={Math.max(1, adjustable.min)} max={adjustable.max} disabled={busy} onChange={(next) => onChange({ lineId: id, quantity: next })} /> : null}
                {adjustable?.min === 0 && rows.length > 1 ? (
                  <Button size="sm" variant="ghost" disabled={busy} aria-label={t('money.checkout.removeItem', { name })} onClick={() => onChange({ lineId: id, quantity: 0 })} data-testid="checkout-remove">
                    {t('money.checkout.remove')}
                  </Button>
                ) : null}
              </div>
            ) : null}
          </li>
        );
      })}
    </ul>
  );
}

function Quantity({ label, value, min, max, disabled, onChange }: { label: string; value: number; min: number; max: number | null; disabled: boolean; onChange: (next: number) => void }) {
  const [text, setText] = useState(String(value));
  const timer = useRef<number | undefined>(undefined);
  useEffect(() => {
    if (!disabled) setText(String(value));
  }, [value, disabled]);
  useEffect(() => () => window.clearTimeout(timer.current), []);
  const commit = (given: string) => {
    window.clearTimeout(timer.current);
    const next = /^\d+$/.test(given.trim()) ? Math.min(max ?? Number.MAX_SAFE_INTEGER, Math.max(min, Number(given))) : value;
    setText(String(next));
    if (next !== value) onChange(next);
  };
  return (
    <Input
      type="number"
      className="w-20"
      aria-label={label}
      min={min}
      {...(max === null ? {} : { max })}
      value={text}
      disabled={disabled}
      onChange={(e) => {
        const given = e.target.value;
        setText(given);
        window.clearTimeout(timer.current);
        if (given.trim() !== '') timer.current = window.setTimeout(() => commit(given), 700);
      }}
      onBlur={() => commit(text)}
      data-testid="checkout-quantity"
    />
  );
}

export function CodeField({ busy, problem, onApply }: { busy: boolean; problem: string | null; onApply: (code: string) => void }) {
  const { t } = useApp();
  const [open, setOpen] = useState(false);
  const [code, setCode] = useState('');
  if (!open)
    return (
      <Button size="sm" variant="ghost" className="self-start" onClick={() => setOpen(true)} data-testid="checkout-code-open">
        {t('money.checkout.code')}
      </Button>
    );
  return (
    <form
      className="flex flex-col gap-1"
      onSubmit={(e) => {
        e.preventDefault();
        if (code.trim() !== '') onApply(code.trim());
      }}
    >
      <Label htmlFor="checkout-code">{t('money.checkout.code')}</Label>
      <div className="flex gap-2">
        <Input id="checkout-code" className="flex-1" autoFocus autoComplete="off" maxLength={100} value={code} aria-invalid={problem !== null} onChange={(e) => setCode(e.target.value)} />
        <Button type="submit" disabled={busy || code.trim() === ''} data-testid="checkout-code-apply">
          {t('money.checkout.codeApply')}
        </Button>
      </div>
      {problem ? (
        <p role="alert" className="text-small text-danger">
          {problem}
        </p>
      ) : null}
    </form>
  );
}

function Row({ label, value, strong = false, testId }: { label: ReactNode; value: string; strong?: boolean; testId?: string }) {
  return (
    <div className={strong ? 'flex justify-between gap-3 font-medium' : 'flex justify-between gap-3 text-text-muted'} data-testid={testId}>
      <dt>{label}</dt>
      <dd>{value}</dd>
    </div>
  );
}

export function CheckoutTotals({ page, fee, giftCard, open, busy, onRemove }: { page: CheckoutPage; fee: Money | null; giftCard: Money | null; open: boolean; busy: boolean; onRemove: (code: 'coupon' | 'gift-card') => void }) {
  const { t } = useApp();
  const money = useMoney();
  const day = useLocalDate();
  const linePrice = useLinePrice();
  const c = page.checkout;
  const { currency } = c.total;
  const shipping = c.shipping?.amountMicros ?? 0;
  const included = taxIncluded(c.subtotal.amountMicros, c.discount.amountMicros, c.tax.amountMicros, c.total.amountMicros - shipping);
  const removable = (label: string, code: 'coupon' | 'gift-card') => (
    <span className="inline-flex items-center gap-2">
      {label}
      {open ? (
        <button type="button" className="underline underline-offset-2 disabled:opacity-50" disabled={busy} onClick={() => onRemove(code)} data-testid={`checkout-${code}-remove`}>
          {t('money.checkout.remove')}
        </button>
      ) : null}
    </span>
  );
  const extra = fee !== null || giftCard !== null;
  const trials = c.lines.flatMap((line) => (line.trial ? [{ line, trial: line.trial }] : []));
  const code = trials.length > 0 && c.discount.amountMicros === 0 && c.couponCode ? removable(t('money.checkout.discountCode', { code: c.couponCode }), 'coupon') : null;
  return (
    <dl className="flex flex-col gap-1 border-t border-border pt-2 text-body" data-testid="checkout-totals">
      {c.discount.amountMicros > 0 || c.shipping !== null || c.tax.amountMicros > 0 ? <Row label={t('money.checkout.subtotal')} value={money(c.subtotal)} /> : null}
      {c.discount.amountMicros > 0 ? <Row label={c.couponCode ? removable(t('money.checkout.discountCode', { code: c.couponCode }), 'coupon') : t('money.checkout.discount')} value={`-${money(c.discount)}`} /> : null}
      {c.shipping !== null ? <Row label={t('money.checkout.shipping')} value={money(c.shipping)} /> : null}
      {c.tax.amountMicros > 0 ? <Row label={t(included ? 'money.invoice.includesTax' : 'money.checkout.tax')} value={money(c.tax)} /> : null}
      <Row label={t(trials.length > 0 || c.lines.some((l) => l.recurring?.payments) ? 'money.checkout.totalToday' : 'money.checkout.total')} value={money(c.total)} strong={!extra} />
      {giftCard ? <Row label={removable(t('money.method.gift-card'), 'gift-card')} value={`-${money(giftCard)}`} testId="checkout-gift-card" /> : null}
      {fee ? <Row label={t('money.fees.line')} value={money(fee)} testId="checkout-fee" /> : null}
      {extra ? (
        <Row label={t(open ? 'money.checkout.toPay' : 'money.checkout.paid')} value={money({ amountMicros: addMicros(c.total.amountMicros, (fee?.amountMicros ?? 0) - (giftCard?.amountMicros ?? 0)), currency })} strong testId="checkout-to-pay" />
      ) : null}
      {code ? <Row label={code} value="" /> : null}
      {c.lines.map(({ id, opens }) => (opens?.renewsOn ? <Row key={id} label={t('money.checkout.nextPayment')} value={day(opens.renewsOn)} testId="checkout-next-payment" /> : null))}
      {trials.map(({ line, trial }) =>
        trial.payments === null ? (
          <Row key={line.id} label={t('money.checkout.from', { date: day(trial.paysFrom) })} value={linePrice(line, trial.then)} testId="checkout-after-trial" />
        ) : (
          <Fragment key={line.id}>
            {trial.payments === 1 ? (
              <Row label={t('money.checkout.firstOn', { date: day(trial.paysFrom) })} value={money(trial.first)} testId="checkout-after-trial" />
            ) : (
              <Row label={t('money.checkout.firstPayments', { payments: trial.payments, date: day(trial.paysFrom) })} value={linePrice(line, trial.first)} testId="checkout-after-trial" />
            )}
            <Row label={t('money.checkout.after')} value={linePrice(line, trial.then)} />
          </Fragment>
        ),
      )}
    </dl>
  );
}
