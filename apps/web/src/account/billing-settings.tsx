// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import {
  Badge,
  Button,
  Card,
  Checkbox,
  EmptyState,
  FieldRow,
  Icon,
  Input,
  Mono,
  Notice,
  Sheet,
  SheetContent,
  Switch,
  Table,
  TableBody,
  TableCell,
  TableHead,
  TableHeader,
  TableRow,
  cn,
} from '@mados/ui';
import { useNavigate, useRouterState } from '@tanstack/react-router';
import { CircleCheck, CreditCard, FileText, Receipt } from 'lucide-react';
import { useRef, useState, type ReactNode } from 'react';
import { ReadCache, useApi, useSession, useToolQuery } from '../api/api-context.tsx';
import { isSingleBusiness } from '../api/session.ts';
import type { ToolCallError } from '../api/tools.ts';
import { useApp } from '../app-context.tsx';
import type { MessageKey } from '../i18n/translator.ts';
import { SectionHeader, useSettingsChange } from '../settings/access.tsx';
import { useToast } from '../shell/toasts.tsx';
import { CardFields, useCardStep } from './billing-card.tsx';
import { BILLING_READS, onPlan, type Billing, type BillingDetails, type BillingInterval, type BillingStatus, type CardOnFile, type Invoice, type PlanOffer } from './billing-types.ts';
import { useIntent } from '../shared/act.tsx';
import { actionWords } from '../shared/actions.ts';
import { CountryPicker } from '../shared/country-picker.tsx';
import { IfMay } from '../shared/may.tsx';
import { ConfirmDialog } from '../money/payments/list-parts.tsx';
import { Amount, AppLink, errorOf, FormDialog, Loaded, SkeletonRows, type Money } from './parts.tsx';
import { RunningAds, useRunningAds } from './running-ads.tsx';
import { appPath } from './search.ts';
import { laterLines, linesFrom } from './address-lines.ts';
import { usePagedList } from '../shared/pages.tsx';

export const BILLING_HREF = '/agency/settings/billing';
export const CHOOSE_PLAN_HREF = `${BILLING_HREF}?plans=1`;

export function PlanRoomHint({ error, path }: { error: ToolCallError | null; path: string }) {
  const { t } = useApp();
  const refused = error?.code === 'invalid_input' && error.fieldMessage(path) !== null;
  const billing = useToolQuery('billing.get', refused ? {} : null);
  const b = billing.data;
  if (!refused || !b?.enabled || (onPlan(b) && b.plan?.subAccountLimit === null)) return null;
  return (
    <Button asChild size="sm" variant="secondary" className="self-start">
      <AppLink href={CHOOSE_PLAN_HREF} data-testid="plan-room-choose">
        {onPlan(b) ? t('account.billing.room.upgrade') : t('account.billing.choose')}
      </AppLink>
    </Button>
  );
}

const STATUS_TONE: Record<BillingStatus, 'neutral' | 'accent' | 'success' | 'warning' | 'danger'> = {
  none: 'neutral',
  trialing: 'accent',
  active: 'success',
  past_due: 'warning',
  ended: 'danger',
};

const brandName = (brand: string) => brand.charAt(0).toUpperCase() + brand.slice(1);
const expiryText = (card: CardOnFile) => `${String(card.expMonth).padStart(2, '0')}/${String(card.expYear).slice(-2)}`;

function useCardText() {
  const { t } = useApp();
  return (card: CardOnFile) => t('account.billing.card.number', { brand: brandName(card.brand), last4: card.last4, expiry: expiryText(card) });
}

function useLimitText() {
  const { t, format } = useApp();
  return (plan: PlanOffer) =>
    plan.subAccountLimit === null ? t('account.billing.limit.any') : plan.subAccountLimit === 1 ? t('account.billing.limit.one') : t('account.billing.limit.upTo', { count: format.number(plan.subAccountLimit) });
}

export function BillingSection() {
  const { t } = useApp();
  const navigate = useNavigate();
  const search = useRouterState({ select: (s) => s.location.search as Record<string, unknown> });
  const pathname = useRouterState({ select: (s) => s.location.pathname });
  const billing = useToolQuery('billing.get', {});
  const [choosing, setChoosing] = useState(search['plans'] === 1 || search['plans'] === '1' || search['plans'] === true);
  const [cardOpen, setCardOpen] = useState(search['card'] === 1 || search['card'] === '1' || search['card'] === true || search['card'] === 'true');
  const back = appPath(search['back']);

  const closeChooser = () => {
    setChoosing(false);
    if (search['plans'] !== undefined) void navigate({ href: pathname, replace: true });
  };
  const saved = useRef(false);
  const closeCard = () => {
    setCardOpen(false);
    const wasSaved = saved.current;
    saved.current = false;
    if (wasSaved && back !== undefined) void navigate({ href: back });
    else if (search['card'] !== undefined || search['back'] !== undefined) void navigate({ href: pathname, replace: true });
  };

  return (
    <div className="flex max-w-200 flex-col gap-4" data-testid="settings-billing">
      <SectionHeader title={t('account.billing.title')} />
      {billing.error ? (
        billing.error.code === 'forbidden' ? (
          <Notice tone="warning" title={t('account.billing.refused')} description={billing.error.message} data-testid="billing-refused" />
        ) : (
          <Loaded query={billing}>{() => null}</Loaded>
        )
      ) : !billing.data ? (
        <SkeletonRows rows={6} />
      ) : !billing.data.enabled ? (
        <EmptyState icon={CreditCard} title={t('account.billing.off.title')} data-testid="billing-off" />
      ) : (
        <BillingBody billing={billing.data} onChoose={() => setChoosing(true)} onCard={() => setCardOpen(true)} />
      )}
      {billing.data?.enabled ? (
        <>
          <PlanChooser open={choosing} onClose={closeChooser} billing={billing.data} />
          <BillingCardDialog
            open={cardOpen}
            onClose={closeCard}
            onSaved={() => {
              saved.current = true;
            }}
            billing={billing.data}
          />
        </>
      ) : null}
    </div>
  );
}

function BillingBody({ billing, onChoose, onCard }: { billing: Billing; onChoose: () => void; onCard: () => void }) {
  const running = onPlan(billing);
  return (
    <>
      <Standing billing={billing} onChoose={onChoose} onCard={onCard} />
      <div data-flat className="-mx-4 flex flex-col">
        <PlanCard billing={billing} onChoose={onChoose} />
        <div className="grid grid-cols-1 divide-y divide-border border-b border-border md:grid-cols-2 md:divide-y-0">
          <div>
            <CardOnFileCard billing={billing} onCard={onCard} />
          </div>
          <div>
            <DetailsCard details={billing.details} />
          </div>
        </div>
        {billing.suspended ? <ClientsChargedCard /> : null}
        {running ? <EstimateCard /> : null}
        {running ? <ActiveCard /> : null}
        <InvoicesCard />
      </div>
    </>
  );
}

