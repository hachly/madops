// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Checkbox, FieldRow, Icon, Input, Mono, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Switch } from '@mados/ui';
import { Copy, Plus } from 'lucide-react';
import { Link } from '@tanstack/react-router';
import { useState, type ReactNode } from 'react';
import { useApi, useToolQuery } from '../api/api-context.tsx';
import { useOwnCurrency } from '../api/boot.ts';
import type { ToolInput, ToolOutput } from '../api/tools.generated.ts';
import { useApp } from '../app-context.tsx';
import type { MessageKey } from '../i18n/translator.ts';
import { MoneyInput } from '../shared/money-input.tsx';
import { useToast } from '../shell/toasts.tsx';
import { featureLabel } from '../shell/features.ts';
import { CurrencyPicker } from './currency-picker.tsx';
import { errorOf, FormDialog } from './parts.tsx';
import { RunningAds, useRunningAds } from './running-ads.tsx';
import { sourceWord } from './snapshot-items.tsx';

export type ClientPlan = ToolOutput<'client-plans.list'>['plans'][number];
export type PlanBrand = ToolOutput<'brands.list'>['brands'][number];
type Coupon = ClientPlan['coupons'][number];
type Interval = ClientPlan['interval'];

export const FEATURE_GROUPS: readonly { id: 'today' | 'customers' | 'grow' | 'run'; modules: readonly string[] }[] = [
  { id: 'today', modules: ['dashboard', 'conversations', 'calendars', 'tasks'] },
  { id: 'customers', modules: ['contacts', 'companies', 'opportunities', 'projects', 'custom-objects'] },
  { id: 'grow', modules: ['marketing', 'email', 'sites', 'memberships', 'reputation', 'media'] },
  { id: 'run', modules: ['workflows', 'ai', 'payments', 'phone', 'reporting'] },
];
export const PLAN_FEATURES: readonly string[] = FEATURE_GROUPS.flatMap((g) => g.modules);

export const featuresOf = (plan: Pick<ClientPlan, 'modules'>): string[] => (plan.modules.length === 0 ? [...PLAN_FEATURES] : plan.modules.filter((m) => PLAN_FEATURES.includes(m)));

export const featureCount = (modules: readonly string[]): number => modules.filter((m) => PLAN_FEATURES.includes(m)).length;

export const saleLinkOf = (plan: Pick<ClientPlan, 'id'>, brand: Pick<PlanBrand, 'appHost'>): string => `https://${brand.appHost}/plans/${plan.id}`;

const whole = (text: string): number | undefined => (/^\d+$/.test(text.trim()) ? Number(text.trim()) : undefined);

const sameSet = (a: readonly string[], b: readonly string[]): boolean => a.length === b.length && a.every((x) => b.includes(x));

export function useCouponText(): (c: Coupon) => string {
  const { t, format } = useApp();
  return (c) => {
    const off = c.percentOff !== null ? t('agency.plans.couponPercent', { value: format.number(c.percentOff) }) : c.amountOff ? t('agency.plans.couponAmount', { amount: format.micros(c.amountOff.amountMicros, c.amountOff.currency) }) : '';
    const lasts = c.months === null ? t('agency.plans.couponForever') : t('agency.plans.couponMonths', { count: c.months });
    return t('agency.plans.couponText', { off, lasts });
  };
}

export function useCopy(): (text: string, done: string) => void {
  const toast = useToast();
  return (text, done) =>
    void navigator.clipboard.writeText(text).then(
      () => toast({ message: done }),
      () => toast({ message: text }),
    );
}

function Part({ title, aside, children }: { title?: string; aside?: ReactNode; children: ReactNode }) {
  return (
    <section className="flex flex-col gap-3 border-t border-border pt-4 first:border-t-0 first:pt-0">
      {title ? (
        <div className="flex flex-wrap items-center justify-between gap-2">
          <h3 className="text-heading text-text">{title}</h3>
          {aside}
        </div>
      ) : null}
      {children}
    </section>
  );
}

