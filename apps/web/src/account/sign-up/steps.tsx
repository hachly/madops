// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { currencyDisplay } from '@mados/shared/money';
import { Button, Icon, Notice, Skeleton, cn } from '@mados/ui';
import { Check, CreditCard, LoaderCircle, RotateCw } from 'lucide-react';
import { type FormEvent, type ReactNode, type RefObject, useEffect, useState } from 'react';
import { useApp } from '../../app-context.tsx';
import type { Formatters } from '../../i18n/format.ts';
import { BankCheckFrame } from '../../money/payments/bank-check.tsx';
import { useFieldsHeight } from '../../shared/card-fields.ts';
import { CurrencyPicker } from '../currency-picker.tsx';
import { WalletRow } from '../wallet-row.tsx';
import { type Cycle, type SavedCard, type Social, type SignupPlan, isFree, mailAppFor, periodPrice } from './draft.ts';
import { CodeInput, Field, ProviderMark, StepHead } from './parts.tsx';

export function money(format: Formatters, amountMicros: number, currency: string): string {
  const amount = format.micros(amountMicros, currency);
  return amount.includes(currency) ? amount : `${amount}\u00a0${currency}`;
}

export function Busy({ label }: { label: string }) {
  return (
    <>
      <Icon icon={LoaderCircle} size="sm" className="animate-spin" />
      {label}
    </>
  );
}

function Divider() {
  const { t } = useApp();
  return (
    <div className="flex items-center gap-3 py-1 text-small text-text-muted" aria-hidden="true">
      <span className="h-px flex-1 bg-border" />
      {t('signUpPage.or')}
      <span className="h-px flex-1 bg-border" />
    </div>
  );
}

export function VisitorLine({ state, onRetry }: { state: 'idle' | 'checking' | 'asking' | 'failed'; onRetry: () => void }) {
  const { t } = useApp();
  if (state === 'asking') {
    return (
      <p className="text-small text-text-secondary" role="status" data-testid="sign-up-visitor-asking">
        {t('signUpFlow.visitorAsking')}
      </p>
    );
  }
  if (state !== 'failed') return null;
  return (
    <div className="flex flex-wrap items-center gap-x-3 gap-y-1" role="alert" data-testid="sign-up-visitor-failed">
      <p className="text-small text-danger">{t('signUp.visitorCheckFailed')}</p>
      <button type="button" className="inline-flex items-center gap-1 text-small text-text-accent hover:underline" onClick={onRetry} data-testid="sign-up-visitor-retry">
        <Icon icon={RotateCw} size="sm" />
        {t('signUpPage.visitorRetry')}
      </button>
    </div>
  );
}

export function IdentityStep(props: {
  providers: Social[];
  email: string;
  onEmail: (value: string) => void;
  emailError: string | null;
  busy: boolean;
  onSocial: (provider: Social) => void;
  onSubmit: () => void;
  resume: { email: string; via: string; onContinue: () => void; onRestart: () => void } | null;
  legal: ReactNode;
  footer: ReactNode;
}) {
  const { t } = useApp();
  const names: Record<Social, string> = { google: t('signIn.google'), microsoft: t('signIn.microsoft'), apple: t('signIn.apple') };
  const submit = (event: FormEvent) => {
    event.preventDefault();
    props.onSubmit();
  };
  return (
    <section className="step-in flex flex-col" aria-labelledby="sign-up-identity">
      <StepHead title={props.resume ? t('signUpFlow.resumeTitle') : t('signUpPage.title')} testId="sign-up-identity" />
      {props.resume ? (
        <div className="mb-8 flex flex-col gap-4 rounded-lg border border-border bg-surface-subtle p-4" data-testid="sign-up-resume">
          <span className="truncate text-body-medium text-text">{props.resume.email}</span>
          <Button type="button" variant="primary" size="lg" className="w-full text-heading" disabled={props.busy} aria-busy={props.busy} onClick={props.resume.onContinue} data-testid="sign-up-resume-continue">
            {props.busy ? <Busy label={props.resume.via} /> : props.resume.via}
          </Button>
          <button type="button" className="self-start text-small text-text-secondary hover:text-text hover:underline" onClick={props.resume.onRestart} data-testid="sign-up-restart">
            {t('signUpFlow.otherEmail')}
          </button>
        </div>
      ) : null}
      <div className={cn('flex flex-col gap-2.5', props.resume && 'hidden')}>
        {props.providers.length > 0 ? (
          <>
            {props.providers.map((p) => (
              <Button key={p} type="button" size="lg" className="w-full gap-2.5 text-heading" disabled={props.busy} onClick={() => props.onSocial(p)} data-testid={`sign-up-social-${p}`}>
                <ProviderMark provider={p} />
                {t('signUpPage.continueWith', { provider: names[p] })}
              </Button>
            ))}
            <Divider />
          </>
        ) : null}
        <form className="flex flex-col gap-3" onSubmit={submit} noValidate data-testid="sign-up-form">
          <Field id="sign-up-email" label={t('signUpPage.email')} value={props.email} onChange={props.onEmail} error={props.emailError} type="email" autoComplete="email" autoFocus={props.providers.length === 0} />
          <Button type="submit" variant="primary" size="lg" className="w-full text-heading" disabled={props.busy} aria-busy={props.busy} data-testid="sign-up-email-continue">
            {props.busy ? <Busy label={t('signUpFlow.sending')} /> : t('signUpFlow.continueEmail')}
          </Button>
        </form>
      </div>
      {props.footer}
      <p className="pt-6 text-small text-text-muted" data-testid="sign-up-consent">
        {props.legal}
      </p>
    </section>
  );
}