function Standing({ billing, onChoose, onCard }: { billing: Billing; onChoose: () => void; onCard: () => void }) {
  const { t, format } = useApp();
  const date = (iso: string | null) => (iso ? format.date(new Date(iso)) : '');
  if (billing.suspended) {
    const unpaid = billing.openInvoiceId !== null && billing.status !== 'ended' && billing.status !== 'none';
    return (
      <Notice
        tone="danger"
        data-testid="billing-standing"
        title={t('account.billing.standing.suspended')}
        description={unpaid ? t('account.billing.standing.suspendedUnpaid') : t('account.billing.standing.suspendedEnded')}
        action={unpaid ? <PayOpenButton id={billing.openInvoiceId} /> : <Button size="sm" variant="primary" onClick={onChoose}>{t('account.billing.choose')}</Button>}
      />
    );
  }
  if (billing.status === 'past_due') {
    return (
      <Notice
        tone="warning"
        data-testid="billing-standing"
        title={t('account.billing.standing.pastDue', { date: date(billing.pastDueSince) })}
        description={billing.suspendsAt ? t('account.billing.standing.suspendsAt', { date: date(billing.suspendsAt) }) : undefined}
        action={<PayOpenButton id={billing.openInvoiceId} />}
      />
    );
  }
  if (billing.status === 'trialing' && billing.card === null) {
    return (
      <Notice
        tone="info"
        data-testid="billing-standing"
        title={t('account.billing.standing.trialNoCard', { date: date(billing.trialEndsAt) })}
        description={t('account.billing.standing.trialNoCardDescription')}
        action={
          <Button size="sm" variant="primary" onClick={onCard}>
            {t('account.billing.card.add')}
          </Button>
        }
      />
    );
  }
  if (billing.cancelAt !== null && running(billing)) {
    return (
      <Notice
        tone="warning"
        data-testid="billing-standing"
        title={t('account.billing.standing.ending', { date: date(billing.cancelAt) })}
        action={<KeepPlanButton />}
      />
    );
  }
  return null;
}

const running = onPlan;

function PayOpenButton({ id }: { id: string | null }) {
  const { t } = useApp();
  const [open, setOpen] = useState(false);
  if (id === null) return null;
  return (
    <>
      <Button size="sm" variant="primary" onClick={() => setOpen(true)} data-testid="billing-pay-open">
        {t('account.billing.invoice.pay')}
      </Button>
      <InvoiceSheet id={open ? id : null} onClose={() => setOpen(false)} />
    </>
  );
}

function KeepPlanButton() {
  const { t } = useApp();
  const { change } = useSettingsChange();
  const [busy, setBusy] = useState(false);
  const keep = async () => {
    setBusy(true);
    await change({ tool: 'billing.subscription.keep', input: {}, manage: false, refresh: BILLING_READS, done: () => t('account.billing.kept') });
    setBusy(false);
  };
  return (
    <IfMay tool="activity-log.undo">
      <Button size="sm" variant="secondary" onClick={() => void keep()} disabled={busy} data-testid="billing-keep">
        {t('account.billing.keep')}
      </Button>
    </IfMay>
  );
}

function PlanCard({ billing, onChoose }: { billing: Billing; onChoose: () => void }) {
  const { t, format } = useApp();
  const limitText = useLimitText();
  const [cancelOpen, setCancelOpen] = useState(false);
  const plan = billing.plan;
  const date = (iso: string | null) => (iso ? format.date(new Date(iso)) : '');
  const when =
    billing.status === 'trialing'
      ? t('account.billing.plan.trialEnds', { date: date(billing.trialEndsAt) })
      : billing.cancelAt !== null
        ? t('account.billing.plan.ends', { date: date(billing.cancelAt) })
        :
          billing.status !== 'ended' && billing.currentPeriodEnd && (plan?.price.amountMicros ?? 0) > 0
          ? t('account.billing.plan.renews', { date: date(billing.currentPeriodEnd) })
          : null;
  return (
    <Card
      title={t('account.billing.plan.title')}
      data-testid="billing-plan"
      actions={
        <div className="flex flex-wrap justify-end gap-2">
          {running(billing) && billing.cancelAt === null ? (
            <Button size="sm" variant="ghost" onClick={() => setCancelOpen(true)} data-testid="billing-cancel-open">
              {t('account.billing.cancel')}
            </Button>
          ) : null}
          <Button size="sm" variant={running(billing) ? 'secondary' : 'primary'} onClick={onChoose} data-testid="billing-choose">
            {running(billing) ? t('account.billing.change') : t('account.billing.choose')}
          </Button>
        </div>
      }
    >
      <div className="flex flex-col gap-1 px-4 pb-4">
        {plan && billing.status !== 'none' ? (
          <>
            <div className="flex flex-wrap items-baseline gap-x-3 gap-y-1">
              <span className="text-title-md text-text" data-testid="billing-plan-name">
                {t('account.billing.plan.name', { name: plan.name })}
              </span>
              <span className="text-body text-text-secondary" data-testid="billing-plan-price">
                {billing.interval === 'year'
                  ? t('account.billing.perYear', { price: format.micros((plan.launchPrice ?? plan.price).amountMicros * (plan.annualMonths ?? 12), plan.price.currency) })
                  : t('account.billing.perMonth', { price: format.micros((plan.launchPrice ?? plan.price).amountMicros, plan.price.currency) })}
              </span>
              <Badge tone={STATUS_TONE[billing.status]}>{t(`account.billing.status.${billing.status}` as MessageKey)}</Badge>
            </div>
            <span className="text-body text-text-secondary">{limitText(plan)}</span>
            {plan.launchPrice ? (
              <span className="text-small text-text-muted" data-testid="billing-plan-founding">
                {billing.interval === 'year'
                  ? t('account.billing.plan.foundingYearly', { price: format.micros(plan.price.amountMicros * (plan.annualMonths ?? 12), plan.price.currency) })
                  : t('account.billing.plan.founding', { price: format.micros(plan.price.amountMicros, plan.price.currency) })}
              </span>
            ) : null}
            {when ? <span className="text-small text-text-muted">{when}</span> : null}
            {billing.nextInterval && billing.currentPeriodEnd ? (
              <span className="text-small text-text-muted" data-testid="billing-next-interval">
                {t(billing.nextInterval === 'year' ? 'account.billing.plan.yearlyFrom' : 'account.billing.plan.monthlyFrom', { date: format.date(new Date(billing.currentPeriodEnd)) })}
              </span>
            ) : null}
            {billing.credit.amountMicros > 0 ? (
              <span className="text-small text-text-muted">{t('account.billing.plan.credit', { amount: format.micros(billing.credit.amountMicros, billing.credit.currency) })}</span>
            ) : null}
          </>
        ) : (
          <span className="text-body-medium text-text">{billing.status === 'ended' ? t('account.billing.plan.endedTitle') : t('account.billing.plan.noneTitle')}</span>
        )}
      </div>
      <CancelDialog open={cancelOpen} onClose={() => setCancelOpen(false)} billing={billing} />
    </Card>
  );
}

