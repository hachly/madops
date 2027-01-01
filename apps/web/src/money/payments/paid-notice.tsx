// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Notice } from '@mados/ui';
import type { ToolOutput } from '../../api/tools.generated.ts';
import { useApp } from '../../app-context.tsx';
import { addMicros } from '../../i18n/format.ts';
import { useLocalDate, useMoney } from '../common.tsx';

export type Bought = NonNullable<ToolOutput<'memberships.checkout.welcome'>['bought']>;

export function PaidNotice({ page, away = false, presents = [] }: { page: Bought; away?: boolean; presents?: ToolOutput<'payments.checkout-pages.get'>['presents'] }) {
  const { t } = useApp();
  const money = useMoney();
  const day = useLocalDate();
  const { lines, total } = page.checkout;
  const trials = lines.flatMap((l) => (l.trial ? [{ id: l.id, opens: l.opens?.on, trial: l.trial }] : []));
  const opens = trials[0]?.opens;
  const paid = trials.length === 0 || total.amountMicros > 0;
  const said = page.processing ? t(page.receipt === false ? 'money.checkout.unconfirmed' : 'money.checkout.processing') : page.receipt === false ? null : t('money.checkout.paidDescription');
  const names = lines.map((l) => (l.quantity > 1 ? `${l.quantity} × ${l.description}` : l.description)).join(', ');
  const amount = { ...total, amountMicros: addMicros(total.amountMicros, page.paid?.fee.amountMicros ?? 0) };
  return (
    <Notice
      tone={page.processing ? 'info' : 'success'}
      title={page.processing ? t('money.invoicePay.processingTitle') : paid ? t('money.checkout.paid') : opens ? t('money.checkout.trialStarts', { date: day(opens) }) : t('money.checkout.trialStarted')}
      description={
        away ? (
          <>
            <span className="block">
              <bdi>{names}</bdi>
              {paid ? ` · ${money(amount)}` : null}
            </span>
            {trials.map(({ id, trial }) => (
              <span key={id} className="block">
                {t('money.checkout.trialFirst', { amount: money(trial.payments === null ? trial.then : trial.first), date: day(trial.paysFrom) })}
              </span>
            ))}
            {page.processing ? <span className="block">{said}</span> : null}
          </>
        ) : (
          <>
            {page.processing
              ? null
              : presents.map((p, i) => (
                  <span key={i} className="block">
                    {p.on ? t('money.checkout.giftGoesOn', { name: p.name, date: day(p.on) }) : t('money.checkout.giftGoes', { name: p.name })}
                  </span>
                ))}
            {said ? <span className="block">{said}</span> : null}
          </>
        )
      }
      data-testid="checkout-paid"
    />
  );
}
