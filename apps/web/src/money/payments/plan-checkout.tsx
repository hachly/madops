// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, FieldRow, Icon, Input, Mono, Notice } from '@mados/ui';
import { Link, useParams } from '@tanstack/react-router';
import { ExternalLink } from 'lucide-react';
import { useEffect, useState } from 'react';
import type { ToolCallError } from '../../api/tools.ts';
import type { ToolOutput } from '../../api/tools.generated.ts';
import { useApp } from '../../app-context.tsx';
import { visitorForLink } from '../../api/visitor.ts';
import { deviceTimeZone } from '../../i18n/format.ts';
import { SignInFrame } from '../../account/sign-in/frame.tsx';
import { useMoney, type Money } from '../common.tsx';

type CheckoutOut = ToolOutput<'client-plans.checkout'>;

function CheckoutRenewal({ renewal }: { renewal: CheckoutOut['renewal'] }) {
  const { t } = useApp();
  const money = useMoney();
  const cadence = renewal.interval === 'month' ? 'agency.plan.businessMonthly' : 'agency.plan.businessYearly';
  const recurring = (total: Money) => t(cadence, { price: money(total) });
  return (
    <section className="flex flex-col gap-1 text-body text-text-secondary" aria-labelledby="plan-checkout-offer">
      <h2 id="plan-checkout-offer" className="text-title-sm text-text">{renewal.name}</h2>
      <p className="text-body-medium text-text">{recurring(renewal.recurringTotal)}</p>
      {renewal.seats ? <p>{t('money.plan.seatPrice', { count: renewal.seats.quantity, price: money(renewal.seats.unitPrice) })}</p> : null}
      {renewal.trialDays > 0 ? <p>{t('account.billing.choose.trialDays', { days: renewal.trialDays })}</p> : null}
      {renewal.setupFee && renewal.setupFee.amountMicros > 0 ? <p>{t('money.plan.oneTimeSetup', { price: money(renewal.setupFee) })}</p> : null}
      {renewal.coupon ? <p>{renewal.coupon.months === null
        ? t('money.plan.ongoingCoupon', { code: renewal.coupon.code })
        : t('money.plan.limitedCoupon', { code: renewal.coupon.code, count: renewal.coupon.months, regular: recurring(renewal.regularTotal) })}</p> : null}
    </section>
  );
}

export function PlanCheckoutScreen() {
  const { planId } = useParams({ strict: false });
  return <PlanCheckout key={planId} planId={planId} />;
}

function PlanCheckout({ planId }: { planId: string | undefined }) {
  const { t } = useApp();
  const money = useMoney();
  const [businessName, setBusinessName] = useState('');
  const [email, setEmail] = useState('');
  const [coupon, setCoupon] = useState('');
  const [error, setError] = useState<ToolCallError | null>(null);
  const [busy, setBusy] = useState(false);
  const [started, setStarted] = useState<CheckoutOut | null>(null);
  const [operationId] = useState(() => crypto.randomUUID());
  const [link, setLink] = useState<'checking' | 'valid' | 'gone' | 'unknown'>('checking');
  const [attempt, setAttempt] = useState(0);
  useEffect(() => {
    if (!planId) {
      setLink('gone');
      return;
    }
    let live = true;
    setLink('checking');
    void visitorForLink((client) => client.call('client-plans.signup-page.get', { clientPlanId: planId })).then((found) => {
      if (!live) return;
      if (found.error === null) setLink(found.data.status === 'valid' ? 'valid' : 'gone');
      else setLink(['not_found', 'invalid_input', 'unauthenticated'].includes(found.error.code) ? 'gone' : 'unknown');
    });
    return () => {
      live = false;
    };
  }, [planId, attempt]);

  const start = async () => {
    if (!planId) return;
    setBusy(true);
    setError(null);
    const timeZone = deviceTimeZone();
    const input = { clientPlanId: planId, businessName: businessName.trim(), email: email.trim(), ...(timeZone === 'UTC' ? {} : { timeZone }), ...(coupon.trim() ? { couponCode: coupon.trim() } : {}) };
    const found = await visitorForLink((client) => client.call('client-plans.checkout', input, operationId));
    if (found.error) setError(found.error);
    else setStarted(found.data);
    setBusy(false);
  };

  if (link === 'gone') {
    return (
      <SignInFrame title={t('money.plan.notFound')} testId="plan-checkout">
        <p className="text-body text-text-secondary" data-testid="plan-link-gone">
          {t('money.plan.notFoundDescription')}
        </p>
        <Link to="/sign-in" className="self-start text-body-medium text-text-accent underline">
          {t('money.plan.signIn')}
        </Link>
      </SignInFrame>
    );
  }
  if (link === 'unknown') {
    return (
      <SignInFrame title={t('money.plan.unchecked')} testId="plan-checkout">
        <Button variant="primary" className="self-start" onClick={() => setAttempt((n) => n + 1)} data-testid="plan-link-retry">
          {t('money.plan.tryAgain')}
        </Button>
      </SignInFrame>
    );
  }
  return (
    <SignInFrame title={t('money.plan.title')} testId="plan-checkout">
      {link === 'checking' ? null : started ? (
        <div className="flex flex-col gap-3">
          {started.renewal ? <CheckoutRenewal renewal={started.renewal} /> : null}
          <p className="flex items-center justify-between text-body">
            <span className="text-text-muted">{t('money.plan.dueNow')}</span>
            <Mono>{money(started.amountDue)}</Mono>
          </p>
          <Button variant="primary" asChild>
            <a href={started.checkoutUrl}>
              <Icon icon={ExternalLink} size="sm" />
              {t('money.plan.pay')}
            </a>
          </Button>
        </div>
      ) : (
        <form
          className="flex flex-col gap-3"
          onSubmit={(e) => {
            e.preventDefault();
            void start();
          }}
        >
          {error && !error.body.fields?.length ? <Notice tone="danger" title={t('money.plan.refused')} description={error.code === 'not_found' ? t('money.plan.notFound') : error.message} /> : null}
          <FieldRow label={t('money.plan.businessName')} htmlFor="plan-business" error={error?.fieldMessage('businessName') ?? null}>
            <Input id="plan-business" autoComplete="organization" value={businessName} onChange={(e) => setBusinessName(e.target.value)} />
          </FieldRow>
          <FieldRow label={t('money.plan.email')} htmlFor="plan-email" error={error?.fieldMessage('email') ?? null}>
            <Input id="plan-email" type="email" autoComplete="email" value={email} onChange={(e) => setEmail(e.target.value)} />
          </FieldRow>
          <FieldRow label={t('money.plan.coupon')} htmlFor="plan-coupon" error={error?.fieldMessage('couponCode') ?? null}>
            <Input id="plan-coupon" value={coupon} onChange={(e) => setCoupon(e.target.value)} />
          </FieldRow>
          <Button variant="primary" type="submit" disabled={busy || !businessName.trim() || !email.trim()}>
            {t('money.plan.continue')}
          </Button>
        </form>
      )}
    </SignInFrame>
  );
}