function CancelDialog({ open, onClose, billing }: { open: boolean; onClose: () => void; billing: Billing }) {
  const { t, format } = useApp();
  const { change } = useSettingsChange();
  const end = billing.status === 'trialing' ? billing.trialEndsAt : billing.currentPeriodEnd;
  const date = end ? format.date(new Date(end)) : '';
  const { session } = useSession();
  const agency = open && !isSingleBusiness(session);
  const found = useToolQuery('clients.list', agency ? { paused: false, limit: 200 } : null);
  const clients = (found.data?.clients ?? []).filter((c) => !c.operatingBusiness);
  const charged = useToolQuery('client-plans.subscriptions.list', agency ? {} : null);
  const paying = charged.data?.subscriptions ?? [];
  const unread = agency ? [found, charged].find((q) => q.data === undefined && q.error?.code !== 'forbidden') : undefined;
  const interval = billing.nextInterval ?? billing.interval;
  const quote = useToolQuery('billing.estimate.get', open && billing.plan ? { planId: billing.plan.id, interval } : null);
  const again = quote.error ? null : quote.data;
  const money = (m: Money) => format.micros(m.amountMicros, m.currency);
  const names = (of: { name: string }[], more: string | null | undefined) => format.list(of.map((c) => c.name)) + (more ? ' …' : '');
  return (
    <FormDialog
      open={open}
      onClose={onClose}
      testId="billing-cancel"
      title={t('account.billing.cancelTitle')}
      description={t('account.billing.cancelDescription', { date })}
      submit={t('account.billing.cancelSubmit')}
      tone="danger"
      disabled={unread !== undefined}
      onSubmit={async () => {
        let refused: ToolCallError | null = null;
        await change({
          tool: 'billing.subscription.cancel',
          input: {},
          manage: false,
          refresh: BILLING_READS,
          done: (b) => t('account.billing.cancelled', { date: b.cancelAt ? format.date(new Date(b.cancelAt)) : date }),
          onError: (error) => {
            refused = error;
            return true;
          },
        });
        return refused;
      }}
    >
      {() => (
        <div className="flex max-h-80 flex-col gap-2 overflow-y-auto text-body text-text-secondary">
          <p>{t('account.billing.cancelKeep')}</p>
          {unread ? <Loaded<unknown> query={unread} rows={1}>{() => null}</Loaded> : null}
          {clients.length > 0 ? <p data-testid="billing-cancel-clients">{t('account.billing.cancelClients', { clients: names(clients, found.data?.cursor) })}</p> : null}
          {paying.length > 0 ? <p data-testid="billing-cancel-paying">{t('account.billing.cancelPaying', { clients: names(paying, null) })}</p> : null}
          {again ? (
            <p data-testid="billing-cancel-return">
              {t(again.tax.amountMicros > 0 ? 'account.billing.cancelReturnTax' : 'account.billing.cancelReturn', {
                price: t(interval === 'year' ? 'account.billing.perYear' : 'account.billing.perMonth', { price: money(again.total) }),
                tax: money(again.tax),
              })}
            </p>
          ) : null}
          {billing.plan?.launchPrice && billing.status !== 'trialing' ? <p>{t('account.billing.cancelFounding')}</p> : null}
        </div>
      )}
    </FormDialog>
  );
}

function CardOnFileCard({ billing, onCard }: { billing: Billing; onCard: () => void }) {
  const { t } = useApp();
  return (
    <Card
      title={t('account.billing.card.title')}
      data-testid="billing-card"
      actions={
        <Button size="sm" variant="ghost" onClick={onCard} data-testid="billing-card-open">
          {billing.card ? t('account.billing.card.replace') : t('account.billing.card.add')}
        </Button>
      }
    >
      <div className="flex items-center gap-2 px-4 pb-4 text-body">
        <Icon icon={CreditCard} size="sm" className="text-text-muted" />
        {billing.card ? (
          <span className="flex flex-wrap items-baseline gap-x-2" data-testid="billing-card-number">
            <span className="text-text">{brandName(billing.card.brand)}</span>
            <Mono className="text-text">{t('account.billing.card.last4', { last4: billing.card.last4 })}</Mono>
            <span className="text-small text-text-muted">{t('account.billing.card.expires', { expiry: expiryText(billing.card) })}</span>
          </span>
        ) : (
          <span className="text-text-muted">{t('account.billing.card.none')}</span>
        )}
      </div>
    </Card>
  );
}

export function BillingCardDialog({ open, onClose, onSaved, billing }: { open: boolean; onClose: () => void; onSaved?: () => void; billing: Billing }) {
  const { t } = useApp();
  const api = useApi();
  const toast = useToast();
  const cardText = useCardText();
  const step = useCardStep(open);
  return (
    <FormDialog
      open={open}
      onClose={onClose}
      testId="billing-card-dialog"
      title={billing.card ? t('account.billing.card.replace') : t('account.billing.card.add')}
      description={billing.openInvoiceId ? t('account.billing.card.openInvoice') : t('account.billing.card.description')}
      submit={t('account.billing.card.save')}
      disabled={!step.fieldsUrl || step.check !== null}
      fields={['token']}
      onSubmit={async () => {
        try {
          const data = await step.withCard((token, operationId) => api.change('billing.payment-methods.set', { token }, { operationId }).then((r) => r.data));
          api.cache.invalidate(...BILLING_READS, 'wallet.get');
          api.cache.set(ReadCache.key('billing.get', {}), data.billing);
          toast({ message: data.billing.card ? t('account.billing.card.saved', { card: cardText(data.billing.card) }) : t('account.billing.card.savedPlain') });
          onSaved?.();
          return null;
        } catch (caught) {
          return errorOf(caught);
        }
      }}
    >
      {(error) => (
        <>
          <CardFields step={step} />
          {error?.fieldMessage('token') ? <p className="text-small text-danger">{error.fieldMessage('token')}</p> : null}
          <p className="text-small text-text-muted">{t('account.billing.card.never')}</p>
        </>
      )}
    </FormDialog>
  );
}

function DetailsCard({ details }: { details: BillingDetails }) {
  const { t } = useApp();
  const [open, setOpen] = useState(false);
  const address = details.address ? [...details.address.lines, [details.address.postalCode, details.address.city].filter(Boolean).join(' '), details.address.region, details.address.country].filter(Boolean).join(', ') : null;
  const row = (label: string, value: string | null) => (
    <div className="flex flex-col gap-0.5 sm:flex-row sm:gap-3">
      <dt className="w-24 shrink-0 text-small text-text-muted">{label}</dt>
      <dd className={cn('min-w-0 break-words text-body', value ? 'text-text' : 'text-text-muted')}>{value ?? t('account.billing.details.notSet')}</dd>
    </div>
  );
  return (
    <Card
      title={t('account.billing.details.title')}
      data-testid="billing-details"
      actions={
        <Button size="sm" variant="ghost" onClick={() => setOpen(true)} data-testid="billing-details-open">
          {t('account.billing.details.edit')}
        </Button>
      }
    >
      <dl className="flex flex-col gap-2 px-4 pb-4">
        {row(t('account.billing.details.name'), details.name)}
        {row(t('account.billing.details.email'), details.email)}
        {row(t('account.billing.details.address'), address)}
        {row(t('account.billing.details.taxId'), details.taxId)}
      </dl>
      <DetailsDialog key={open ? 'open' : 'shut'} open={open} onClose={() => setOpen(false)} details={details} />
    </Card>
  );
}

