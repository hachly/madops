// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { readableZone } from '@mados/shared/local-time';
import { useApp } from '../app-context.tsx';
import { clockOptions } from '../i18n/format.ts';

interface Money {
  amountMicros: number;
  currency: string;
}

export interface RestToPay {
  amount: Money;
  on: string | null;
  byInvoice?: boolean | undefined;
  refund?: { until: string | null; timeZone: string } | undefined;
}

export interface PaidBack {
  amount: Money;
  refunded: boolean;
  kept?: Money | undefined;
}

export function useDepositWords(): { rest: (rest: RestToPay, day: (iso: string) => string) => string; refund: (rest: RestToPay) => string | null; back: (paid: PaidBack, business: string) => string } {
  const { t, format, prefs } = useApp();
  const said = ({ amountMicros, currency }: Money) => format.micros(amountMicros, currency);
  return {
    rest: ({ amount, on, byInvoice }, day) => (on ? t('booking.restOn', { amount: said(amount), day: day(on) }) : t(byInvoice ? 'booking.restInvoice' : 'booking.restAt', { amount: said(amount) })),
    refund: ({ refund }) => {
      if (!refund) return null;
      if (!refund.until) return t('booking.depositKept');
      const when = new Intl.DateTimeFormat(prefs.dateLocale, { timeZone: readableZone(refund.timeZone), weekday: 'short', day: 'numeric', month: 'long', ...clockOptions(prefs.hourCycle), timeZoneName: 'short' }).format(new Date(refund.until));
      return t('booking.refundUntil', { when });
    },
    back: ({ amount, refunded, kept }, business) => [refunded && t('booking.moneyBack', { business, amount: said(amount) }), (kept || !refunded) && t('booking.moneyKept', { amount: said(kept ?? amount) })].filter(Boolean).join(' · '),
  };
}