export function CodeStep(props: {
  email: string;
  code: string;
  onCode: (value: string) => void;
  onComplete: (code: string) => void;
  error: string | null;
  busy: boolean;
  resendIn: number;
  onResend: () => void;
  onChangeEmail: () => void;
  footer: ReactNode;
}) {
  const { t } = useApp();
  const app = mailAppFor(props.email);
  const wait = `0:${String(props.resendIn).padStart(2, '0')}`;
  return (
    <section className="step-in flex flex-col" aria-labelledby="sign-up-code-title">
      <StepHead title={t('signUpPage.checkEmail')} lead={t('signUpFlow.codeLead', { email: props.email })} onBack={props.onChangeEmail} back={t('signUpFlow.otherEmail')} testId="sign-up-code-title" />
      <div className="flex flex-col gap-3">
        <CodeInput value={props.code} onChange={props.onCode} onComplete={props.onComplete} invalid={props.error !== null} disabled={props.busy} label={t('signUpFlow.codeLabel')} />
        <p className={cn('min-h-5 text-small', props.error ? 'text-danger' : 'text-text-secondary')} role={props.error ? 'alert' : 'status'} data-testid="sign-up-code-status">
          {props.error ?? (props.busy ? t('signUpFlow.codeChecking') : null)}
        </p>
      </div>
      <div className="flex flex-col gap-3 pt-4">
        {app ? (
          <Button asChild size="lg" className="w-full gap-2 text-heading">
            <a href={app.url} target="_blank" rel="noreferrer noopener" data-testid="sign-up-open-mail">
              {t('signUpPage.openMail', { app: app.app })}
            </a>
          </Button>
        ) : null}
        <div className="flex flex-wrap items-center gap-x-4 gap-y-2">
          <button type="button" className="text-small text-text-accent hover:underline disabled:text-text-muted disabled:no-underline" disabled={props.resendIn > 0 || props.busy} onClick={props.onResend} data-testid="sign-up-code-resend">
            {props.resendIn > 0 ? <span className="tabular-nums">{t('signUpFlow.resendIn', { time: wait })}</span> : t('signUpFlow.resend')}
          </button>
        </div>
      </div>
      {props.footer}
      <p className="pt-8 text-small text-text-muted">{t('signUpFlow.codeNote')}</p>
    </section>
  );
}

export function InUseStep({ signInAt, onOther }: { signInAt: string | null; onOther: () => void }) {
  const { t } = useApp();
  return (
    <section className="step-in flex flex-col" aria-labelledby="sign-up-in-use">
      <StepHead title={t('signUpFlow.inUseTitle')} testId="sign-up-in-use" />
      <div className="flex flex-col gap-3">
        <Button asChild variant="primary" size="lg" className="w-full text-heading">
          <a href={signInAt ? `https://${signInAt}/sign-in` : '/sign-in'} data-testid="sign-up-go-sign-in">
            {signInAt ? t('signUpFlow.signInAt', { address: signInAt }) : t('signUpPage.signIn')}
          </a>
        </Button>
        <Button type="button" size="lg" className="w-full text-heading" onClick={onOther} data-testid="sign-up-other-email">
          {t('signUpPage.useOtherEmail')}
        </Button>
      </div>
    </section>
  );
}