function DetailsDialog({ open, onClose, details }: { open: boolean; onClose: () => void; details: BillingDetails }) {
  const { t } = useApp();
  const { change } = useSettingsChange();
  const [name, setName] = useState(details.name ?? '');
  const [email, setEmail] = useState(details.email ?? '');
  const [line1, setLine1] = useState(details.address?.lines[0] ?? '');
  const [line2, setLine2] = useState(laterLines(details.address?.lines));
  const [city, setCity] = useState(details.address?.city ?? '');
  const [region, setRegion] = useState(details.address?.region ?? '');
  const [postal, setPostal] = useState(details.address?.postalCode ?? '');
  const [country, setCountry] = useState(details.address?.country ?? '');
  const [taxId, setTaxId] = useState(details.taxId ?? '');
  const text = (v: string) => (v.trim() ? v.trim() : null);
  const anyAddress = [line1, line2, city, region, postal, country].some((v) => v.trim());
  const field = (id: string, label: string, value: string, set: (v: string) => void, error: ToolCallError | null, path: string, extra: Partial<Parameters<typeof Input>[0]> = {}) => (
    <FieldRow label={label} htmlFor={id} error={error?.fieldMessage(path) ?? null}>
      <Input id={id} value={value} onChange={(e) => set(e.target.value)} {...extra} />
    </FieldRow>
  );
  return (
    <FormDialog
      open={open}
      onClose={onClose}
      testId="billing-details-dialog"
      title={t('account.billing.details.title')}
      submit={t('account.billing.details.save')}
      fields={['name', 'email', 'address', 'taxId']}
      onSubmit={async () => {
        let refused: ToolCallError | null = null;
        await change({
          tool: 'billing.details.update',
          input: {
            name: text(name),
            email: text(email),
            address: anyAddress
              ? { lines: linesFrom(line1, line2, details.address?.lines), city: city.trim(), region: text(region), postalCode: text(postal), country: country.trim().toUpperCase() }
              : null,
            taxId: text(taxId),
          },
          manage: false,
          refresh: BILLING_READS,
          done: () => t('account.billing.details.saved'),
          onError: (error) => {
            refused = error;
            return true;
          },
        });
        return refused;
      }}
    >
      {(error) => (
        <>
          {field('bd-name', t('account.billing.details.name'), name, setName, error, 'name', { autoComplete: 'organization' })}
          {field('bd-email', t('account.billing.details.email'), email, setEmail, error, 'email', { type: 'email', autoComplete: 'email' })}
          {field('bd-line1', t('account.billing.details.line1'), line1, setLine1, error, 'address.lines', { autoComplete: 'address-line1' })}
          {field('bd-line2', t('account.billing.details.line2'), line2, setLine2, error, 'address.lines.1', { autoComplete: 'address-line2' })}
          <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
            {field('bd-city', t('account.billing.details.city'), city, setCity, error, 'address.city', { autoComplete: 'address-level2' })}
            {field('bd-region', t('account.billing.details.region'), region, setRegion, error, 'address.region', { autoComplete: 'address-level1' })}
            {field('bd-postal', t('account.billing.details.postalCode'), postal, setPostal, error, 'address.postalCode', { autoComplete: 'postal-code' })}
            <FieldRow label={t('account.billing.details.country')} htmlFor="bd-country" error={error?.fieldMessage('address.country') ?? null}>
              <CountryPicker id="bd-country" value={country} onChange={setCountry} empty={t('shared.country.notGiven')} />
            </FieldRow>
          </div>
          {field('bd-tax', t('account.billing.details.taxId'), taxId, setTaxId, error, 'taxId')}
          <p className="text-small text-text-muted">{t('account.billing.details.next')}</p>
        </>
      )}
    </FormDialog>
  );
}

function EstimateCard() {
  const { t, format } = useApp();
  const estimate = useToolQuery('billing.estimate.get', {});
  return (
    <Card title={t('account.billing.estimate.title')} data-testid="billing-estimate">
      <div className="flex flex-col gap-3 px-4 pb-4">
        <Loaded query={estimate} rows={3}>
          {(e) => (
            <>
              <div className="flex flex-wrap items-baseline justify-between gap-2">
                <span className="text-body text-text-secondary">{t('account.billing.estimate.on', { date: format.date(new Date(e.periodEnd)) })}</span>
                <Amount value={e.total} className="text-title-md text-text" />
              </div>
              <dl className="flex flex-col gap-1 text-body">
                <Line label={t('account.billing.estimate.plan', { name: e.plan.name })} value={e.planPrice} />
                {e.extras.length > 0 ? <Line label={t('account.billing.estimate.extras', { count: format.number(e.extras.length) })} value={e.extrasTotal} /> : null}
                {e.credit.amountMicros > 0 ? <Line label={t('account.billing.estimate.credit')} value={{ ...e.credit, amountMicros: -e.credit.amountMicros }} /> : null}
                <Line label={t('account.billing.estimate.tax')} value={e.tax} />
              </dl>
            </>
          )}
        </Loaded>
      </div>
    </Card>
  );
}

function Line({ label, value }: { label: string; value: { amountMicros: number; currency: string } }) {
  return (
    <div className="flex items-baseline justify-between gap-3">
      <dt className="min-w-0 text-text-secondary">{label}</dt>
      <dd>
        <Amount value={value} />
      </dd>
    </div>
  );
}

function ClientsChargedCard() {
  const { t, format } = useApp();
  const { session } = useSession();
  const { change } = useSettingsChange();
  const query = useToolQuery('client-plans.subscriptions.list', isSingleBusiness(session) ? null : {});
  const charged = query.data?.subscriptions ?? [];
  const [ending, setEnding] = useState<(typeof charged)[number] | null>(null);
  const failed = query.data === undefined && query.error !== null && query.error.code !== 'forbidden';
  if (charged.length === 0 && !failed) return null;
  return (
    <Card title={t('account.billing.clientsCharged')} data-testid="billing-clients-charged">
      <ul className="flex flex-col divide-y divide-border px-4 pb-4">
        {failed ? (
          <li>
            <Loaded query={query}>{() => null}</Loaded>
          </li>
        ) : null}
        {charged.map((s) => (
          <li key={s.id} className="flex items-center justify-between gap-3 py-2">
            <div className="flex min-w-0 flex-col">
              <span className="truncate text-body text-text">{s.name}</span>
              <span className="text-small text-text-muted">
                {s.planName}
                {s.status === 'past-due' ? <> · {t('agency.clients.billing.past-due')}</> : s.currentPeriodEnd ? <> · {t('agency.plan.renews', { date: format.date(new Date(s.currentPeriodEnd)) })}</> : null}
              </span>
            </div>
            <Button size="sm" variant="danger" className="shrink-0" onClick={() => setEnding(s)}>
              {t('agency.plan.cancelAtOnce')}
            </Button>
          </li>
        ))}
      </ul>
      {ending ? (
        <ConfirmDialog
          open
          title={t('agency.plan.cancelNamed', { name: `${ending.planName} (${ending.name})` })}
          confirm={t('agency.plan.cancelAtOnce')}
          keep={t('shell.close')}
          testId="billing-client-cancel"
          onClose={() => setEnding(null)}
          onConfirm={() => {
            setEnding(null);
            void change({
              tool: 'client-plans.cancel',
              input: { subAccountId: ending.subAccountId, subscriptionId: ending.id },
              done: (d) => t(d.status === 'ended' ? 'agency.plan.ended' : 'agency.plan.cancelled'),
              refresh: ['client-plans.subscriptions.list'],
              undoable: false,
              manage: false,
            });
          }}
        />
      ) : null}
    </Card>
  );
}

