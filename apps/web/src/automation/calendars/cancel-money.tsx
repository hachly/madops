// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Switch } from '@mados/ui';
import { useState, type ReactNode } from 'react';
import type { ToolOutput } from '../../api/tools.generated.ts';
import { useApp } from '../../app-context.tsx';

type Booking = Pick<ToolOutput<'calendars.bookings.get'>, 'ifCancelled' | 'ifThisCancelled' | 'ifFollowingCancelled' | 'payment'>;

export function useCancelMoney(booking: Booking | undefined, mayRefund: boolean): { said: (scope?: string) => ReactNode; answer: (scope?: string) => { refund?: true }; ofAPlace: string | null } {
  const { t, format } = useApp();
  const [refund, setRefund] = useState(false);
  const paidFor = (scope: string) => (scope === 'this' ? booking?.ifThisCancelled : scope === 'following' ? booking?.ifFollowingCancelled : booking?.ifCancelled) ?? null;
  const asks = (scope: string) => {
    const paid = paidFor(scope);
    return paid !== null && !paid.refunded && paid.refundable && mayRefund;
  };
  const shown = (money: { amountMicros: number; currency: string }) => format.micros(money.amountMicros, money.currency);
  const whole = paidFor('all');
  return {
    said: (scope = 'all') => {
      const paid = paidFor(scope);
      if (!paid) return null;
      const amount = shown(paid.amount);
      const was = t(paid.deposit ? 'calendars.cancelMoney.deposit' : 'calendars.cancelMoney.paid', { amount });
      const byHand = booking?.payment.byHand && booking.payment.paymentIds.every((id) => id === booking.payment.byHand?.paymentId);
      const back = byHand ? t('calendars.cancelMoney.handBack') : t('calendars.cancelMoney.goesBack');
      const kept = paid.leftToRefund ? t('calendars.cancelMoney.leftToRefund', { amount: shown(paid.leftToRefund) }) : paid.back ? t('calendars.cancelMoney.partBack', { amount: shown(paid.back) }) : t('calendars.cancelMoney.kept');
      const extra = paid.extra ? ` ${t('calendars.cancelMoney.extra', { amount: shown(paid.extra) })}` : '';
      return asks(scope) ? (
        <label className="flex items-center gap-3 border-t border-border pt-3" data-testid="cancel-money">
          <span className="flex min-w-0 flex-1 flex-col">
            <span className="text-body-medium text-text">{t('calendars.cancelMoney.refund', { amount })}</span>
            <span className="text-small text-text-secondary" data-testid="cancel-money-said">
              {was} {refund ? back : kept}
              {extra}
            </span>
          </span>
          <Switch checked={refund} onCheckedChange={setRefund} data-testid="cancel-refund" />
        </label>
      ) : (
        <p className="border-t border-border pt-3 text-body text-text-secondary" data-testid="cancel-money">
          {was} {paid.refunded ? back : kept}
          {extra}
        </p>
      );
    },
    answer: (scope = 'all') => (refund && asks(scope) ? { refund: true } : {}),
    ofAPlace: whole?.ofAPlace && (whole.refunded || (refund && asks('all'))) ? shown(whole.ofAPlace) : null,
  };
}