function limitText(t: ReturnType<typeof useApp>['t'], format: Formatters, plan: SignupPlan): string {
  return plan.subAccountLimit === null ? t('signUpPage.unlimited') : plan.subAccountLimit === 1 ? t('signUpPage.limitOne') : t('signUpPage.limitMany', { count: format.number(plan.subAccountLimit) });
}

function roughly(locale: string, amountMicros: number, currency: string): string {
  return new Intl.NumberFormat(locale, { style: 'currency', currency, currencyDisplay: currencyDisplay(locale, currency), minimumFractionDigits: 0, maximumFractionDigits: 0 }).format(Math.round(amountMicros / 1_000_000));
}

export function PlanStep(props: { plans: SignupPlan[]; planId: string | null; cycle: Cycle; onPlan: (id: string) => void; onCycle: (cycle: Cycle) => void; onContinue: () => void; onBack: () => void }) {
  const { t, format, prefs } = useApp();
  const yearly = props.plans.some((p) => !isFree(p) && p.annualMonths !== null);
  const months = props.plans.find((p) => !isFree(p) && p.annualMonths !== null)?.annualMonths ?? 12;
  const chosen = props.plans.find((p) => p.id === props.planId) ?? null;
  const move = (step: number) => {
    const at = props.plans.findIndex((p) => p.id === props.planId);
    const next = props.plans[(at + step + props.plans.length) % props.plans.length];
    if (next) {
      props.onPlan(next.id);
      document.getElementById(`sign-up-plan-${next.id}`)?.focus();
    }
  };
  return (
    <section className="step-in flex flex-col" aria-labelledby="sign-up-plan-title">
      <StepHead title={t('signUpFlow.planTitle')} lead={t('signUpFlow.planLead')} onBack={props.onBack} back={t('signUpFlow.otherEmail')} testId="sign-up-plan-title" />
      {yearly ? (
        <div role="radiogroup" aria-label={t('signUpPage.billing')} className="mb-4 grid grid-cols-2 gap-1 self-start rounded-md bg-chip p-1" data-testid="sign-up-cycle">
          {(['monthly', 'yearly'] as const).map((c) => (
            <button
              key={c}
              type="button"
              role="radio"
              aria-checked={props.cycle === c}
              onClick={() => props.onCycle(c)}
              className={cn('flex min-h-8 items-center justify-center gap-1.5 rounded-sm px-3 text-small-medium transition-colors', props.cycle === c ? 'bg-surface text-text shadow-xs' : 'text-text-secondary hover:text-text')}
              data-testid={`sign-up-cycle-${c}`}
            >
              {c === 'monthly' ? t('signUpPage.monthly') : t('signUpPage.yearly')}
              {c === 'yearly' && 12 - months > 0 ? <span className={cn('text-caption', props.cycle === c ? 'text-text-accent' : 'text-text-muted')}>{t('signUpPage.yearlySaves', { months: format.number(12 - months) })}</span> : null}
            </button>
          ))}
        </div>
      ) : null}
      <div
        role="radiogroup"
        aria-label={t('signUpPage.plan')}
        className="flex flex-col gap-2.5"
        data-testid="sign-up-plans"
        onKeyDown={(e) => {
          if (e.key === 'ArrowDown' || e.key === 'ArrowRight') {
            e.preventDefault();
            move(1);
          } else if (e.key === 'ArrowUp' || e.key === 'ArrowLeft') {
            e.preventDefault();
            move(-1);
          }
        }}
      >
        {props.plans.map((plan) => {
          const on = plan.id === props.planId;
          const free = isFree(plan);
          const cycle = free || plan.annualMonths === null ? 'monthly' : props.cycle;
          const shown = periodPrice(plan, cycle);
          const list = cycle === 'yearly' && plan.annualMonths !== null ? plan.price.amountMicros * 12 : plan.price.amountMicros;
          const local = free || !plan.localPrice ? null : roughly(prefs.locale, plan.localPrice.amountMicros * (cycle === 'yearly' ? (plan.annualMonths ?? 12) : 1), plan.localPrice.currency);
          return (
            <button
              key={plan.id}
              id={`sign-up-plan-${plan.id}`}
              type="button"
              role="radio"
              aria-checked={on}
              tabIndex={on || (props.planId === null && plan === props.plans[0]) ? 0 : -1}
              onClick={() => props.onPlan(plan.id)}
              onDoubleClick={props.onContinue}
              className={cn(
                'flex flex-col gap-3 rounded-xl border p-4 text-start transition-colors focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus',
                on ? 'border-accent bg-accent-soft ring-1 ring-accent' : 'border-border-strong bg-surface hover:bg-hover',
              )}
              data-testid={`sign-up-plan-${plan.id}`}
            >
              <span className="flex items-start justify-between gap-4">
                <span className="flex min-w-0 items-start gap-3">
                  <span aria-hidden="true" className={cn('mt-0.5 flex size-5 shrink-0 items-center justify-center rounded-full transition-colors', on ? 'bg-primary text-primary-text' : 'border border-border-control bg-surface')}>
                    {on ? <Icon icon={Check} size="xs" strong /> : null}
                  </span>
                  <span className="flex min-w-0 flex-col gap-0.5">
                    <span className="text-title-sm text-text">{plan.name}</span>
                    <span className="text-small text-text-secondary">{limitText(t, format, plan)}</span>
                    {free ? null : <span className="text-small text-text-secondary">{t('signUpFlow.trialDays', { days: format.number(plan.trialDays) })}</span>}
                  </span>
                </span>
                <span className="flex shrink-0 flex-col items-end gap-0.5">
                  <span className="text-title-md text-text tabular-nums" data-testid={`sign-up-price-${plan.id}`}>
                    {money(format, free ? 0 : shown, plan.price.currency)}
                  </span>
                  {free ? null : (
                    <span className="text-caption text-text-secondary tabular-nums">
                      {shown < list ? <span className="me-1.5 text-text-muted line-through">{money(format, list, plan.price.currency)}</span> : null}
                      {cycle === 'yearly' ? t('signUpPage.perYear') : t('signUpPage.perMonth')}
                    </span>
                  )}
                  {local ? (
                    <span className="text-caption text-text-secondary tabular-nums" data-testid={`sign-up-local-price-${plan.id}`}>
                      {t('signUpFlow.localPrice', { price: local })}
                    </span>
                  ) : null}
                </span>
              </span>
            </button>
          );
        })}
      </div>
      <Button type="button" variant="primary" size="lg" className="mt-6 w-full text-heading" disabled={chosen === null} onClick={props.onContinue} data-testid="sign-up-plan-continue">
        {t('signUpFlow.continue')}
      </Button>
    </section>
  );
}