function ActiveCard() {
  const { t, format } = useApp();
  const [all, setAll] = useState(false);
  const active = useToolQuery('billing.active.list', {});
  const billing = useToolQuery('billing.get', {});
  const openNow = useToolQuery('billing.keep-active.list', {});
  const limit = billing.data?.plan?.subAccountLimit ?? null;
  const open = openNow.data?.subAccounts.length;
  return (
    <Card title={t('account.billing.active.title')} data-testid="billing-active">
      <div className="flex flex-col gap-2 px-4 pb-4">
        <Loaded query={active} rows={2}>
          {(a) => (
            <>
              {open !== undefined ? (
                <p className="text-body text-text" data-testid="billing-open">
                  {limit === null ? t('account.billing.active.open', { open: format.number(open) }) : t('account.billing.active.openOf', { open: format.number(open), limit: format.number(limit) })}
                </p>
              ) : null}
              <p className="text-body text-text-secondary">
                {t('account.billing.active.used', { count: format.number(a.count), from: format.date(new Date(a.periodStart)), to: format.date(new Date(a.periodEnd)) })}
              </p>
              {a.subAccounts.length > 0 ? (
                <ul className="flex flex-col divide-y divide-border">
                  {(all ? a.subAccounts : a.subAccounts.slice(0, 5)).map((s) => (
                    <li key={s.subAccountId} className="flex flex-wrap items-baseline justify-between gap-x-3 py-1.5" data-active={s.name}>
                      <span className="text-body text-text">{s.name}</span>
                      <span className="text-small text-text-muted">
                        {t('account.billing.active.first', {
                          what: s.firstActivity === 'usage' ? t('account.billing.active.usage') : t(`account.billing.active.action.${s.firstActivity}` as MessageKey) || actionWords(s.firstActivity, t),
                          when: format.dateTime(new Date(s.firstActiveAt)),
                        })}
                      </span>
                    </li>
                  ))}
                </ul>
              ) : null}
              {a.subAccounts.length > 5 ? (
                <Button size="sm" variant="ghost" className="self-start" onClick={() => setAll((v) => !v)}>
                  {all ? t('account.billing.active.fewer') : t('account.billing.active.all', { count: format.number(a.subAccounts.length) })}
                </Button>
              ) : null}
            </>
          )}
        </Loaded>
      </div>
    </Card>
  );
}

const INVOICE_TONE = { open: 'warning', paid: 'success', void: 'neutral' } as const;

function InvoicesCard() {
  const { t, format } = useApp();
  const [openId, setOpenId] = useState<string | null>(null);
  const invoices = usePagedList('billing.invoices.list', { limit: 25 });
  return (
    <Card title={t('account.billing.invoices.title')} data-testid="billing-invoices">
      <div className="flex flex-col gap-2 px-4 pb-4">
        <Loaded query={invoices} rows={3}>
          {(data) =>
            data.invoices.length === 0 ? (
              <p className="flex items-center gap-2 py-1 text-body text-text-muted" data-testid="billing-invoices-empty">
                <Icon icon={Receipt} size="sm" />
                {t('account.billing.invoices.empty')}
              </p>
            ) : (
              <>
                <Table data-testid="billing-invoices-table">
                  <TableHeader>
                    <TableRow>
                      <TableHead>{t('account.billing.invoice.number')}</TableHead>
                      <TableHead>{t('account.billing.invoice.issued')}</TableHead>
                      <TableHead>{t('account.billing.invoice.total')}</TableHead>
                      <TableHead>{t('account.billing.invoice.status')}</TableHead>
                    </TableRow>
                  </TableHeader>
                  <TableBody>
                    {data.invoices.map((inv) => (
                      <TableRow key={inv.id} className="cursor-pointer" onClick={() => setOpenId(inv.id)} data-invoice={inv.number}>
                        <TableCell>
                          <button type="button" className="font-mono text-mono text-text hover:underline" onClick={() => setOpenId(inv.id)}>
                            {inv.number}
                          </button>
                        </TableCell>
                        <TableCell className="whitespace-nowrap text-text-muted">{format.date(new Date(inv.issuedAt))}</TableCell>
                        <TableCell>
                          <Amount value={inv.total} />
                        </TableCell>
                        <TableCell>
                          <Badge tone={INVOICE_TONE[inv.status]}>{t(`account.billing.invoice.${inv.status}` as MessageKey)}</Badge>
                        </TableCell>
                      </TableRow>
                    ))}
                  </TableBody>
                </Table>
                {invoices.pager}
              </>
            )
          }
        </Loaded>
      </div>
      <InvoiceSheet id={openId} onClose={() => setOpenId(null)} />
    </Card>
  );
}

function InvoiceSheet({ id, onClose }: { id: string | null; onClose: () => void }) {
  const { t, format } = useApp();
  const api = useApi();
  const toast = useToast();
  const invoice = useToolQuery('billing.invoices.get', id ? { id } : null);
  const [error, setError] = useState<ToolCallError | null>(null);
  const [busy, setBusy] = useState(false);
  const intent = useIntent();
  const pay = async (inv: Invoice) => {
    setBusy(true);
    setError(null);
    const input = { id: inv.id };
    try {
      await api.change('billing.invoices.pay', input, { operationId: intent.operationFor(input) });
      intent.after();
      api.cache.invalidate(...BILLING_READS);
      toast({ message: t('account.billing.invoice.paidToast', { number: inv.number }) });
    } catch (caught) {
      const failed = errorOf(caught);
      intent.after(failed);
      setError(failed);
    }
    setBusy(false);
  };
  const date = (iso: string) => format.date(new Date(iso));
  return (
    <Sheet open={id !== null} onOpenChange={(next) => (next ? null : onClose())}>
      <SheetContent title={invoice.data ? t('account.billing.invoice.title', { number: invoice.data.number }) : t('account.billing.invoices.title')} closeLabel={t('shell.close')} className="w-full overflow-y-auto sm:w-120" data-testid="billing-invoice">
        <Loaded query={invoice} rows={5}>
          {(inv) => (
            <div className="flex flex-col gap-4">
              <div className="flex flex-wrap items-center gap-2">
                <Badge tone={INVOICE_TONE[inv.status]}>{t(`account.billing.invoice.${inv.status}` as MessageKey)}</Badge>
                <span className="text-small text-text-muted">{t('account.billing.invoice.period', { from: date(inv.periodStart), to: date(inv.periodEnd) })}</span>
              </div>
              {error ? <Notice tone="danger" title={t('account.billing.invoice.declined')} description={error.message} /> : null}
              {inv.status === 'open' ? (
                <Button variant="primary" className="self-start" onClick={() => void pay(inv)} disabled={busy} data-testid="billing-invoice-pay">
                  {t('account.billing.invoice.payAmount', { amount: format.micros(inv.total.amountMicros, inv.total.currency) })}
                </Button>
              ) : null}
              <dl className="flex flex-col gap-1 text-body">
                {inv.lines.map((line, i) => (
                  <Line key={`${line.kind}-${i}`} label={line.description} value={line.amount} />
                ))}
                <div className="my-1 border-t border-border" />
                <Line label={t('account.billing.invoice.subtotal')} value={inv.subtotal} />
                <Line label={t('account.billing.invoice.tax')} value={inv.tax} />
                <div className="flex items-baseline justify-between gap-3 text-body-medium">
                  <dt className="text-text">{t('account.billing.invoice.total')}</dt>
                  <dd>
                    <Amount value={inv.total} className="text-text" />
                  </dd>
                </div>
              </dl>
              <InvoiceFacts inv={inv} />
            </div>
          )}
        </Loaded>
      </SheetContent>
    </Sheet>
  );
}