export function PlanDialog({ open, onClose, plan, brands, onCoupon }: { open: boolean; onClose: () => void; plan: ClientPlan | null; brands: readonly PlanBrand[]; onCoupon: (plan: ClientPlan) => void }) {
  const { t } = useApp();
  const api = useApi();
  const toast = useToast();
  const copy = useCopy();
  const couponText = useCouponText();
  const snapshots = useToolQuery('snapshots.list', {});
  const [brandId, setBrandId] = useState(plan?.brandId ?? brands.find((b) => b.isDefault)?.id ?? brands[0]?.id ?? '');
  const [name, setName] = useState(plan?.name ?? '');
  const [price, setPrice] = useState<number | null>(plan?.price.amountMicros ?? null);
  const [interval, setInterval] = useState<Interval>(plan?.interval ?? 'month');
  const [setupFee, setSetupFee] = useState<number | null>(plan?.setupFee?.amountMicros ?? null);
  const [perSeat, setPerSeat] = useState(plan?.perSeat ?? false);
  const [trial, setTrial] = useState(String(plan?.trialDays ?? 14));
  const [seats, setSeats] = useState(plan?.seats === null || plan?.seats === undefined ? '' : String(plan.seats));
  const [contacts, setContacts] = useState(plan?.limits.contacts === null || plan?.limits.contacts === undefined ? '' : String(plan.limits.contacts));
  const [modules, setModules] = useState<string[]>(plan ? featuresOf(plan) : [...PLAN_FEATURES]);
  const [snapshotId, setSnapshotId] = useState(plan?.snapshotId ?? 'none');
  const [approve, setApprove] = useState(plan?.approveSignups ?? false);
  const [picked, setPicked] = useState<string | null>(null);
  const [asked, setAsked] = useState<{ unsaid: boolean; beyond: boolean } | null>(null);
  const ads = useRunningAds(asked !== null, plan ? { clientPlanId: plan.id } : {}, asked?.beyond);
  const brand = brands.find((b) => b.id === brandId) ?? null;
  const ownCurrency = useOwnCurrency();
  const accounts = useToolQuery('payments.accounts.list', plan ? null : {});
  const takes = accounts.data?.accounts.find((a) => a.id === brand?.paymentAccountId)?.currencies;
  const own = ownCurrency ?? 'USD';
  const currency = plan?.price.currency ?? picked ?? (takes?.includes(own) === false ? (takes[0] ?? own) : own);
  const typed = (set: (amount: number | null) => void) => (amount: number | null) => {
    set(amount);
    setPicked(currency);
  };

  const trialDays = trial.trim() === '' ? 0 : whole(trial);
  const seatCount = seats.trim() === '' ? null : (whole(seats) ?? Number.NaN);
  const contactLimit = contacts.trim() === '' ? null : (whole(contacts) ?? Number.NaN);
  const seatsKept = plan !== null && plan.seats !== null && seatCount === null;
  const contactsKept = plan !== null && plan.limits.contacts !== null && contactLimit === null;
  const invalid = trialDays === undefined || Number.isNaN(seatCount) || Number.isNaN(contactLimit) || seatsKept || contactsKept;

  const changes: Omit<ToolInput<'client-plans.update'>, 'id'> = plan
    ? {
        ...(name.trim() !== plan.name ? { name: name.trim() } : {}),
        ...(price !== null && price !== plan.price.amountMicros ? { price: { amountMicros: price, currency } } : {}),
        ...(trialDays !== undefined && trialDays !== plan.trialDays ? { trialDays } : {}),
        ...(seatCount !== null && !Number.isNaN(seatCount) && seatCount !== plan.seats ? { seats: seatCount } : {}),
        ...(contactLimit !== null && !Number.isNaN(contactLimit) && contactLimit !== plan.limits.contacts ? { limits: { contacts: contactLimit } } : {}),
        ...(sameSet(modules, featuresOf(plan)) ? {} : { modules }),
        ...(approve !== plan.approveSignups ? { approveSignups: approve } : {}),
      }
    : {};
  const dirty = plan === null || Object.keys(changes).length > 0;
  const on = featureCount(modules);
  const takesAds = asked !== null && !modules.includes('marketing') && changes.modules !== undefined;
  const setGroup = (group: readonly string[], next: boolean) => setModules((all) => (next ? [...new Set([...all, ...group])] : all.filter((m) => !group.includes(m))));

  return (
    <FormDialog
      open={open}
      onClose={onClose}
      testId="plan-dialog"
      wide
      title={plan ? t('agency.plans.edit', { name: plan.name }) : t('agency.plans.create')}
      submit={plan ? t('wallet.save') : t('agency.plans.createSubmit')}
      disabled={!name.trim() || price === null || !brandId || invalid || on === 0 || !dirty || ads.loading}
      fields={['name', 'price', 'trialDays', 'seats', 'limits', 'setupFee', 'modules', 'snapshotId', ...(takesAds && (ads.list.length > 0 || ads.beyond) ? ['runningAds'] : [])]}
      onSubmit={async () => {
        if (price === null) return null;
        try {
          if (plan) {
            await api.change('client-plans.update', { id: plan.id, ...changes, ...(takesAds ? ads.answer : {}) });
            toast({ message: t('agency.plans.saved', { name: changes.name ?? plan.name }) });
          } else {
            await api.change('client-plans.create', {
              brandId,
              name: name.trim(),
              price: { amountMicros: price, currency },
              interval,
              ...(setupFee !== null && setupFee > 0 ? { setupFee: { amountMicros: setupFee, currency } } : {}),
              ...(perSeat ? { perSeat } : {}),
              ...(trialDays ? { trialDays } : {}),
              ...(seatCount !== null && !Number.isNaN(seatCount) ? { seats: seatCount } : {}),
              ...(contactLimit !== null && !Number.isNaN(contactLimit) ? { limits: { contacts: contactLimit } } : {}),
              ...(on === PLAN_FEATURES.length ? {} : { modules }),
              ...(snapshotId !== 'none' ? { snapshotId } : {}),
              ...(approve ? { approveSignups: approve } : {}),
            });
            toast({ message: t('agency.plans.created', { name: name.trim() }) });
          }
          api.cache.invalidate('client-plans.list', 'clients.list');
          return null;
        } catch (caught) {
          const refused = errorOf(caught);
          if (refused.fieldMessage('runningAds') !== null) setAsked({ unsaid: !ads.answer.runningAds, beyond: refused.code === 'forbidden' });
          ads.refresh();
          return refused;
        }
      }}
    >
      {(error) => (
        <div className="flex flex-col gap-4">
          <Part>
            <div className="grid gap-3 sm:grid-cols-2">
              <FieldRow label={t('agency.clients.brand')} htmlFor="plan-brand">
                <Select value={brandId} onValueChange={setBrandId} disabled={plan !== null}>
                  <SelectTrigger id="plan-brand">
                    <SelectValue />
                  </SelectTrigger>
                  <SelectContent>
                    {brands.map((b) => (
                      <SelectItem key={b.id} value={b.id}>
                        {b.name}
                      </SelectItem>
                    ))}
                  </SelectContent>
                </Select>
              </FieldRow>
              <FieldRow label={t('agency.plans.name')} htmlFor="plan-name" error={error?.fieldMessage('name') ?? null}>
                <Input id="plan-name" autoFocus value={name} onChange={(e) => setName(e.target.value)} />
              </FieldRow>
            </div>
          </Part>
          <Part title={t('agency.plans.part.price')}>
            <div className="grid gap-3 sm:grid-cols-3">
              <FieldRow label={t('agency.plans.price')} htmlFor="plan-price" error={error?.fieldMessage('price.currency') ? null : (error?.fieldMessage('price') ?? null)}>
                <MoneyInput id="plan-price" value={price} onChange={typed(setPrice)} currency={currency} />
              </FieldRow>
              <FieldRow label={t('profile.currency')} htmlFor="plan-currency" error={error?.fieldMessage('price.currency') ?? null}>
                <CurrencyPicker id="plan-currency" value={currency} onChange={setPicked} codes={takes} disabled={plan !== null} testId="plan-currency" />
              </FieldRow>
              <FieldRow label={t('agency.plans.interval')} htmlFor="plan-interval">
                <Select value={interval} onValueChange={(v) => setInterval(v === 'year' ? 'year' : 'month')} disabled={plan !== null}>
                  <SelectTrigger id="plan-interval">
                    <SelectValue />
                  </SelectTrigger>
                  <SelectContent>
                    <SelectItem value="month">{t('agency.plans.monthly')}</SelectItem>
                    <SelectItem value="year">{t('agency.plans.yearly')}</SelectItem>
                  </SelectContent>
                </Select>
              </FieldRow>
              <FieldRow label={t('agency.plans.setupFee')} htmlFor="plan-setup-fee" error={error?.fieldMessage('setupFee') ?? null}>
                <MoneyInput id="plan-setup-fee" value={setupFee} onChange={typed(setSetupFee)} currency={currency} disabled={plan !== null} />
              </FieldRow>
              <FieldRow label={t('agency.plans.trial')} htmlFor="plan-trial" error={error?.fieldMessage('trialDays') ?? (trialDays === undefined ? t('agency.plans.wholeNumber') : null)}>
                <Input id="plan-trial" inputMode="numeric" placeholder="0" value={trial} onChange={(e) => setTrial(e.target.value)} />
              </FieldRow>
              <label className="flex items-center gap-2 self-end pb-1.5 text-body text-text">
                <Switch checked={perSeat} onCheckedChange={setPerSeat} disabled={plan !== null} aria-label={t('agency.plans.perSeat')} data-testid="plan-per-seat" />
                {t('agency.plans.perSeat')}
              </label>
            </div>
          </Part>
          <Part title={t('agency.plans.part.limits')}>
            <div className="grid gap-3 sm:grid-cols-2">
              <FieldRow label={t('agency.plans.seats')} htmlFor="plan-seats" error={error?.fieldMessage('seats') ?? (seatsKept ? t('agency.plans.limitKept') : Number.isNaN(seatCount) ? t('agency.plans.wholeNumber') : null)}>
                <Input id="plan-seats" inputMode="numeric" placeholder={t('agency.plans.unlimited')} value={seats} onChange={(e) => setSeats(e.target.value)} />
              </FieldRow>
              <FieldRow
                label={t('agency.plans.contacts')}
                htmlFor="plan-contacts"
                error={error?.fieldMessage('limits') ?? (contactsKept ? t('agency.plans.limitKept') : Number.isNaN(contactLimit) ? t('agency.plans.wholeNumber') : null)}
              >
                <Input id="plan-contacts" inputMode="numeric" placeholder={t('agency.plans.unlimited')} value={contacts} onChange={(e) => setContacts(e.target.value)} />
              </FieldRow>
            </div>
          </Part>
          <Part title={t('agency.plans.features')}>
            <div className="grid gap-4 sm:grid-cols-2 lg:grid-cols-4" data-testid="plan-features">
              {FEATURE_GROUPS.map((g) => {
                const inGroup = g.modules.filter((m) => modules.includes(m)).length;
                const group = t(`nav.group.${g.id}` as MessageKey);
                return (
                  <fieldset key={g.id} className="flex flex-col gap-1.5">
                    <legend className="sr-only">{group}</legend>
                    <label className="flex items-center gap-2 pb-0.5 text-body-medium text-text">
                      <Checkbox
                        checked={inGroup === g.modules.length ? true : inGroup === 0 ? false : 'indeterminate'}
                        onCheckedChange={(next) => setGroup(g.modules, next === true)}
                        aria-label={t('agency.plans.allOf', { group })}
                      />
                      {group}
                    </label>
                    {g.modules.map((m) => (
                      <label key={m} className="flex items-center gap-2 ps-6 text-body text-text">
                        <Checkbox checked={modules.includes(m)} onCheckedChange={(next) => setModules((all) => (next === true ? [...all, m] : all.filter((x) => x !== m)))} />
                        {t(featureLabel(m))}
                      </label>
                    ))}
                  </fieldset>
                );
              })}
            </div>
            {on === 0 || error?.fieldMessage('modules') ? (
              <p role="alert" className="text-small text-danger">
                {on === 0 ? t('agency.plans.nothingOn') : error?.fieldMessage('modules')}
              </p>
            ) : null}
          </Part>
          <Part>
            <FieldRow label={t('agency.plans.snapshotField')} htmlFor="plan-snapshot" error={error?.fieldMessage('snapshotId') ?? null}>
              <Select value={snapshotId} onValueChange={setSnapshotId} disabled={plan !== null}>
                <SelectTrigger id="plan-snapshot">
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  <SelectItem value="none">{t('agency.clients.blank')}</SelectItem>
                  {(snapshots.data?.snapshots ?? []).map((s) => {
                    const word = sourceWord(s.source);
                    return (
                      <SelectItem key={s.id} value={s.id}>
                        {word ? t('snapshots.pick.named', { name: s.name, source: t(word) }) : s.name}
                      </SelectItem>
                    );
                  })}
                  {snapshotId !== 'none' && snapshots.data && !snapshots.data.snapshots.some((s) => s.id === snapshotId) ? <SelectItem value={snapshotId}>{t('agency.plans.snapshotGone')}</SelectItem> : null}
                </SelectContent>
              </Select>
            </FieldRow>
          </Part>
          <Part title={t('agency.plans.part.signups')}>
            <label className="flex items-center gap-2 text-body text-text">
              <Switch checked={approve} onCheckedChange={setApprove} aria-label={t('agency.plans.approve')} data-testid="plan-approve" />
              {t('agency.plans.approve')}
            </label>
            {plan && brand ? (
              <FieldRow label={t('agency.plans.saleLink')} htmlFor="plan-sale-link">
                <div className="flex items-center gap-1">
                  <Input id="plan-sale-link" readOnly value={saleLinkOf(plan, brand)} className="font-mono text-mono" data-testid="plan-sale-link" onFocus={(e) => e.target.select()} />
                  <Button size="icon" aria-label={t('agency.plans.copyLink')} onClick={() => copy(saleLinkOf(plan, brand), t('agency.plans.linkCopied'))}>
                    <Icon icon={Copy} size="sm" />
                  </Button>
                </div>
              </FieldRow>
            ) : null}
            {brand && brand.paymentAccountId === null ? (
              <p className="text-small text-text-muted">
                {t('agency.plans.saleLinkOff', { brand: brand.name })}{' '}
                <Link to="/agency/settings/$section" params={{ section: 'brands' }} className="text-accent hover:underline" data-testid="plan-connect-payments">
                  {t('agency.plans.connectPayments')}
                </Link>
              </p>
            ) : null}
          </Part>
          {plan ? (
            <Part
              title={t('agency.plans.part.coupons')}
              aside={
                <Button size="sm" onClick={() => onCoupon(plan)} data-testid="plan-coupon-open">
                  <Icon icon={Plus} size="sm" />
                  {t('agency.plans.addCoupon')}
                </Button>
              }
            >
              {plan.coupons.length === 0 ? null : (
                <ul className="flex flex-col gap-1.5" data-testid="plan-coupons">
                  {plan.coupons.map((c) => (
                    <li key={c.id} className="flex flex-wrap items-baseline gap-x-3 text-body text-text">
                      <Mono className="text-text">{c.code}</Mono>
                      <span className="text-text-muted">{couponText(c)}</span>
                    </li>
                  ))}
                </ul>
              )}
            </Part>
          ) : null}
          {takesAds ? <RunningAds ads={ads} named /> : null}
          {takesAds && !asked.unsaid && error?.fieldMessage('runningAds') ? <p className="text-small text-danger">{error.message}</p> : null}
        </div>
      )}
    </FormDialog>
  );
}