export function CardStep(props: {
  plan: SignupPlan;
  cycle: Cycle;
  fieldsUrl: string | null | undefined;
  stripe: boolean;
  frame: RefObject<HTMLIFrameElement | null>;
  checkFrame: RefObject<HTMLIFrameElement | null>;
  check: string | null;
  saved: SavedCard | null;
  wallets: { script: string; key: string } | null;
  busy: boolean;
  problem: string | null;
  onSubmit: () => void;
  onWallet: (token: string) => Promise<void>;
  onWalletProblem: (message: string) => void;
  onUseSaved: () => void;
  onReplace: () => void;
  onBack: (() => void) | null;
  footer: ReactNode;
}) {
  const { t, format } = useApp();
  const { plan, cycle } = props;
  const due = periodPrice(plan, cycle);
  const charge = new Date(Date.now() + plan.trialDays * 86_400_000);
  const price = money(format, due, plan.price.currency);
  const [replacing, setReplacing] = useState(props.saved === null);
  useEffect(() => setReplacing(props.saved === null), [props.saved]);
  const submit = (event: FormEvent) => {
    event.preventDefault();
    if (!replacing && props.saved) props.onUseSaved();
    else props.onSubmit();
  };
  return (
    <section className="step-in flex flex-col" aria-labelledby="sign-up-card-title">
      <StepHead title={t('signUpFlow.cardTitle', { days: format.number(plan.trialDays) })} {...(props.onBack ? { onBack: props.onBack } : {})} testId="sign-up-card-title" />
      <dl className="mb-6 flex flex-col rounded-lg border border-border bg-surface-subtle p-4 text-body" data-testid="sign-up-due">
        <div className="flex items-baseline justify-between gap-4">
          <dt className="text-text-secondary">{t('signUpPage.dueToday')}</dt>
          <dd className="text-body-medium text-text tabular-nums" data-testid="sign-up-due-today">
            {money(format, 0, plan.price.currency)}
          </dd>
        </div>
      </dl>
      <form className="flex flex-col gap-3" onSubmit={submit} noValidate data-testid="sign-up-form">
        {props.saved && !replacing ? (
          <div className="flex items-center justify-between gap-3 rounded-md border border-border-strong bg-surface px-3 py-2.5" data-testid="sign-up-saved-card">
            <span className="flex items-center gap-2 text-body text-text">
              <Icon icon={CreditCard} size="sm" className="text-text-secondary" />
              {t('signUpFlow.savedCard', { brand: props.saved.brand.charAt(0).toUpperCase() + props.saved.brand.slice(1), last4: props.saved.last4 })}
            </span>
            <button
              type="button"
              className="shrink-0 text-small text-text-accent hover:underline"
              onClick={() => {
                setReplacing(true);
                props.onReplace();
              }}
              data-testid="sign-up-replace-card"
            >
              {t('signUpFlow.otherCard')}
            </button>
          </div>
        ) : (
          <>
            {props.check ? <BankCheckFrame url={props.check} title={t('account.billing.card.checkTitle')} frame={props.checkFrame} /> : null}
            {props.wallets && !props.check ? (
              <WalletRow
                wallets={props.wallets}
                currency={plan.price.currency}
                mayOpen={() => !props.busy}
                onToken={props.onWallet}
                onProblem={(message) => props.onWalletProblem(message || t('account.billing.card.silent'))}
              />
            ) : null}
            <div className={cn(props.check && 'hidden')}>
              {props.fieldsUrl === undefined ? (
                <Skeleton className="h-40 w-full rounded-md" />
              ) : props.fieldsUrl === null ? (
                <Notice tone="warning" title={t('account.billing.card.unavailable')} />
              ) : (
                <CardFrame url={props.fieldsUrl} frame={props.frame} title={t('account.billing.card.fields')} />
              )}
            </div>
            {props.stripe ? (
              <a href="https://stripe.com" target="_blank" rel="noreferrer noopener" className="self-end" data-testid="sign-up-powered-by-stripe">
                <img src="/marks/powered-by-stripe-black.svg" alt={t('signUpFlow.poweredByStripe')} className="h-6 dark:hidden" />
                <img src="/marks/powered-by-stripe-white.svg" alt={t('signUpFlow.poweredByStripe')} className="hidden h-6 dark:block" />
              </a>
            ) : null}
          </>
        )}
        {props.problem ? (
          <p role="alert" className="text-small text-danger" data-testid="sign-up-card-problem">
            {props.problem}
          </p>
        ) : null}
        {props.footer}
        <Button type="submit" variant="primary" size="lg" className="mt-2 w-full text-heading" disabled={props.busy || (replacing && !props.fieldsUrl)} aria-busy={props.busy} data-testid="sign-up-card-continue">
          {props.busy ? <Busy label={t('signUpPage.checkingCard')} /> : t('signUpPage.startTrial')}
        </Button>
        <p className="text-center text-small text-text-secondary" data-testid="sign-up-consent">
          {t('signUpFlow.renews', { price, period: cycle === 'yearly' ? t('signUpPage.year') : t('signUpPage.month'), date: format.date(charge) })}
        </p>
      </form>
    </section>
  );
}