function InvoiceFacts({ inv }: { inv: Invoice }) {
  const { t, format } = useApp();
  const to = [inv.billedTo.name, inv.billedTo.email, inv.billedTo.taxId].filter(Boolean).join(' · ');
  const facts: { key: string; label: string; value: ReactNode }[] = [
    { key: 'issued', label: t('account.billing.invoice.issued'), value: format.date(new Date(inv.issuedAt)) },
    ...(to ? [{ key: 'to', label: t('account.billing.invoice.billedTo'), value: to }] : []),
    ...(inv.paidAt
      ? [
          {
            key: 'paid',
            label: t('account.billing.invoice.paidOn'),
            value: inv.paidWith ? t('account.billing.invoice.paidWith', { date: format.date(new Date(inv.paidAt)), brand: brandName(inv.paidWith.brand), last4: inv.paidWith.last4 }) : format.date(new Date(inv.paidAt)),
          },
        ]
      : []),
    ...(inv.nextAttemptAt ? [{ key: 'next', label: t('account.billing.invoice.nextAttempt'), value: format.dateTime(new Date(inv.nextAttemptAt)) }] : []),
    ...(inv.receiptId ? [{ key: 'receipt', label: t('account.billing.invoice.receipt'), value: t('account.billing.invoice.receiptSent') }] : []),
  ];
  return (
    <div className="flex flex-col gap-3">
      <dl className="flex flex-col gap-1.5">
        {facts.map((f) => (
          <div key={f.key} className="flex flex-col gap-0.5 sm:flex-row sm:gap-3">
            <dt className="w-28 shrink-0 text-small text-text-muted">{f.label}</dt>
            <dd className="min-w-0 break-words text-body text-text">{f.value}</dd>
          </div>
        ))}
      </dl>
      {inv.attempts.length > 0 ? (
        <div className="flex flex-col gap-1" data-testid="billing-invoice-attempts">
          <p className="text-small-medium text-text-secondary">{t('account.billing.invoice.attempts')}</p>
          <ul className="flex flex-col gap-1">
            {inv.attempts.map((a) => (
              <li key={a.at} className="flex items-start gap-2 text-body">
                <Icon icon={a.outcome === 'paid' ? CircleCheck : FileText} size="sm" className={a.outcome === 'paid' ? 'mt-0.5 text-success' : 'mt-0.5 text-danger'} />
                <span className="min-w-0">
                  <span className="text-text">{a.outcome === 'paid' ? t('account.billing.invoice.attemptPaid') : t('account.billing.invoice.attemptDeclined')}</span>{' '}
                  <span className="text-text-muted">{format.dateTime(new Date(a.at))}</span>
                  {a.reason ? <span className="block text-small text-text-muted">{a.reason}</span> : null}
                </span>
              </li>
            ))}
          </ul>
        </div>
      ) : null}
    </div>
  );
}