export function CouponDialog({ plan, onClose }: { plan: ClientPlan | null; onClose: () => void }) {
  const { t } = useApp();
  const api = useApi();
  const toast = useToast();
  const [code, setCode] = useState('');
  const [kind, setKind] = useState<'percent' | 'amount'>('percent');
  const [percent, setPercent] = useState('20');
  const [amount, setAmount] = useState<number | null>(null);
  const [months, setMonths] = useState('');
  const currency = plan?.price.currency ?? 'USD';
  const percentOff = whole(percent);
  const monthCount = months.trim() === '' ? null : whole(months);
  const ready = code.trim() !== '' && (kind === 'percent' ? percentOff !== undefined : amount !== null) && monthCount !== undefined;
  return (
    <FormDialog
      open={plan !== null}
      onClose={onClose}
      testId="coupon-dialog"
      title={t('agency.plans.coupon', { name: plan?.name ?? '' })}
      submit={t('agency.plans.couponSubmit')}
      disabled={!ready}
      fields={['code', 'percentOff', 'amountOff', 'months']}
      onSubmit={async () => {
        if (!plan) return null;
        try {
          await api.change('client-plans.coupons.create', {
            clientPlanId: plan.id,
            code: code.trim(),
            ...(kind === 'percent' ? { percentOff: percentOff ?? 0 } : { amountOff: { amountMicros: amount ?? 0, currency } }),
            ...(monthCount !== null && monthCount !== undefined ? { months: monthCount } : {}),
          });
          api.cache.invalidate('client-plans.list');
          toast({ message: t('agency.plans.couponDone', { code: code.trim() }) });
          setCode('');
          return null;
        } catch (caught) {
          return errorOf(caught);
        }
      }}
    >
      {(error) => (
        <>
          <FieldRow label={t('agency.plans.code')} htmlFor="coupon-code" error={error?.fieldMessage('code') ?? null}>
            <Input id="coupon-code" autoFocus value={code} onChange={(e) => setCode(e.target.value)} />
          </FieldRow>
          <div className="grid grid-cols-2 gap-3">
            <FieldRow label={t('agency.plans.offKind')} htmlFor="coupon-kind">
              <Select value={kind} onValueChange={(v) => setKind(v === 'amount' ? 'amount' : 'percent')}>
                <SelectTrigger id="coupon-kind">
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  <SelectItem value="percent">{t('agency.plans.offPercent')}</SelectItem>
                  <SelectItem value="amount">{t('agency.plans.offAmount')}</SelectItem>
                </SelectContent>
              </Select>
            </FieldRow>
            {kind === 'percent' ? (
              <FieldRow label={t('agency.plans.percentOff')} htmlFor="coupon-percent" error={error?.fieldMessage('percentOff') ?? null}>
                <Input id="coupon-percent" inputMode="numeric" value={percent} onChange={(e) => setPercent(e.target.value)} />
              </FieldRow>
            ) : (
              <FieldRow label={t('agency.plans.amountOff')} htmlFor="coupon-amount" error={error?.fieldMessage('amountOff') ?? null}>
                <MoneyInput id="coupon-amount" value={amount} onChange={setAmount} currency={currency} />
              </FieldRow>
            )}
          </div>
          <FieldRow label={t('agency.plans.months')} htmlFor="coupon-months" error={error?.fieldMessage('months') ?? (monthCount === undefined ? t('agency.plans.wholeNumber') : null)}>
            <Input id="coupon-months" inputMode="numeric" placeholder={t('agency.plans.forever')} value={months} onChange={(e) => setMonths(e.target.value)} />
          </FieldRow>
        </>
      )}
    </FormDialog>
  );
}