function CardFrame({ url, frame, title }: { url: string; frame: RefObject<HTMLIFrameElement | null>; title: string }) {
  useFieldsHeight(frame);
  return (
    <div className="-mx-1">
      <iframe ref={frame} title={title} src={url} allow="payment" className="block h-40 w-full" data-testid="sign-up-card-fields" />
    </div>
  );
}

export function NameStep(props: {
  partnerCodes: {
    referralCode: string;
    onReferral: (value: string) => void;
    referralError: string | null;
    discountCode: string;
    onDiscount: (value: string) => void;
    discountError: string | null;
  } | null;
  askName: boolean;
  name: string;
  onName: (value: string) => void;
  nameError: string | null;
  business: string;
  onBusiness: (value: string) => void;
  businessError: string | null;
  address: { label: string; shown: string; domain: string | null; editing: boolean; status: string | null; taken: boolean; error: string | null; onEdit: () => void; onChange: (value: string) => void };
  currency: { code: string; choosing: boolean; onChoose: () => void; onChange: (code: string) => void };
  busy: boolean;
  priceNotice: ReactNode;
  problem: ReactNode;
  submitLabel: string;
  onSubmit: () => void;
  onBack: (() => void) | null;
  footer: ReactNode;
}) {
  const { t } = useApp();
  const submit = (event: FormEvent) => {
    event.preventDefault();
    props.onSubmit();
  };
  const { address, currency, partnerCodes } = props;
  const [codesOpen, setCodesOpen] = useState(Boolean(partnerCodes?.discountCode || partnerCodes?.referralCode));
  useEffect(() => {
    if (partnerCodes?.referralError || partnerCodes?.discountError) setCodesOpen(true);
  }, [partnerCodes?.referralError, partnerCodes?.discountError]);
  return (
    <section className="step-in flex flex-col" aria-labelledby="sign-up-name-title">
      <StepHead title={t('signUpFlow.nameTitle')} {...(props.onBack ? { onBack: props.onBack } : {})} testId="sign-up-name-title" />
      <form className="flex flex-col gap-5" onSubmit={submit} noValidate data-testid="sign-up-form">
        {props.askName ? <Field id="sign-up-name" label={t('signUpPage.name')} value={props.name} onChange={props.onName} error={props.nameError} autoComplete="name" autoFocus /> : null}
        <Field
          id="sign-up-business"
          label={t('signUpPage.business')}
          value={props.business}
          onChange={props.onBusiness}
          error={props.businessError}
          autoComplete="organization"
          autoFocus={!props.askName}
          hint={
            address.domain === null || address.editing ? null : (
              <span className="flex min-w-0 flex-wrap items-baseline gap-x-1.5" data-testid="sign-up-address">
                <span>{t('signUpFlow.addressSays')}</span>
                <span className="min-w-0 font-code text-text wrap-anywhere">
                  {address.shown || t('signUpFlow.addressPlaceholder')}
                  <span className="text-text-muted">.{address.domain}</span>
                </span>
                <button type="button" className="text-text-accent hover:underline" onClick={address.onEdit} data-testid="sign-up-address-edit">
                  {t('signUpFlow.edit')}
                </button>
              </span>
            )
          }
        />
        {address.domain !== null && address.editing ? (
          <Field
            id="sign-up-address-label"
            label={t('signUpPage.addressLabel')}
            value={address.label}
            onChange={address.onChange}
            error={address.error ?? (address.taken ? address.status : null)}
            hint={address.status ? <span className="inline-flex items-center gap-1">{address.taken ? null : <Icon icon={Check} size="sm" className="text-success" />}{address.status}</span> : null}
            autoComplete="off"
            suffix={`.${address.domain}`}
          />
        ) : null}
        <div className="flex flex-col gap-2 text-small text-text-secondary" data-testid="sign-up-currency">
          {currency.choosing ? (
            <>
              <span className="text-body-medium text-text">{t('signUpPage.businessCurrency')}</span>
              <CurrencyPicker id="sign-up-currency-pick" value={currency.code} onChange={currency.onChange} testId="sign-up-currency-pick" />
              <span>{t('signUpFlow.currencyRule')}</span>
            </>
          ) : (
            <span>
              {t('signUpFlow.currencySays', { currency: currency.code })}{' '}
              <button type="button" className="text-text-accent hover:underline" onClick={currency.onChoose} data-testid="sign-up-currency-change">
                {t('signUpPage.change')}
              </button>
            </span>
          )}
        </div>
        {partnerCodes && (
          <div className="flex flex-col gap-2 text-small text-text-secondary">
            <details open={codesOpen} onToggle={event => setCodesOpen(event.currentTarget.open)}>
              <summary className="cursor-pointer text-body-medium text-text-accent hover:underline">{t('signUpFlow.partnerCodes')}</summary>
              <div className="mt-3 flex flex-col gap-3">
                <Field id="sign-up-referral" label={t('signUpFlow.referralCode')} value={partnerCodes.referralCode} onChange={partnerCodes.onReferral} error={partnerCodes.referralError} autoComplete="off" />
                <Field id="sign-up-discount" label={t('signUpFlow.discountCode')} value={partnerCodes.discountCode} onChange={partnerCodes.onDiscount} error={partnerCodes.discountError} autoComplete="off" />
              </div>
            </details>
          </div>
        )}
        {props.priceNotice}
        {props.problem}
        {props.footer}
        <div className="flex flex-col gap-3 pt-1">
          <Button type="submit" variant="primary" size="lg" className="w-full text-heading" disabled={props.busy || address.taken} aria-busy={props.busy} aria-live="polite" data-testid="sign-up-submit">
            {props.busy ? <Busy label={props.submitLabel} /> : props.submitLabel}
          </Button>
        </div>
      </form>
    </section>
  );
}