function PlanChooser({ open, onClose, billing }: { open: boolean; onClose: () => void; billing: Billing }) {
  const { t, format } = useApp();
  const api = useApi();
  const toast = useToast();
  const limitText = useLimitText();
  const cardText = useCardText();
  const plans = useToolQuery('billing.plans.list', open ? {} : null);
  const intent = useIntent();
  const [codeOpen, setCodeOpen] = useState(false);
  const [codeText, setCodeText] = useState('');
  const [codeError, setCodeError] = useState<string | null>(null);
  const [checking, setChecking] = useState(false);
  const [coded, setCoded] = useState<{ plan: PlanOffer; code: string } | null>(null);
  const { session } = useSession();
  const navigate = useNavigate();
  const single = isSingleBusiness(session) && billing.suggestedPlanId !== null;
  const listed = plans.data?.plans ?? [];
  const offers = [...listed, ...(coded && !listed.some((p) => p.id === coded.plan.id) ? [coded.plan] : [])].sort((a, b) => a.price.amountMicros - b.price.amountMicros);
  const current = running(billing) ? billing.plan : null;
  const [picked, setPicked] = useState<string | null>(null);
  const [newCard, setNewCard] = useState(false);
  const costsNothing = (p: PlanOffer) => p.price.amountMicros === 0 && p.extraMinimum === null;
  const paying = current !== null && !costsNothing(current);
  const plan = offers.find((p) => p.id === picked) ?? offers.find((p) => p.id === (paying ? current.id : current === null ? billing.suggestedPlanId : null)) ?? (paying ? undefined : offers.find((p) => p.id !== current?.id)) ?? null;
  const starting = current === null || (costsNothing(current) && plan !== null && !costsNothing(plan));
  const openList = useToolQuery('billing.keep-active.list', open ? {} : null);
  const openNow = openList.data?.subAccounts ?? [];
  const limit = plan?.subAccountLimit ?? null;
  const mustChoose = limit !== null && openNow.length > limit;
  const [keep, setKeep] = useState<string[] | null>(null);
  const kept = keep ?? openNow.slice(0, limit ?? 0).map((s) => s.id);
  const ads = useRunningAds(open && mustChoose, { within: openNow.map((s) => s.id).filter((id) => !kept.includes(id)) });
  const withKeep = mustChoose ? { keepActive: kept, ...ads.answer } : {};
  const pastDue = billing.status === 'past_due';
  const pastDuePaid = pastDue && plan !== null && plan.id !== current?.id && !costsNothing(plan);
  const owingOnFree = pastDuePaid && current !== null && costsNothing(current);
  const needsCard = !owingOnFree && ((starting && plan !== null && !costsNothing(plan)) || pastDuePaid) && (newCard || billing.card === null);
  const step = useCardStep(open && needsCard);
  const trial = starting && plan !== null && !billing.trialUsed && plan.trialDays > 0;
  const runningInterval: BillingInterval = current === null ? 'month' : (billing.nextInterval ?? billing.interval ?? 'month');
  const [yearlyPicked, setYearly] = useState<boolean | null>(null);
  const yearly = yearlyPicked ?? runningInterval === 'year';
  const annualOffered = offers.find((p) => (p.annualMonths ?? null) !== null)?.annualMonths ?? null;
  const yearlyFor = (p: PlanOffer) => yearly && (p.annualMonths ?? null) !== null;
  const interval: BillingInterval = plan !== null && yearlyFor(plan) ? 'year' : 'month';
  const intervalOnly = plan !== null && plan.id === current?.id && interval !== runningInterval;
  const price = (p: PlanOffer) => format.micros((p.launchPrice ?? p.price).amountMicros * (yearlyFor(p) ? (p.annualMonths ?? 12) : 1), p.price.currency);
  const usual = (p: PlanOffer) => format.micros(p.price.amountMicros * (yearlyFor(p) ? (p.annualMonths ?? 12) : 1), p.price.currency);
  const withCode = coded !== null && plan?.id === coded.plan.id ? { code: coded.code } : {};
  const applyCode = async () => {
    const code = codeText.trim();
    if (!code || checking) return;
    setChecking(true);
    setCodeError(null);
    try {
      const found = (await api.call('billing.plans.list', { code })).plans.find((p) => !listed.some((o) => o.id === p.id));
      if (found) {
        setCoded({ plan: found, code });
        setPicked(found.id);
      } else setCodeError(t('account.billing.choose.codeUnknown'));
    } catch (caught) {
      setCodeError(errorOf(caught).message);
    } finally {
      setChecking(false);
    }
  };

  const unchanged = plan !== null && plan.id === current?.id && !intervalOnly;
  const paysNow = plan !== null && !unchanged && !costsNothing(plan) && !owingOnFree && (pastDuePaid || (starting && !trial));
  const quote = useToolQuery('billing.estimate.get', open && paysNow ? { planId: plan.id, interval, ...withCode } : null);
  const now = quote.error ? null : (quote.data ?? null);
  const paidNote = (due: typeof now) => {
    if (!due) return quote.error?.message ?? null;
    const total = format.micros(due.total.amountMicros + (due.unpaid?.amountMicros ?? 0), due.total.currency);
    return due.tax.amountMicros > 0 && !due.unpaid?.amountMicros
      ? t(interval === 'year' ? 'account.billing.choose.paidTaxNoteYearly' : 'account.billing.choose.paidTaxNote', { total, tax: format.micros(due.tax.amountMicros, due.tax.currency) })
      : t(interval === 'year' ? 'account.billing.choose.paidNoteYearly' : 'account.billing.choose.paidNote', { price: total });
  };
  const note = !plan || unchanged || (starting && costsNothing(plan))
    ? plan && starting && billing.openInvoiceId ? t('account.billing.choose.unpaidNow') : null
    : intervalOnly
      ? t(interval === 'year' ? 'account.billing.choose.yearlyNext' : 'account.billing.choose.monthlyNext', { price: price(plan), date: billing.currentPeriodEnd ? format.date(new Date(billing.currentPeriodEnd)) : '' })
    : owingOnFree
      ? t('account.billing.choose.payFirstNote')
      : pastDue && costsNothing(plan)
      ? t('account.billing.choose.pastDueFreeNote')
      : paysNow
      ? paidNote(now)
      : starting
      ? t(interval === 'year' ? 'account.billing.choose.trialNoteYearly' : 'account.billing.choose.trialNote', { days: format.number(plan.trialDays), price: price(plan), date: format.date(new Date(Date.now() + plan.trialDays * 86_400_000)) })
      : billing.status === 'trialing'
        ? costsNothing(plan)
          ? t('account.billing.choose.trialEndsNote')
          : t('account.billing.choose.trialChangeNote', { date: billing.trialEndsAt ? format.date(new Date(billing.trialEndsAt)) : '' })
        : current && plan.price.amountMicros > current.price.amountMicros
          ? t('account.billing.choose.upNote')
          : t('account.billing.choose.downNote');

  return (
    <FormDialog
      open={open}
      onClose={() => {
        setPicked(null);
        setKeep(null);
        setNewCard(false);
        setCodeOpen(false);
        setCodeText('');
        setCodeError(null);
        setCoded(null);
        setYearly(null);
        onClose();
      }}
      testId="billing-plans"
      title={starting ? (trial && plan ? t('account.billing.choose.trialTitle', { days: format.number(plan.trialDays) }) : t('account.billing.choose.title')) : t('account.billing.change')}
      submit={!plan || unchanged ? t('account.billing.choose') : starting ? (trial ? t('account.billing.choose.startTrial') : t('account.billing.choose.start', { name: plan.name })) : intervalOnly ? t(interval === 'year' ? 'account.billing.choose.billYearly' : 'account.billing.choose.billMonthly') : t('account.billing.choose.changeTo', { name: plan.name })}
      disabled={!plan || unchanged || owingOnFree || (paysNow && (!now || quote.refreshing)) || (needsCard && (!step.fieldsUrl || step.check !== null)) || (mustChoose && limit !== null && kept.length > limit) || ads.loading}
      fields={['planId', 'paymentMethodToken', 'keepActive', 'runningAds', 'interval']}
      onSubmit={async () => {
        if (!plan) return null;
        try {
          const input = { planId: plan.id, interval, ...withCode, ...withKeep };
          if (current === null) {
            const run = (token: string | undefined, operationId: string) =>
              api.change('billing.subscription.start', { ...input, ...(token ? { paymentMethodToken: token } : {}) }, { operationId }).then((r) => r.data);
            const data = needsCard ? await step.withCard((token, operationId) => run(token, operationId)) : await run(undefined, intent.operationFor({ start: input }));
            toast({ message: data.billing.status === 'trialing' ? t('account.billing.choose.trialStarted', { name: plan.name }) : t('account.billing.choose.started', { name: plan.name }) });
            if (billing.mustStartPlan === true) void navigate({ to: '/' });
          } else {
            const move = (token: string | undefined, operationId: string) =>
              api.change('billing.plan.change', { ...input, ...(token ? { paymentMethodToken: token } : {}) }, { operationId }).then((r) => r.data);
            const data = needsCard ? await step.withCard((token, operationId) => move(token, operationId)) : await move(undefined, intent.operationFor({ change: input }));
            toast({ message: data.billing.status === 'trialing' && starting ? t('account.billing.choose.trialStarted', { name: plan.name }) : t('account.billing.choose.changed', { name: plan.name }) });
          }
          intent.after();
          api.cache.invalidate(...BILLING_READS, 'clients.list');
          setPicked(null);
          setNewCard(false);
          return null;
        } catch (caught) {
          const failed = errorOf(caught);
          intent.after(failed);
          ads.refresh();
          return failed;
        }
      }}
    >
      {(error) => (
        <>
          {plans.error ? <Notice tone="danger" title={t('account.refused')} description={plans.error.message} /> : null}
          {annualOffered !== null ? (
            <label className="flex items-center gap-2 text-body text-text">
              <Switch checked={yearly} onCheckedChange={(on) => setYearly(on)} data-testid="billing-yearly" />
              {t('account.billing.choose.yearly')}
              <Badge tone="success">{t('account.billing.choose.save', { months: format.number(12 - annualOffered) })}</Badge>
            </label>
          ) : null}
          {error?.fieldMessage('interval') ? <p className="text-small text-danger">{error.fieldMessage('interval')}</p> : null}
          <div role="radiogroup" aria-label={t('account.billing.choose.title')} className="flex flex-col gap-2" data-testid="billing-plan-options">
            {plans.data ? (
              offers.map((p) => {
                const chosen = plan?.id === p.id;
                const isCurrent = current?.id === p.id;
                return (
                  <button
                    key={p.id}
                    type="button"
                    role="radio"
                    aria-checked={chosen}
                    disabled={isCurrent && !(yearly !== (runningInterval === 'year') && (p.annualMonths ?? null) !== null)}
                    onClick={() => {
                      setPicked(p.id);
                      setKeep(null);
                    }}
                    data-plan={p.id}
                    className={cn(
                      'flex items-center justify-between gap-3 rounded-md border px-3 py-2.5 text-start transition-colors focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-accent',
                      chosen ? 'border-accent bg-accent-soft' : 'border-border hover:bg-surface-hover',
                      isCurrent && 'cursor-default opacity-70',
                    )}
                  >
                    <span className="flex min-w-0 flex-col gap-0.5">
                      <span className="flex items-center gap-2 text-body-medium text-text">
                        {p.name}
                        {isCurrent ? <Badge>{t('account.billing.choose.current')}</Badge> : null}
                      </span>
                      <span className="text-small text-text-muted">
                        {[
                          single ? null : limitText(p),
                          p.ownCarrier === true ? t('account.billing.choose.ownCarrier') : null,
                          !billing.trialUsed && p.trialDays > 0 ? t('account.billing.choose.trialDays', { days: format.number(p.trialDays) }) : null,
                        ]
                          .filter(Boolean)
                          .join(' · ')}
                      </span>
                    </span>
                    <span className="shrink-0 text-end">
                      <Mono className="text-body text-text">{price(p)}</Mono>
                      <span className="block text-small text-text-muted">{yearlyFor(p) ? t('account.billing.choose.year') : t('account.billing.choose.month')}</span>
                      {p.launchPrice ? (
                        <span className="block text-small text-text-muted" data-testid="billing-plan-founding-offer">
                          {t(yearlyFor(p) ? 'account.billing.choose.foundingYearly' : 'account.billing.choose.founding', { price: usual(p) })}
                        </span>
                      ) : null}
                    </span>
                  </button>
                );
              })
            ) : (
              <SkeletonRows rows={3} />
            )}
          </div>
          {error?.fieldMessage('planId') ? <p className="text-small text-danger">{error.fieldMessage('planId')}</p> : null}
          {plan && mustChoose && limit !== null ? (
            <div className="flex flex-col gap-2" data-testid="billing-keep-active">
              <p className="text-body-medium text-text">{t('account.billing.keep.title')}</p>
              <p className="text-small text-text-muted">{t('account.billing.keep.description', { name: plan.name, count: format.number(limit) })}</p>
              <ul className="flex flex-col gap-1">
                {openNow.map((s) => {
                  const on = kept.includes(s.id);
                  return (
                    <li key={s.id}>
                      <label className="flex items-center gap-2 text-body text-text">
                        <Checkbox
                          checked={on}
                          disabled={!on && kept.length >= limit}
                          onCheckedChange={(value) => setKeep(value === true ? [...kept, s.id] : kept.filter((id) => id !== s.id))}
                          data-testid="billing-keep-option"
                          data-sub-account={s.id}
                        />
                        {s.name}
                      </label>
                    </li>
                  );
                })}
              </ul>
              <p className="text-small text-text-muted">{t('account.billing.keep.count', { chosen: format.number(kept.length), count: format.number(limit) })}</p>
              {error?.fieldMessage('keepActive') ? <p className="text-small text-danger">{error.fieldMessage('keepActive')}</p> : null}
              <RunningAds ads={ads} named />
              {error?.fieldMessage('runningAds') ? <p className="text-small text-danger">{error.fieldMessage('runningAds')}</p> : null}
            </div>
          ) : null}
          {codeOpen ? (
            <FieldRow label={t('account.billing.choose.code')} htmlFor="billing-plan-code" error={codeError}>
              <div className="flex gap-2">
                <Input
                  id="billing-plan-code"
                  value={codeText}
                  autoComplete="off"
                  data-testid="billing-plan-code"
                  onChange={(e) => {
                    setCodeText(e.target.value);
                    setCodeError(null);
                  }}
                  onKeyDown={(e) => {
                    if (e.key !== 'Enter') return;
                    e.preventDefault();
                    void applyCode();
                  }}
                />
                <Button variant="secondary" disabled={!codeText.trim() || checking} onClick={() => void applyCode()} data-testid="billing-plan-code-apply">
                  {t('account.billing.choose.applyCode')}
                </Button>
              </div>
            </FieldRow>
          ) : (
            <Button size="sm" variant="ghost" className="self-start" onClick={() => setCodeOpen(true)} data-testid="billing-plan-code-open">
              {t('account.billing.choose.haveCode')}
            </Button>
          )}
          <p className="text-small text-text-muted">{t('account.billing.choose.everything')}</p>
          {plan && !owingOnFree && ((starting && !costsNothing(plan)) || pastDuePaid) ? (
            needsCard ? (
              <div className="flex flex-col gap-2">
                <p className="text-body-medium text-text">{t('account.billing.card.title')}</p>
                <CardFields step={step} />
                {error?.fieldMessage('paymentMethodToken') ? <p className="text-small text-danger">{error.fieldMessage('paymentMethodToken')}</p> : null}
              </div>
            ) : billing.card ? (
              <div className="flex flex-wrap items-center justify-between gap-2 rounded-md border border-border px-3 py-2">
                <span className="text-body text-text-secondary">{t('account.billing.choose.chargedTo', { card: cardText(billing.card) })}</span>
                <Button size="sm" variant="ghost" onClick={() => setNewCard(true)}>
                  {t('account.billing.choose.otherCard')}
                </Button>
              </div>
            ) : null
          ) : null}
          {plan && paysNow && now && (now.credit.amountMicros > 0 || (now.unpaid?.amountMicros ?? 0) > 0) ? (
            <dl className="flex flex-col gap-1 text-body" data-testid="billing-plan-credit">
              <Line label={t('account.billing.estimate.plan', { name: plan.name })} value={now.planPrice} />
              {now.credit.amountMicros > 0 ? <Line label={t('account.billing.estimate.credit')} value={{ ...now.credit, amountMicros: -now.credit.amountMicros }} /> : null}
              <Line label={t('account.billing.estimate.tax')} value={now.tax} />
              {now.unpaid && now.unpaid.amountMicros > 0 ? <Line label={t('account.billing.choose.unpaid')} value={now.unpaid} /> : null}
            </dl>
          ) : null}
          {note ? <p className="text-small text-text-muted" data-testid="billing-plan-note">{note}</p> : null}
        </>
      )}
    </FormDialog>
  );
}
