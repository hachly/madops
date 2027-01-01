// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, Card, Dialog, DialogContent, EmptyState } from '@mados/ui';
import { CreditCard } from 'lucide-react';
import { useEffect, useState } from 'react';
import { useApi, useToolQuery } from '../api/api-context.tsx';
import { useApp } from '../app-context.tsx';
import { SectionHeader } from '../settings/access.tsx';
import { useAct } from '../shared/act.tsx';
import { IfMay } from '../shared/may.tsx';
import { AccountScope } from '../shell/scope.tsx';
import { BILLING_HREF } from './billing-settings.tsx';
import { AppLink, Loaded } from './parts.tsx';

export function ClientPlanBilling() {
  const { t, format } = useApp();
  const api = useApi();
  const current = useToolQuery('client-plans.subscription.get', {});
  const own = useToolQuery('clients.get', { id: api.subAccountId }).data?.operatingBusiness === true;
  const change = useAct();
  const [confirmation, setConfirmation] = useState<{ id: string; action: 'cancel' | 'restart' } | null>(null);
  const [checkout, setCheckout] = useState<{ id: string; url: string } | null>(null);
  const [busy, setBusy] = useState(false);
  const pending = current.data?.subscription;
  const awaitingPayment = (pending?.status === 'awaiting-payment' || pending?.status === 'past-due') && Boolean(pending.restartSubscriptionId);
  const refresh = current.refresh;
  useEffect(() => {
    if (!awaitingPayment) return;
    const checkPayment = () => { if (!document.hidden) void refresh(); };
    window.addEventListener('focus', checkPayment);
    document.addEventListener('visibilitychange', checkPayment);
    const timer = window.setInterval(checkPayment, 10_000);
    return () => {
      window.removeEventListener('focus', checkPayment);
      document.removeEventListener('visibilitychange', checkPayment);
      window.clearInterval(timer);
    };
  }, [awaitingPayment, refresh]);
  return (
    <section className="flex max-w-184 flex-col gap-4">
      <SectionHeader title={t('settings.section.billing')} />
      <Loaded query={current}>{({ subscription }) => {
        if (!subscription) {
          return own ? (
            <EmptyState
              icon={CreditCard}
              title={t('agency.plan.own')}
              action={
                <AccountScope>
                  <IfMay tool="billing.get">
                    <Button asChild variant="secondary">
                      <AppLink href={BILLING_HREF}>{t('account.billing.open')}</AppLink>
                    </Button>
                  </IfMay>
                </AccountScope>
              }
              data-testid="client-plan-billing"
            />
          ) : (
            <EmptyState icon={CreditCard} title={t('agency.plan.none')} data-testid="client-plan-billing" />
          );
        }
        const end = subscription.cancelAt ?? subscription.currentPeriodEnd;
        const date = end ? format.date(new Date(end)) : null;
        const endsNow = subscription.status === 'awaiting-payment' || !date || (subscription.status === 'past-due' && new Date(end ?? 0) <= new Date());
        const amount = subscription.status === 'ended' ? subscription.unitPrice : subscription.recurringTotal;
        const price = amount ? format.micros(amount.amountMicros, amount.currency) : null;
        const rate = price === null ? t('agency.plan.confirmRenewalRate') : t(subscription.interval === 'month' ? 'agency.plan.businessMonthly' : 'agency.plan.businessYearly', { price });
        const seat = subscription.renewalSeatPrice;
        const seatRate = seat ? format.micros(seat.amountMicros, seat.currency) : null;
        const discounted = seat && subscription.recurringTotal && subscription.recurringTotal.amountMicros < seat.amountMicros * subscription.quantity;
        const cancelling = subscription.status === 'cancelling';
        const pendingCheckout = subscription.status === 'awaiting-payment';
        const restartId = subscription.restartSubscriptionId;
        const late = subscription.status === 'past-due';
        const payNow = late || (pendingCheckout && restartId === subscription.id);
        const actionLabel = cancelling ? t('agency.plan.keepSubscription') : payNow ? t('agency.plan.payNow') : pendingCheckout ? t('agency.plan.openCheckout') : t('agency.plan.restartSubscription');
        const cancelDescription = pendingCheckout ? t('agency.plan.cancelUnpaid') : endsNow ? t('agency.plan.cancelNow') : t('agency.plan.cancelAfter', { date });
        const restartDescription = cancelling ? undefined : t('agency.plan.restartDescription');
        const paymentUrl = pendingCheckout && restartId && checkout?.id === subscription.id ? checkout.url : null;
        const run = async (action = confirmation) => {
          if (!action || busy) return;
          setBusy(true);
          try {
            const refresh = ['client-plans.subscription.get', 'client-plans.seats.get'];
            if (action.action === 'cancel') {
              const result = await change({
                tool: 'client-plans.cancel', input: { subAccountId: api.subAccountId, subscriptionId: action.id },
                refresh, undoable: !endsNow, done: data => data.status === 'ended' ? t('agency.plan.ended') : t('agency.plan.cancelled'),
              });
              if (result) setConfirmation(null);
            } else {
              const result = await change({
                tool: 'client-plans.restart', input: { subAccountId: api.subAccountId, subscriptionId: action.id },
                refresh, undoable: false, done: data => data.paymentRequestUrl ? t('agency.plan.checkoutReady') : t('agency.plan.renewalRestored'),
              });
              if (result) {
                const { paymentRequestUrl, subscription: changed } = result;
                setCheckout(paymentRequestUrl ? { id: changed.id, url: paymentRequestUrl } : null);
                if (payNow && paymentRequestUrl) window.location.assign(paymentRequestUrl);
                setConfirmation(null);
              }
            }
          } finally {
            setBusy(false);
          }
        };
        const confirmCancel = confirmation?.action === 'cancel' && confirmation.id === subscription.id && subscription.canCancel;
        const confirmRestart = confirmation?.action === 'restart' && confirmation.id === subscription.restartSubscriptionId && restartId !== null;
        return (
          <Card title={subscription.planName} data-testid="client-plan-billing">
            <div className="flex flex-col items-start gap-3 p-4">
              <Badge tone={subscription.status === 'active' || subscription.status === 'trialing' ? 'success' : late ? 'danger' : 'neutral'}>
                {subscription.status === 'ended' ? t('account.billing.status.ended') : t(`agency.clients.billing.${subscription.status}`)}
              </Badge>
              <p className="text-title-md text-text">{subscription.status === 'ended' ? t(subscription.perSeat ? 'agency.plan.previousSeatRate' : 'agency.plan.previousRate', { rate }) : rate}</p>
              {subscription.perSeat && subscription.status !== 'ended' ? (
                <p className="text-small text-text-muted">
                  {t(subscription.quantity === 1 ? 'agency.plan.businessOneSeat' : 'agency.plan.businessSeats', { count: format.number(subscription.quantity) })}
                  {seatRate ? <> · {t(discounted ? 'agency.plan.businessSeatRateBeforeDiscount' : 'agency.plan.businessSeatRate', { price: seatRate })}</> : null}
                </p>
              ) : null}
              {date && !late ? <p className="text-body text-text-secondary">{t(subscription.status === 'ended' ? 'agency.plan.endedOn' : subscription.cancelAt ? 'agency.plan.endsOn' : 'agency.plan.renews', { date })}</p> : null}
              {paymentUrl ? (
                <Button asChild variant="primary"><a href={paymentUrl} data-testid="client-plan-checkout">{t('agency.plan.openCheckout')}</a></Button>
              ) : restartId ? (
                <Button variant="primary" disabled={busy} onClick={() => {
                  const action = { id: restartId, action: 'restart' as const };
                  if (pendingCheckout || late) void run(action);
                  else setConfirmation(action);
                }} data-testid="client-plan-restart-open">{actionLabel}</Button>
              ) : null}
              {subscription.canCancel ? (
                <Button variant="secondary" onClick={() => setConfirmation({ id: subscription.id, action: 'cancel' })} data-testid="client-plan-cancel-open">{t('agency.plan.cancelSubscription')}</Button>
              ) : null}
              <Dialog open={confirmCancel || confirmRestart} onOpenChange={open => { if (!open && !busy) setConfirmation(null); }}>
                <DialogContent title={confirmCancel ? t('agency.plan.cancelNamed', { name: subscription.planName }) : actionLabel} closeLabel={t('shell.close')}
                  {...(confirmCancel ? { description: cancelDescription } : restartDescription === undefined ? {} : { description: restartDescription })}>
                  <div className="flex flex-wrap justify-end gap-2">
                    <Button variant="secondary" disabled={busy} onClick={() => setConfirmation(null)}>{t('records.cancel')}</Button>
                    <Button variant={confirmCancel ? 'danger' : 'primary'} disabled={busy} onClick={() => void run()}
                      data-testid={confirmCancel ? 'client-plan-cancel-confirm' : 'client-plan-restart-confirm'}>{confirmCancel ? t('agency.plan.cancelSubscription') : actionLabel}</Button>
                  </div>
                </DialogContent>
              </Dialog>
            </div>
          </Card>
        );
      }}</Loaded>
    </section>
  );
}
