// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { firstDateOf } from '@mados/shared/local-time';
import { Badge, Button, cn, EmptyState, Icon, Input, Menu, MenuContent, MenuItem, MenuTrigger, Mono, Notice, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Switch, Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from '@mados/ui';
import { Building2, ChartColumn, Copy, Layers, MoreHorizontal, Package, Pencil, Plus, Puzzle, Tag as TagIcon, Undo2 } from 'lucide-react';
import { useMemo, useState } from 'react';
import { today } from '../i18n/format.ts';
import { ZoneNote } from '../shared/date-input.tsx';
import { useApi, useToolQuery } from '../api/api-context.tsx';
import type { ToolInput, ToolOutput } from '../api/tools.generated.ts';
import { useApp } from '../app-context.tsx';
import type { MessageKey } from '../i18n/translator.ts';
import { ListBody, ListCard, SearchBox, Segments } from '../money/payments/list-parts.tsx';
import { ReadError, useSettingsChange } from '../settings/access.tsx';
import { SettingsCard, SettingsCardBody, SettingsToggle } from '../settings/section.tsx';
import { IfMay, mayShow, useMay } from '../shared/may.tsx';
import { plainOf } from '../shared/provider-text.tsx';
import { useToast } from '../shell/toasts.tsx';
import { Amount, AppLink, errorOf, Loaded, moneyText, SkeletonRows, sumByCurrency } from './parts.tsx';
import { Figure, ListFoot, PriceStepper, RebillAsk, SellingFrame, useRebillChange, useUnitPrice } from './selling-parts.tsx';
import { ProductHolders } from './resale-holders.tsx';
import { CouponDialog, featureCount, featuresOf, PLAN_FEATURES, PlanDialog, saleLinkOf, useCopy, type ClientPlan, type PlanBrand } from './selling-plan-editor.tsx';
import { KindPrices } from './usage-items.tsx';

type PlanView = 'all' | ClientPlan['interval'];
type AttentionItem = ToolOutput<'needs-attention.list'>['items'][number];
type RetryResult = { tone: 'success' | 'warning' | 'danger'; text: string };

const APPROVE = 'client-plans.signups.approve';
const SIGNUP_TOOLS = ['client-plans.signups.retry', APPROVE] as const;
type SignupItem = AttentionItem & { about: { kind: string; id: string } };

function StuckSignups() {
  const { t } = useApp();
  const api = useApi();
  const list = useToolQuery('needs-attention.list', {});
  const { may, probe } = useMay(SIGNUP_TOOLS);
  const mayRetry = may !== undefined && mayShow(may, 'client-plans.signups.retry');
  const mayApprove = may !== undefined && mayShow(may, APPROVE);
  const [busy, setBusy] = useState<string | null>(null);
  const [results, setResults] = useState<Record<string, RetryResult>>({});
  const items = (list.data?.items ?? []).filter((item): item is SignupItem => item.about?.kind === 'plan-signup');
  const waiting = items.filter((item) => item.fix.tool === APPROVE);
  const stuck = items.filter((item) => item.fix.tool !== APPROVE);
  const run = async (item: SignupItem, approve: boolean) => {
    const signupId = item.about.id;
    setBusy(signupId);
    try {
      if (approve) {
        const { data } = await api.change(APPROVE, { signupId });
        setResults((now) => ({ ...now, [signupId]: { tone: 'success', text: t('agency.plans.signupApproved', { name: data.name }) } }));
        api.cache.invalidate('clients.list');
      } else {
        const { data } = await api.change('client-plans.signups.retry', { signupId });
        setResults((now) => ({ ...now, [signupId]: data.queued ? { tone: 'success', text: t('agency.plans.signupRetryQueued') } : { tone: 'warning', text: t('agency.plans.signupRetryNotQueued') } }));
      }
    } catch (caught) {
      const error = errorOf(caught);
      setResults((now) => ({ ...now, [signupId]: { tone: 'danger', text: error.message } }));
    } finally {
      api.cache.invalidate('needs-attention.list');
      setBusy(null);
    }
  };
  const rows = (shown: readonly SignupItem[], approve: boolean) => (
    <ul className="flex flex-col divide-y divide-border">
      {shown.map((item) => {
        const result = results[item.about.id];
        const allowed = approve ? mayApprove : mayRetry;
        return (
          <li key={item.id} className="flex flex-wrap items-start gap-3 py-3" data-testid={approve ? 'plans-signup-waiting' : 'plans-signup-stuck'}>
            <div className="flex min-w-0 flex-1 basis-64 flex-col gap-0.5">
              <span className="text-body-medium text-text">{item.title}</span>
              {item.detail ? <span className="text-small text-text-muted">{item.detail}</span> : null}
              {result ? (
                <span className={cn('text-small', result.tone === 'success' ? 'text-success' : result.tone === 'warning' ? 'text-warning' : 'text-danger')} role="status" data-testid={approve ? 'plans-signup-approve-result' : 'plans-signup-retry-result'}>
                  {result.text}
                </span>
              ) : null}
            </div>
            {allowed ? (
              <Button size="sm" variant={approve ? 'primary' : 'secondary'} disabled={busy === item.about.id} onClick={() => void run(item, approve)} data-testid={approve ? 'plans-signup-approve' : 'plans-signup-retry'}>
                {approve ? t('agency.plans.signupApprove') : t('agency.plans.signupRetry')}
              </Button>
            ) : null}
          </li>
        );
      })}
    </ul>
  );
  return (
    <>
      {probe}
      {waiting.length === 0 ? null : (
        <SettingsCard title={t('agency.plans.signupsWaiting', { count: waiting.length })} description={t('agency.plans.signupsWaitingNote')} data-testid="plans-signups-waiting">
          {rows(waiting, true)}
        </SettingsCard>
      )}
      {stuck.length === 0 ? null : (
        <SettingsCard title={t('agency.plans.signupsStuck', { count: stuck.length })} description={t('agency.plans.signupsStuckNote')} data-testid="plans-signups-stuck">
          {rows(stuck, false)}
        </SettingsCard>
      )}
    </>
  );
}

function PlanClients({ planId }: { planId: string }) {
  const { format } = useApp();
  const on = useToolQuery('clients.list', { clientPlanId: planId, limit: 1 });
  return <Mono>{on.data ? format.number(on.data.count) : '—'}</Mono>;
}

function usePlanPayments(brands: readonly PlanBrand[] | undefined): 'ready' | 'connect' | 'choose' | null {
  const accounts = useToolQuery('payments.accounts.list', {});
  if (!brands || !accounts.data) return null;
  const ready = accounts.data.accounts.filter((a) => a.subAccountId === null && a.canTakePayments).map((a) => a.id);
  if (brands.some((b) => b.paymentAccountId !== null && ready.includes(b.paymentAccountId))) return 'ready';
  return ready.length > 0 ? 'choose' : 'connect';
}

function PaymentsFirst({ state }: { state: 'connect' | 'choose' }) {
  const { t } = useApp();
  return (
    <Notice
      tone="warning"
      title={t(state === 'connect' ? 'agency.plans.connectTitle' : 'agency.plans.chooseTitle')}
      action={
        <Button asChild variant="primary" size="sm">
          <AppLink href={state === 'connect' ? '/agency/settings/payment-accounts' : '/agency/settings/brands'} data-testid="plans-payments-first">
            {t(state === 'connect' ? 'agency.plans.connectAction' : 'agency.plans.chooseAction')}
          </AppLink>
        </Button>
      }
      data-testid="plans-payments-needed"
    />
  );
}

function PlanEndAds() {
  const { t } = useApp();
  const { change } = useSettingsChange();
  const setting = useToolQuery('settings.get', { key: 'general.plan-end-ads' });
  const [saving, setSaving] = useState(false);
  if (!setting.data) return null;
  const update = async (enabled: boolean) => {
    setSaving(true);
    await change({ tool: 'settings.general.set', input: { key: 'general.plan-end-ads', value: enabled ? 'pause' : 'keep' }, refresh: ['settings.get'], manage: false, done: () => t(enabled ? 'agency.plans.endAdsOn' : 'agency.plans.endAdsOff') });
    setSaving(false);
  };
  return (
    <SettingsCard title={t('agency.plans.endTitle')}>
      <SettingsCardBody>
        <SettingsToggle
          htmlFor="plan-end-ads"
          label={t('agency.plans.endAds')}
          control={<Switch id="plan-end-ads" checked={setting.data.value === 'pause'} disabled={!setting.data.editable || saving} onCheckedChange={(enabled) => void update(enabled)} />}
        />
      </SettingsCardBody>
    </SettingsCard>
  );
}

export function ClientPlansPage() {
  const { t, format } = useApp();
  const copy = useCopy();
  const brands = useToolQuery('brands.list', {});
  const snapshots = useToolQuery('snapshots.list', {});
  const [brandFilter, setBrandFilter] = useState('all');
  const plans = useToolQuery('client-plans.list', brandFilter === 'all' ? {} : { brandId: brandFilter });
  const [view, setView] = useState<PlanView>('all');
  const [query, setQuery] = useState('');
  const [editing, setEditing] = useState<ClientPlan | 'new' | null>(null);
  const [coupon, setCoupon] = useState<ClientPlan | null>(null);
  const brandList: readonly PlanBrand[] = brands.data?.brands ?? [];
  const payments = usePlanPayments(brands.data?.brands);
  const blocked = payments === 'connect' || payments === 'choose';
  const many = brandList.length > 1;
  const brandOf = (id: string) => brandList.find((b) => b.id === id) ?? null;
  const snapshotName = (id: string | null) => (id === null ? null : (snapshots.data?.snapshots.find((s) => s.id === id)?.name ?? null));
  const match = query.toLowerCase();
  const shown = (all: readonly ClientPlan[]) =>
    all.filter((p) => (view === 'all' || p.interval === view) && (match === '' || p.name.toLowerCase().includes(match) || p.coupons.some((c) => c.code.toLowerCase().includes(match))));
  const filtered = view !== 'all' || query !== '' || brandFilter !== 'all';
  const segments = [
    { id: 'all' as const, label: t('agency.plans.all') },
    { id: 'month' as const, label: t('agency.plans.monthly') },
    { id: 'year' as const, label: t('agency.plans.yearly') },
  ];
  const editingPlan = editing === null || editing === 'new' ? null : (plans.data?.plans.find((p) => p.id === editing.id) ?? editing);
  const limits = (p: ClientPlan) => {
    const parts = [p.seats === null ? null : t('agency.plans.seatsText', { count: format.number(p.seats) }), p.limits.contacts === null ? null : t('agency.plans.contactsText', { count: format.number(p.limits.contacts) })].filter(
      (x): x is string => x !== null,
    );
    return parts.length === 0 ? t('agency.plans.noLimits') : parts.join(' · ');
  };
  const create = (
    <IfMay tool="client-plans.create">
      <Button variant="primary" onClick={() => setEditing('new')} disabled={!brands.data || blocked} data-testid="plan-create-open">
        <Icon icon={Plus} size="sm" />
        {t('agency.plans.create')}
      </Button>
    </IfMay>
  );
  return (
    <SellingFrame testId="agency-plans" title={t('agency.nav.plans')} actions={create}>
      {blocked ? <PaymentsFirst state={payments} /> : null}
      <StuckSignups />
      <ListCard
        label={t('agency.plans.filters')}
        toolbar={
          <>
            <Segments label={t('agency.plans.interval')} segments={segments} value={view} onChange={setView} testId="plans-view" />
            {many ? (
              <Select value={brandFilter} onValueChange={setBrandFilter}>
                <SelectTrigger className="w-48" aria-label={t('agency.clients.brand')} data-testid="plans-brand">
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  <SelectItem value="all">{t('agency.plans.allBrands')}</SelectItem>
                  {brandList.map((b) => (
                    <SelectItem key={b.id} value={b.id}>
                      {b.name}
                    </SelectItem>
                  ))}
                </SelectContent>
              </Select>
            ) : null}
            <SearchBox label={t('agency.plans.search')} onSearch={setQuery} testId="plans-search" />
          </>
        }
      >
        <ListBody
          query={plans}
          empty={(d) => shown(d.plans).length === 0}
          icon={Package}
          emptyTitle={filtered ? t('agency.plans.noMatch') : t('agency.plans.empty')}
          emptyAction={
            filtered || blocked ? undefined : (
              <IfMay tool="client-plans.create">
                <Button variant="primary" onClick={() => setEditing('new')} disabled={!brands.data} data-testid="plan-create-empty">
                  {t('agency.plans.create')}
                </Button>
              </IfMay>
            )
          }
          testId="plans"
        >
          {(d) => (
            <Table data-testid="plans-table">
              <TableHeader>
                <TableRow>
                  <TableHead>{t('agency.plans.plan')}</TableHead>
                  {many ? <TableHead>{t('agency.clients.brand')}</TableHead> : null}
                  <TableHead>{t('agency.plans.price')}</TableHead>
                  <TableHead>{t('agency.plans.trialColumn')}</TableHead>
                  <TableHead>{t('agency.plans.limits')}</TableHead>
                  <TableHead>{t('agency.plans.features')}</TableHead>
                  <TableHead>{t('agency.clients.snapshot')}</TableHead>
                  <TableHead className="text-end">{t('agency.plans.clients')}</TableHead>
                  <TableHead className="w-12">
                    <span className="sr-only">{t('agency.clients.actions')}</span>
                  </TableHead>
                </TableRow>
              </TableHeader>
              <TableBody>
                {shown(d.plans).map((p) => {
                  const brand = brandOf(p.brandId);
                  return (
                    <TableRow
                      key={p.id}
                      tabIndex={0}
                      className="cursor-pointer"
                      onClick={() => setEditing(p)}
                      onKeyDown={(e) => {
                        if (e.key === 'Enter') setEditing(p);
                      }}
                      data-testid={`plan-row-${p.name}`}
                    >
                      <TableCell>
                        <div className="flex min-w-0 flex-col gap-1">
                          <span className="text-body-medium text-text">{p.name}</span>
                          {p.coupons.length > 0 ? (
                            <span className="flex flex-wrap gap-1">
                              {p.coupons.map((c) => (
                                <Badge key={c.id} tone="accent">
                                  {c.code}
                                </Badge>
                              ))}
                            </span>
                          ) : null}
                        </div>
                      </TableCell>
                      {many ? <TableCell>{brand?.name ?? ''}</TableCell> : null}
                      <TableCell>
                        <div className="flex flex-col">
                          <span className="whitespace-nowrap">
                            <Amount value={p.price} className="text-text" />{' '}
                            <span className="text-text-muted">
                              / {t(`agency.plans.per.${p.interval}`)}
                              {p.perSeat ? ` ${t('agency.plans.perSeatText')}` : ''}
                            </span>
                          </span>
                          {p.setupFee ? <span className="text-small text-text-muted">{t('agency.plans.setupFeeText', { amount: format.micros(p.setupFee.amountMicros, p.setupFee.currency) })}</span> : null}
                        </div>
                      </TableCell>
                      <TableCell>{p.trialDays > 0 ? t('agency.plans.days', { count: p.trialDays }) : <span className="text-text-muted">{t('agency.plans.noTrial')}</span>}</TableCell>
                      <TableCell className="text-text-secondary">{limits(p)}</TableCell>
                      <TableCell>
                        <Mono>{t('agency.plans.featuresOn', { on: featureCount(featuresOf(p)), total: PLAN_FEATURES.length })}</Mono>
                      </TableCell>
                      <TableCell className={snapshotName(p.snapshotId) ? undefined : 'text-text-muted'}>{snapshotName(p.snapshotId) ?? t('agency.plans.noSnapshot')}</TableCell>
                      <TableCell className="text-end">
                        <PlanClients planId={p.id} />
                      </TableCell>
                      <TableCell onClick={(e) => e.stopPropagation()} onKeyDown={(e) => e.stopPropagation()}>
                        <Menu>
                          <MenuTrigger asChild>
                            <Button size="icon-sm" variant="ghost" aria-label={t('agency.plans.menu', { name: p.name })} data-testid={`plan-menu-${p.name}`}>
                              <Icon icon={MoreHorizontal} size="sm" />
                            </Button>
                          </MenuTrigger>
                          <MenuContent>
                            <MenuItem onSelect={() => setEditing(p)}>
                              <Icon icon={Pencil} size="sm" />
                              {t('wallet.edit')}
                            </MenuItem>
                            <MenuItem onSelect={() => setCoupon(p)}>
                              <Icon icon={TagIcon} size="sm" />
                              {t('agency.plans.addCoupon')}
                            </MenuItem>
                            {brand ? (
                              <MenuItem onSelect={() => copy(saleLinkOf(p, brand), t('agency.plans.linkCopied'))}>
                                <Icon icon={Copy} size="sm" />
                                {t('agency.plans.copyLink')}
                              </MenuItem>
                            ) : null}
                          </MenuContent>
                        </Menu>
                      </TableCell>
                    </TableRow>
                  );
                })}
              </TableBody>
            </Table>
          )}
        </ListBody>
      </ListCard>
      <PlanEndAds />
      {editing !== null && brands.data ? (
        <PlanDialog
          key={editing === 'new' ? 'new' : editing.id}
          open
          onClose={() => setEditing(null)}
          plan={editingPlan}
          brands={brands.data.brands}
          onCoupon={(p) => {
            setEditing(null);
            setCoupon(p);
          }}
        />
      ) : null}
      <CouponDialog plan={coupon} onClose={() => setCoupon(null)} />
    </SellingFrame>
  );
}

type ResaleProduct = ToolOutput<'reselling.products.list'>['products'][number];

const isApp = (p: ResaleProduct): boolean => p.key.startsWith('app:');

function ResaleCard({ product, brands }: { product: ResaleProduct; brands: readonly PlanBrand[] }) {
  const { t, format } = useApp();
  const { change } = useSettingsChange();
  const app = isApp(product);
  const [typed, setTyped] = useState<Readonly<Record<string, number | null>>>({});
  const [busy, setBusy] = useState(false);
  const rows = brands.map((brand) => {
    const read = product.prices.find((x) => x.brandId === brand.id) ?? null;
    const was = read?.price.amountMicros ?? null;
    const value = Object.hasOwn(typed, brand.id) ? (typed[brand.id] ?? null) : was;
    const currency = read?.price.currency ?? product.ourPrice?.currency ?? 'USD';
    const interval = read?.interval ?? 'month';
    const ourPrice = read?.ourPrice ?? product.ourPrice;
    const kept = value !== null && ourPrice && ourPrice.currency === currency ? value - ourPrice.amountMicros : null;
    return { brand, read, value, currency, interval, ourPrice, kept, changed: value !== null && value !== was };
  });
  const changed = rows.filter((r) => r.changed);
  const save = async () => {
    setBusy(true);
    for (const r of changed) {
      if (r.value === null) continue;
      const price = { amountMicros: r.value, currency: r.currency };
      await change({
        tool: 'reselling.price.set',
        input: { productKey: product.key, brandId: r.brand.id, price, ...(r.read ? { interval: r.read.interval } : {}) },
        done: () => t('agency.reselling.saved', { product: product.title, price: format.micros(price.amountMicros, price.currency) }),
        refresh: ['reselling.products.list'],
        manage: false,
      });
    }
    setBusy(false);
  };
  return (
    <section id={`resale-${product.key}`} className="flex min-w-0 scroll-mt-4 flex-col border-b border-border last:border-b-0" data-testid={`resale-card-${product.key}`}>
      <header className="flex flex-wrap items-center justify-between gap-x-4 gap-y-1 border-b border-border px-6 py-4">
        <div className="flex min-w-0 items-center gap-2">
          <Icon icon={app ? Puzzle : Package} size="sm" className="text-text-muted" />
          <h2 className="truncate text-heading text-text">{product.title}</h2>
        </div>
        <span className="text-small text-text-muted" data-testid={`resale-clients-${product.key}`}>
          {t('agency.reselling.heldBy', { count: format.number(product.clients ?? 0) })}
        </span>
      </header>
      <div className="flex flex-col gap-5 p-6">
        {rows.map((r) => {
          const per = t(`agency.plans.per.${r.interval}`);
          return (
            <div key={r.brand.id} className="flex flex-col gap-3" data-testid={`resale-row-${product.key}-${r.brand.name}`}>
              {brands.length > 1 ? <span className="text-body-medium text-text">{r.brand.name}</span> : null}
              <div className="grid items-end gap-4 md:grid-cols-3">
                <Figure label={t('agency.reselling.youPay')}>
                  {r.ourPrice ? (
                    <>
                      {format.micros(r.ourPrice.amountMicros, r.ourPrice.currency)} <span className="text-text-muted">/ {per}</span>
                    </>
                  ) : (
                    t('agency.reselling.nothingToUs')
                  )}
                </Figure>
                {app ? (
                  <Figure label={t('agency.reselling.clientsPay')}>
                    {r.read ? (
                      <>
                        {format.micros(r.read.price.amountMicros, r.read.price.currency)} <span className="text-text-muted">/ {per}</span>
                      </>
                    ) : (
                      '—'
                    )}
                  </Figure>
                ) : (
                  <div className="flex min-w-0 flex-col gap-2">
                    <span className="text-body-medium text-text">{t('agency.reselling.clientsPay')}</span>
                    <PriceStepper
                      value={r.value}
                      onChange={(next) => setTyped((all) => ({ ...all, [r.brand.id]: next }))}
                      currency={r.currency}
                      label={t('agency.reselling.priceFor', { product: product.title, brand: r.brand.name })}
                      lessLabel={t('agency.reselling.less', { product: product.title })}
                      moreLabel={t('agency.reselling.more', { product: product.title })}
                      testId={`resale-price-${product.key}`}
                    />
                  </div>
                )}
                <Figure label={t('agency.reselling.youKeep')} tone={r.kept === null ? 'plain' : r.kept < 0 ? 'bad' : 'good'} testId={`resale-profit-${product.key}`}>
                  {r.kept === null ? (
                    '—'
                  ) : (
                    <>
                      {format.micros(r.kept, r.currency)} <span className="text-text-muted">/ {per}</span>
                    </>
                  )}
                </Figure>
              </div>
              {!app && r.read === null ? <p className="text-small text-text-muted">{t('agency.reselling.notOffered', { brand: r.brand.name })}</p> : null}
            </div>
          );
        })}
      </div>
      <ProductHolders product={product} />
      <footer className="flex flex-wrap items-center justify-end gap-3 border-t border-border px-6 py-4">
        {app ? (
          <p className="me-auto text-small text-text-muted">{t('agency.reselling.appNote')}</p>
        ) : (
          <Button variant="primary" disabled={changed.length === 0 || busy} onClick={() => void save()} data-testid={`resale-save-${product.key}`}>
            {t('wallet.save')}
          </Button>
        )}
      </footer>
    </section>
  );
}

export function ResellingPage() {
  const { t } = useApp();
  const products = useToolQuery('reselling.products.list', {});
  const brands = useToolQuery('brands.list', {});
  const [current, setCurrent] = useState<string | null>(null);
  const brandList: readonly PlanBrand[] = brands.data?.brands ?? [];
  return (
    <SellingFrame testId="agency-reselling" title={t('agency.nav.reselling')}>
      <Loaded query={products}>
        {(data) =>
          data.products.length === 0 ? (
            <div>
              <EmptyState icon={Layers} title={t('agency.reselling.empty')} />
            </div>
          ) : (
            <div className="flex items-start gap-6">
              <nav aria-label={t('agency.reselling.products')} className="sticky top-4 hidden w-60 shrink-0 flex-col gap-0.5 lg:flex" data-testid="resale-products">
                {data.products.map((p) => {
                  const on = (current ?? data.products[0]?.key) === p.key;
                  return (
                    <a
                      key={p.key}
                      href={`#resale-${p.key}`}
                      aria-current={on ? 'true' : undefined}
                      onClick={(e) => {
                        e.preventDefault();
                        setCurrent(p.key);
                        document.getElementById(`resale-${p.key}`)?.scrollIntoView({ block: 'start' });
                      }}
                      className={cn(
                        'flex h-nav-item items-center truncate rounded-md px-3 text-body transition-colors',
                        on ? 'bg-surface text-body-medium text-text-accent shadow-xs' : 'text-text-secondary hover:bg-hover hover:text-text',
                      )}
                    >
                      {p.title}
                    </a>
                  );
                })}
              </nav>
              <div className="flex min-w-0 flex-1 flex-col gap-4" data-testid="reselling-table">
                {brands.data ? data.products.map((p) => <ResaleCard key={p.key} product={p} brands={brandList} />) : null}
              </div>
            </div>
          )
        }
      </Loaded>
      <p className="text-small text-text-muted">{t('agency.reselling.note')}</p>
    </SellingFrame>
  );
}

type RebillRowData = ToolOutput<'rebilling.list'>['rows'][number];
type RebillItem = RebillRowData['item'];
type MarginRow = ToolOutput<'rebilling.report'>['rows'][number];

const REBILL_ITEMS: readonly RebillItem[] = ['texts', 'calls', 'email', 'ai', 'numbers', 'registrations'];

const markupBpsOf = (text: string): number | null => {
  const bps = Math.round(Number(text.trim().replace(',', '.')) * 10_000);
  return text.trim() !== '' && Number.isFinite(bps) && bps >= 0 ? bps : null;
};

const markupText = (bps: number): string => String(bps / 10_000);

const PAGE = 25;

const REBILL_READS = ['rebilling.defaults.get', 'rebilling.list', 'rebilling.get', 'rebilling.report', 'wallet.get'] as const;

function RebillDefaults() {
  const { t } = useApp();
  const api = useApi();
  const toast = useToast();
  const unit = useUnitPrice();
  const brands = useToolQuery('brands.list', {});
  const [brandId, setBrandId] = useState('');
  const brand = brands.data?.brands.find((b) => b.id === brandId) ?? brands.data?.brands.find((b) => b.isDefault) ?? brands.data?.brands[0] ?? null;
  const defaults = useToolQuery('rebilling.defaults.get', brand ? { target: { brandId: brand.id } } : null);
  const [typed, setTyped] = useState<Partial<Record<RebillItem, string>>>({});
  const [stops, setStops] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const lines = (defaults.data?.lines ?? []).map((line) => {
    const held = line.rebill === true ? line.markupBps : null;
    const text = typed[line.item] ?? (held === null ? '' : markupText(held));
    const bps = markupBpsOf(text);
    return { ...line, text, bps, invalid: text.trim() !== '' && bps === null, changed: bps !== held };
  });
  const atCost = lines.some((l) => l.item === 'numbers' && l.bps !== null);
  const paidAt = (l: (typeof lines)[number]) => l.bps ?? (l.item === 'registrations' && l.rebill === null && atCost ? 10_000 : null);
  const changed = lines.filter((l) => l.changed);
  const save = async (agreed: boolean) => {
    if (!brand) return;
    const inputs = changed.map(({ item, bps }) => ({ target: { brandId: brand.id }, item, ...(bps === null ? { rebill: false } : { rebill: true, markupBps: bps }) }));
    setBusy(true);
    setStops(null);
    try {
      const said = agreed ? [] : await Promise.all(inputs.filter((i) => i.rebill).map(async (i) => (await api.call('rebilling.set.preview', i)).stops));
      const stopping = said.filter((s) => s !== null);
      if (stopping.length > 0) {
        setStops(stopping.join('\n'));
        return;
      }
      for (const input of inputs) await api.change('rebilling.set', input);
      setTyped({});
      toast({ message: t('agency.rebilling.defaultsSaved', { brand: brand.name }) });
    } catch (caught) {
      toast({ message: plainOf(errorOf(caught).message), tone: 'danger' });
    } finally {
      setBusy(false);
      api.cache.invalidate(...REBILL_READS);
    }
  };
  return (
    <SettingsCard
      title={t('agency.rebilling.defaults')}
      data-testid="rebilling-defaults"
      aside={
        (brands.data?.brands.length ?? 0) > 1 ? (
          <Select
            value={brand?.id ?? ''}
            onValueChange={(id) => {
              setBrandId(id);
              setTyped({});
            }}
          >
            <SelectTrigger aria-label={t('agency.clients.brand')} className="w-56">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              {(brands.data?.brands ?? []).map((b) => (
                <SelectItem key={b.id} value={b.id}>
                  {b.name}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        ) : null
      }
      footer={
        <Button variant="primary" onClick={() => void save(false)} disabled={busy || changed.length === 0 || lines.some((l) => l.invalid)} data-testid="rebill-defaults-save">
          {t('wallet.save')}
        </Button>
      }
    >
      <Loaded query={defaults} rows={5}>
        {() => (
          <Table>
            <TableHeader>
              <TableRow>
                <TableHead>{t('agency.rebilling.item')}</TableHead>
                <TableHead className="max-md:hidden">{t('agency.rebilling.youPay')}</TableHead>
                <TableHead>{t('agency.rebilling.markup')}</TableHead>
                <TableHead>{t('agency.rebilling.clientPays')}</TableHead>
              </TableRow>
            </TableHeader>
            <TableBody>
              {lines.map((l) => (
                <TableRow key={l.item} data-testid={`rebill-default-${l.item}`}>
                  <TableCell className="whitespace-normal text-body-medium text-text md:whitespace-nowrap">
                    {t(`agency.rebilling.items.${l.item}`)} <KindPrices item={l.item} markupBps={paidAt(l)} />
                  </TableCell>
                  <TableCell className="whitespace-nowrap max-md:hidden">
                    <Mono>{t(`agency.rebilling.per.${l.item}`, { price: unit(l.ourPrice) })}</Mono>
                  </TableCell>
                  <TableCell>
                    <Input
                      className="w-20 font-mono text-mono"
                      inputMode="decimal"
                      aria-label={t('agency.rebilling.markupFor', { item: t(`agency.rebilling.items.${l.item}`) })}
                      aria-invalid={l.invalid || undefined}
                      value={l.text}
                      onChange={(e) => setTyped((all) => ({ ...all, [l.item]: e.target.value }))}
                    />
                  </TableCell>
                  <TableCell>
                    {l.invalid ? (
                      <span role="alert" className="text-small text-danger">
                        {t('agency.rebilling.markupMin')}
                      </span>
                    ) : paidAt(l) === null ? (
                      <span className="text-text-muted">{t('agency.rebilling.nothing')}</span>
                    ) : (
                      <Mono className="text-text">{t(`agency.rebilling.per.${l.item}`, { price: unit({ ...l.ourPrice, amountMicros: Math.ceil((l.ourPrice.amountMicros * (paidAt(l) ?? 0)) / 10_000) }) })}</Mono>
                    )}
                  </TableCell>
                </TableRow>
              ))}
            </TableBody>
          </Table>
        )}
      </Loaded>
      <RebillAsk stops={stops} onYes={() => void save(true)} onClose={() => setStops(null)} />
    </SettingsCard>
  );
}

function SettingSource({ row, brand, plan }: { row: RebillRowData; brand: string; plan: string | null }) {
  const { t } = useApp();
  if (row.from === 'sub-account') return <Badge tone="accent">{t('agency.rebilling.source.own')}</Badge>;
  if (row.from === 'none') return <span className="text-text-muted">{t('agency.rebilling.source.none')}</span>;
  const follows = row.from === 'brand' ? t('agency.rebilling.source.brand', { brand }) : plan ? t('agency.rebilling.source.planNamed', { plan }) : t('agency.rebilling.source.plan');
  return <span className="text-text-secondary">{row.rebilled ? follows : t('agency.rebilling.source.notRebilled', { follows })}</span>;
}

function RebillRow({ row, brand, plan }: { row: RebillRowData; brand: string; plan: string | null }) {
  const { t, format } = useApp();
  const api = useApi();
  const unit = useUnitPrice();
  const { change, asking } = useRebillChange();
  const { item, name } = row;
  const own = row.from === 'sub-account';
  const ownBps = own && row.rebilled ? row.markupBps : null;
  const followedBps = !own && row.rebilled ? row.markupBps : null;
  const [typed, setTyped] = useState<string | null>(null);
  const [needsMarkup, setNeedsMarkup] = useState(false);
  const text = typed ?? (ownBps === null ? '' : markupText(ownBps));
  const bps = markupBpsOf(text);
  const invalid = text.trim() !== '' && bps === null;
  const itemName = t(`agency.rebilling.items.${item}`);
  const changed = bps !== null && bps !== ownBps;
  const target = { subAccountId: row.subAccountId };
  const settled = (result: { ok: boolean }) => {
    if (result.ok) setTyped(null);
  };
  const rebillAt = (markupBps: number) => {
    setNeedsMarkup(false);
    void change({
      tool: 'rebilling.set',
      input: { target, item, rebill: true, markupBps },
      done: () => t('agency.rebilling.clientOn', { item: itemName, name, markup: format.number(markupBps / 10_000) }),
      refresh: REBILL_READS,
      manage: false,
    }).then(settled);
  };
  const defaultInForce = async (): Promise<number | null> => {
    try {
      for (const level of [...(row.clientPlanId ? [{ clientPlanId: row.clientPlanId }] : []), { brandId: row.brandId }]) {
        const line = (await api.call('rebilling.defaults.get', { target: level })).lines.find((l) => l.item === item);
        if (line && line.rebill !== null) return line.rebill ? line.markupBps : null;
      }
    } catch {
    }
    return null;
  };
  const turn = async (rebill: boolean) => {
    if (!rebill) {
      setNeedsMarkup(false);
      void change({ tool: 'rebilling.set', input: { target, item, rebill }, done: () => t('agency.rebilling.clientOff', { item: itemName, name }), refresh: REBILL_READS, manage: false }).then(settled);
      return;
    }
    if (bps !== null) {
      rebillAt(bps);
      return;
    }
    const inForce = invalid ? null : own ? await defaultInForce() : followedBps;
    if (inForce === null) setNeedsMarkup(true);
    else rebillAt(inForce);
  };
  const followAgain = () => {
    setNeedsMarkup(false);
    void change({
      tool: 'rebilling.clear',
      input: { subAccountId: row.subAccountId, item },
      done: () => t('agency.rebilling.followed', { item: itemName, name }),
      refresh: REBILL_READS,
      manage: false,
    }).then(settled);
  };
  return (
    <TableRow data-testid={`rebill-row-${name}`}>
      <TableCell>
        <span className="text-body-medium text-text">{name}</span>
      </TableCell>
      <TableCell>
        <form
          className="flex items-center gap-1.5"
          onSubmit={(e) => {
            e.preventDefault();
            if (changed && bps !== null) rebillAt(bps);
          }}
        >
          <Input
            className="w-20 font-mono text-mono"
            inputMode="decimal"
            placeholder={followedBps === null ? '' : format.number(followedBps / 10_000)}
            aria-label={t('agency.rebilling.markupForClient', { item: itemName, name })}
            aria-invalid={invalid || needsMarkup || undefined}
            value={text}
            onChange={(e) => {
              setTyped(e.target.value);
              setNeedsMarkup(false);
            }}
            data-testid={`rebill-markup-${name}`}
          />
          <span className="text-text-muted">×</span>
          {changed ? (
            <Button size="sm" variant="primary" type="submit" data-testid={`rebill-markup-save-${name}`}>
              {t('wallet.save')}
            </Button>
          ) : needsMarkup ? (
            <span role="alert" className="text-small text-danger" data-testid={`rebill-markup-needed-${name}`}>
              {t('agency.rebilling.needMarkup')}
            </span>
          ) : null}
        </form>
      </TableCell>
      <TableCell>{row.price ? <Mono className="text-text">{t(`agency.rebilling.per.${item}`, { price: unit(row.price) })}</Mono> : <Mono className="text-text-muted">—</Mono>}</TableCell>
      <TableCell data-testid={`rebill-source-${name}`}>
        <SettingSource row={row} brand={brand} plan={plan} />
      </TableCell>
      <TableCell>
        <Switch checked={row.rebilled} aria-label={t('agency.rebilling.rebillForClient', { item: itemName, name })} onCheckedChange={(on) => void turn(on)} data-testid={`rebill-switch-${name}`} />
        {asking}
      </TableCell>
      <TableCell>
        {own ? (
          <Menu>
            <MenuTrigger asChild>
              <Button size="icon-sm" variant="ghost" aria-label={t('agency.rebilling.rowMenu', { name })} data-testid={`rebill-menu-${name}`}>
                <Icon icon={MoreHorizontal} size="sm" />
              </Button>
            </MenuTrigger>
            <MenuContent>
              <MenuItem onSelect={followAgain} data-testid={`rebill-follow-${name}`}>
                <Icon icon={Undo2} size="sm" />
                {t('agency.rebilling.followAgain')}
              </MenuItem>
            </MenuContent>
          </Menu>
        ) : null}
      </TableCell>
    </TableRow>
  );
}

type RebillListInput = ToolInput<'rebilling.list'>;

function RebillRows({ input, brandOf, planOf }: { input: RebillListInput; brandOf: (id: string) => string; planOf: (id: string | null) => string | null }) {
  const page = useToolQuery('rebilling.list', input);
  if (page.data) {
    return (
      <>
        {page.data.rows.map((r) => (
          <RebillRow key={r.subAccountId} row={r} brand={brandOf(r.brandId)} plan={planOf(r.clientPlanId)} />
        ))}
      </>
    );
  }
  return (
    <TableRow>
      <TableCell colSpan={6}>{page.error ? <ReadError error={page.error} onRetry={() => void page.refresh()} /> : <SkeletonRows rows={2} />}</TableCell>
    </TableRow>
  );
}

function ClientsRebilling() {
  const { t } = useApp();
  const brands = useToolQuery('brands.list', {});
  const plans = useToolQuery('client-plans.list', {});
  const [item, setItem] = useState<RebillItem>('texts');
  const [query, setQuery] = useState('');
  const first: RebillListInput = { item, limit: PAGE, ...(query ? { q: query } : {}) };
  const at = `${item}:${query}`;
  const [more, setMore] = useState<{ at: string; cursors: readonly string[] }>({ at, cursors: [] });
  const cursors = more.at === at ? more.cursors : [];
  const list = useToolQuery('rebilling.list', first);
  const lastCursor = cursors.at(-1);
  const last = useToolQuery('rebilling.list', lastCursor === undefined ? first : { ...first, cursor: lastCursor });
  const next = last.data?.cursor ?? null;
  const brandList = brands.data?.brands ?? [];
  const brandOf = (id: string) => brandList.find((b) => b.id === id)?.name ?? '';
  const planOf = (id: string | null) => (id === null ? null : (plans.data?.plans.find((p) => p.id === id)?.name ?? null));
  const segments = REBILL_ITEMS.map((i) => ({ id: i, label: t(`agency.rebilling.items.${i}`) }));
  return (
    <ListCard
      label={t('agency.rebilling.clientsLabel')}
      testId="rebilling-clients"
      toolbar={
        <>
          <Segments label={t('agency.rebilling.item')} segments={segments} value={item} onChange={setItem} testId="rebilling-item" />
          <SearchBox label={t('agency.rebilling.search')} onSearch={setQuery} testId="rebilling-search" />
        </>
      }
    >
      <ListBody
        query={list}
        empty={(d) => d.rows.length === 0}
        icon={Building2}
        emptyTitle={query ? t('agency.rebilling.noMatch') : t('agency.rebilling.noClients')}
        testId="rebilling-clients-list"
      >
        {() => (
          <>
            <Table data-testid="rebilling-table">
              <TableHeader>
                <TableRow>
                  <TableHead>{t('agency.rebilling.subAccount')}</TableHead>
                  <TableHead>{t('agency.rebilling.markup')}</TableHead>
                  <TableHead>{t('agency.rebilling.clientPays')}</TableHead>
                  <TableHead>{t('agency.rebilling.setting')}</TableHead>
                  <TableHead className="w-20">{t('agency.rebilling.rebill')}</TableHead>
                  <TableHead className="w-12">
                    <span className="sr-only">{t('agency.rebilling.actions')}</span>
                  </TableHead>
                </TableRow>
              </TableHeader>
              <TableBody>
                {[undefined, ...cursors].map((cursor) => (
                  <RebillRows key={`${at}:${cursor ?? ''}`} input={cursor === undefined ? first : { ...first, cursor }} brandOf={brandOf} planOf={planOf} />
                ))}
              </TableBody>
            </Table>
            {next !== null ? (
              <ListFoot>
                <Button size="sm" onClick={() => setMore({ at, cursors: [...cursors, next] })} data-testid="rebilling-more">
                  {t('agency.rebilling.showMore')}
                </Button>
              </ListFoot>
            ) : null}
          </>
        )}
      </ListBody>
    </ListCard>
  );
}

function MarginReport() {
  const { t, format } = useApp();
  const [from, setFrom] = useState<string>(() => firstDateOf(today('UTC'), 'month'));
  const [to, setTo] = useState<string>(() => today('UTC'));
  const report = useToolQuery('rebilling.report', { from, to, by: 'month' });
  const totals = useMemo(() => {
    const rows = report.data?.rows ?? [];
    const rebilled = rows.filter((r) => r.charged !== null);
    const sum = (of: readonly MarginRow[], pick: (r: MarginRow) => MarginRow['cost'] | null) => sumByCurrency(of.map(pick).filter((m): m is MarginRow['cost'] => m !== null));
    return {
      cost: sum(rebilled, (r) => r.cost),
      charged: sum(rebilled, (r) => r.charged),
      margin: rebilled.some((r) => r.margin === null) ? null : sum(rebilled, (r) => r.margin),
      notRebilled: sum(rows.filter((r) => r.charged === null), (r) => r.cost).filter((m) => m.amountMicros !== 0),
    };
  }, [report.data]);
  return (
    <ListCard
      label={t('agency.rebilling.margin')}
      testId="rebilling-margin"
      toolbar={
        <>
          <h2 className="text-heading text-text">{t('agency.rebilling.margin')}</h2>
          <label className="flex items-center gap-2 text-body text-text-secondary" htmlFor="margin-from">
            {t('agency.rebilling.from')}
            <Input id="margin-from" type="date" className="w-40" value={from} onChange={(e) => setFrom(e.target.value)} />
          </label>
          <label className="flex items-center gap-2 text-body text-text-secondary" htmlFor="margin-to">
            {t('agency.rebilling.to')}
            <Input id="margin-to" type="date" className="w-40" value={to} onChange={(e) => setTo(e.target.value)} />
          </label>
          <ZoneNote zone="UTC" />
          <span className="flex flex-wrap gap-x-4 gap-y-1 text-body text-text-secondary sm:ms-auto" data-testid="margin-totals">
            <span>
              {t('agency.rebilling.cost')} <Mono className="text-text">{moneyText(format, totals.cost)}</Mono>
            </span>
            <span>
              {t('agency.rebilling.charged')} <Mono className="text-text">{moneyText(format, totals.charged)}</Mono>
            </span>
            <span>
              {t('agency.rebilling.marginTotal')} <Mono className="text-text">{totals.margin ? moneyText(format, totals.margin) : '—'}</Mono>
            </span>
            {totals.notRebilled.length > 0 ? (
              <span>
                {t('agency.rebilling.notRebilled')} <Mono className="text-text">{moneyText(format, totals.notRebilled)}</Mono>
              </span>
            ) : null}
          </span>
        </>
      }
    >
      <ListBody query={report} empty={(d) => d.rows.length === 0} icon={ChartColumn} emptyTitle={t('agency.rebilling.noUsage')} testId="margin">
        {(data) => (
          <Table data-testid="margin-table">
            <TableHeader>
              <TableRow>
                <TableHead>{t('agency.rebilling.subAccount')}</TableHead>
                <TableHead>{t('agency.rebilling.period')}</TableHead>
                <TableHead>{t('agency.rebilling.item')}</TableHead>
                <TableHead className="text-end">{t('wallet.usage.units')}</TableHead>
                <TableHead className="text-end">{t('agency.rebilling.cost')}</TableHead>
                <TableHead className="text-end">{t('agency.rebilling.charged')}</TableHead>
                <TableHead className="text-end">{t('agency.rebilling.marginTotal')}</TableHead>
              </TableRow>
            </TableHeader>
            <TableBody>
              {data.rows.map((r) => (
                <TableRow key={`${r.subAccountId}-${r.period}-${r.kind}-${r.charged === null}`}>
                  <TableCell>{r.name}</TableCell>
                  <TableCell>
                    <Mono>{r.period}</Mono>
                  </TableCell>
                  <TableCell>{t(`agency.rebilling.items.${r.kind}` as MessageKey)}</TableCell>
                  <TableCell className="text-end">
                    <Mono>{format.number(r.units)}</Mono>
                  </TableCell>
                  <TableCell className="text-end">
                    <Amount value={r.cost} />
                  </TableCell>
                  <TableCell className="text-end">
                    <Amount value={r.charged} />
                  </TableCell>
                  <TableCell className="text-end">
                    <Amount value={r.margin} />
                  </TableCell>
                </TableRow>
              ))}
            </TableBody>
          </Table>
        )}
      </ListBody>
    </ListCard>
  );
}

export function RebillingPage() {
  const { t } = useApp();
  return (
    <SellingFrame testId="agency-rebilling" title={t('agency.nav.rebilling')}>
      <RebillDefaults />
      <ClientsRebilling />
      <MarginReport />
    </SellingFrame>
  );
}
