// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { ZoneNote } from '../../shared/date-input.tsx';
import { dayEnd, dayStart } from '../../i18n/format.ts';
import {
  Badge,
  Button,
  Card,
  Checkbox,
  Dialog,
  DialogContent,
  FieldRow,
  Icon,
  Input,
  Label,
  Menu,
  MenuContent,
  MenuItem,
  MenuTrigger,
  Notice,
  PageHeader,
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
  Textarea,
} from '@mados/ui';
import { useNavigate, useParams } from '@tanstack/react-router';
import { dateOf } from '@mados/shared/local-time';
import { Link2, MoreHorizontal, Plus, Tag, X } from 'lucide-react';
import { useState } from 'react';
import { useApi, useOptionalApi, useToolQuery } from '../../api/api-context.tsx';
import { useOwnCurrency } from '../../api/boot.ts';
import type { ToolCallError } from '../../api/tools.ts';
import { useApp } from '../../app-context.tsx';
import { useLeaveGuard } from '../../shared/leave-guard.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { MediaPicker } from '../../money/media-picker.tsx';
import { errorOf, ReadState, useAct, useMoney } from '../../money/common.tsx';
import { useCopyLink } from '../../money/payments/links-list.tsx';
import { useCalendars, type CalendarItem } from '../../shared/calendar-picker.tsx';
import { useVisitWords, type PlanVisits } from '../../shared/visits.tsx';
import { ModulePage } from '../../pages/module-page.tsx';
import { useBusinessZone } from '../../shared/business-zone.ts';
import { MoneyInput } from '../../shared/money-input.tsx';
import { BackToPart, MemberNameRows, StatusBadge, useHeldBy, useItemNames, usePlanPrice } from '../common.tsx';
import { useToast } from '../../shell/toasts.tsx';
import { ContactsPicker } from '../contacts-picker.tsx';
import { RevokeDialog } from '../members/members-part.tsx';
import { ITEM_KINDS, OFFER_READS, type Entitlement, type ItemKind, type Offer, type OfferItem, type Plan } from '../types.ts';
import { DeleteOfferDialog } from './delete-offer.tsx';
import { paidForNothing, PublishOfferDialog } from './publish-offer.tsx';
import { PortalLine, usePortalClosed } from './portal-line.tsx';
import { checkoutLink } from '../../shared/checkout-link.ts';

export function OfferScreen() {
  const { subAccountId, offerId } = useParams({ strict: false });
  const api = useOptionalApi();
  if (!api || !subAccountId || !offerId) return <ModulePage module="memberships" />;
  return <OfferPage key={offerId} subAccountId={subAccountId} offerId={offerId} />;
}

function OfferPage({ subAccountId, offerId }: { subAccountId: string; offerId: string }) {
  const { t } = useApp();
  const act = useAct();
  const offer = useToolQuery('memberships.offers.get', { id: offerId });
  const [error, setError] = useState<ToolCallError | null>(null);
  const [deleting, setDeleting] = useState(false);
  const [empty, setEmpty] = useState(false);
  const portalClosed = usePortalClosed();
  const navigate = useNavigate();
  const o = offer.data;
  const publish = (published: boolean) =>
    void act({
      tool: 'memberships.offers.publish',
      input: { id: offerId, published },
      done: (x) => t(!published ? 'portal.offer.unpublished' : portalClosed && x.paid ? 'portal.offer.publishedWithPortal' : 'portal.offer.published', { name: x.name }),
      refresh: OFFER_READS,
      onError: (e) => {
        setError(e);
        return true;
      },
    }).then((done) => {
      if (done) setError(null);
    });
  return (
    <div className="flex min-h-full flex-col" data-testid="offer-page">
      <div className="px-4 pt-3 md:px-6">
        <BackToPart subAccountId={subAccountId} part="offers" />
      </div>
      <PageHeader
        title={o?.name ?? t('portal.part.offers')}
        actions={
          o ? (
            <>
              <StatusBadge status={o.status} />
              {o.status === 'draft' ? (
                <Button variant="primary" onClick={() => (paidForNothing(o) ? setEmpty(true) : publish(true))} data-testid="offer-publish">
                  {t('portal.publish')}
                </Button>
              ) : (
                <Button onClick={() => publish(false)} data-testid="offer-unpublish">
                  {t('portal.unpublish')}
                </Button>
              )}
              <Button variant="ghost" onClick={() => setDeleting(true)} data-testid="offer-delete">
                {t('portal.delete')}
              </Button>
              <PublishOfferDialog offer={empty ? o : null} onClose={() => setEmpty(false)} onPublish={() => publish(true)} />
              <DeleteOfferDialog offer={deleting ? o : null} onClose={() => setDeleting(false)} onDeleted={() => void navigate({ to: '/s/$subAccountId/memberships/$part', params: { subAccountId, part: 'offers' }, ignoreBlocker: true })} />
            </>
          ) : null
        }
      />
      <div className="px-4 py-4 md:px-6 md:py-5">
        {error ? <Notice tone="danger" className="mb-4" title={t('portal.refused')} description={error.message} /> : null}
        {o ? <PortalLine offer={o} /> : null}
        <ReadState query={offer} empty={() => false} icon={Tag} emptyTitle="" testId="offer">
          {(d) => (
            <div className="grid grid-cols-1 gap-4 lg:grid-cols-3">
              <div className="flex min-w-0 flex-col gap-4 lg:col-span-2">
                <ItemsCard offer={d} />
                <PlansCard offer={d} />
                <HoldersCard offer={d} />
              </div>
              <DetailsCard key={d.version} offer={d} />
            </div>
          )}
        </ReadState>
      </div>
    </div>
  );
}

function ItemsCard({ offer }: { offer: Offer }) {
  const { t } = useApp();
  const act = useAct();
  const { name } = useItemNames();
  const [adding, setAdding] = useState(false);
  const remove = (item: OfferItem) =>
    void act({ tool: 'memberships.offers.update', input: { id: offer.id, removeItems: [item] }, done: () => t('portal.offer.itemRemoved', { name: name(item) }), refresh: OFFER_READS });
  return (
    <Card
      title={t('portal.offer.opens')}
      data-testid="offer-items"
      actions={
        <Button size="sm" onClick={() => setAdding(true)} data-testid="offer-item-add">
          <Icon icon={Plus} size="sm" />
          {t('portal.offer.addItem')}
        </Button>
      }
    >
      {offer.items.length === 0 ? null : (
        <ul className="flex flex-col">
          {offer.items.map((item) => (
            <li key={`${item.kind}-${item.id}`} className="flex items-center gap-2 border-b border-border px-3 py-2 last:border-b-0" data-testid="offer-item">
              <Badge tone="neutral">{t(`portal.item.kind.${item.kind}` as MessageKey)}</Badge>
              <span className="min-w-0 flex-1 truncate text-body text-text">{item.kind === 'file' ? <FileName id={item.id} /> : name(item)}</span>
              <Button size="icon-sm" variant="ghost" aria-label={t('portal.offer.removeItem', { name: name(item) })} onClick={() => remove(item)}>
                <Icon icon={X} size="sm" />
              </Button>
            </li>
          ))}
        </ul>
      )}
      {offer.status === 'published' ? <p className="px-3 pb-3 text-small text-text-muted">{t('portal.offer.liveItemsHint')}</p> : null}
      <AddItemDialog open={adding} offer={offer} onClose={() => setAdding(false)} />
    </Card>
  );
}

function FileName({ id }: { id: string }) {
  const { t } = useApp();
  const file = useToolQuery('media.files.get', { id });
  return <>{file.error?.code === 'not_found' ? t('portal.item.gone') : (file.data?.name ?? '…')}</>;
}

function AddItemDialog({ open, offer, onClose }: { open: boolean; offer: Offer; onClose: () => void }) {
  const { t } = useApp();
  const act = useAct();
  const [kind, setKind] = useState<ItemKind>('course');
  const [id, setId] = useState('');
  const [picking, setPicking] = useState(false);
  const [error, setError] = useState<ToolCallError | null>(null);
  const courses = useToolQuery('memberships.courses.list', open ? {} : null);
  const communities = useToolQuery('memberships.communities.list', open ? {} : null);
  const pages = useToolQuery('memberships.pages.list', open ? {} : null);
  const events = useToolQuery('memberships.events.list', open ? {} : null);
  const has = (k: ItemKind, x: string) => offer.items.some((i) => i.kind === k && i.id === x);
  const choices: { id: string; name: string }[] =
    kind === 'course'
      ? (courses.data?.courses ?? []).map((c) => ({ id: c.id, name: c.name }))
      : kind === 'community'
        ? (communities.data?.communities ?? []).map((c) => ({ id: c.id, name: c.name }))
        : kind === 'channel'
          ? (communities.data?.communities ?? []).flatMap((c) => c.channels.map((ch) => ({ id: ch.id, name: `${c.name} / ${ch.name}` })))
          : kind === 'page'
            ? (pages.data?.pages ?? []).map((p) => ({ id: p.id, name: p.name }))
            : kind === 'event'
              ? (events.data?.events ?? []).map((e) => ({ id: e.id, name: e.name }))
              : [];
  const add = async (item: OfferItem) => {
    const done = await act({
      tool: 'memberships.offers.update',
      input: { id: offer.id, addItems: [item] },
      done: () => t('portal.offer.itemAdded'),
      refresh: OFFER_READS,
      onError: (e) => {
        setError(e);
        return true;
      },
    });
    if (done) {
      setId('');
      setError(null);
      onClose();
    }
  };
  return (
    <Dialog open={open} onOpenChange={(next) => (next ? null : onClose())}>
      <DialogContent title={t('portal.offer.addItem')} closeLabel={t('shell.close')} data-testid="offer-item-dialog">
        {error ? <Notice tone="danger" title={t('portal.refused')} description={error.message} /> : null}
        <FieldRow label={t('portal.offer.itemKind')}>
          <Select
            value={kind}
            onValueChange={(v) => {
              setKind(v as ItemKind);
              setId('');
            }}
          >
            <SelectTrigger className="w-full" aria-label={t('portal.offer.itemKind')} data-testid="offer-item-kind">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              {ITEM_KINDS.map((k) => (
                <SelectItem key={k} value={k}>
                  {t(`portal.item.kind.${k}` as MessageKey)}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        </FieldRow>
        {kind === 'file' ? (
          <Button onClick={() => setPicking(true)} data-testid="offer-item-file">
            {t('portal.lesson.addFile')}
          </Button>
        ) : (
          <FieldRow label={t('portal.offer.item')}>
            <Select value={id} onValueChange={setId}>
              <SelectTrigger className="w-full" aria-label={t('portal.offer.item')} data-testid="offer-item-pick">
                <SelectValue placeholder={choices.length ? t('portal.offer.pickItem') : t('portal.offer.nothingToAdd')} />
              </SelectTrigger>
              <SelectContent>
                {choices.map((c) => (
                  <SelectItem key={c.id} value={c.id} disabled={has(kind, c.id)}>
                    {c.name}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
          </FieldRow>
        )}
        <div className="flex justify-end gap-2">
          <Button variant="ghost" onClick={onClose}>
            {t('records.cancel')}
          </Button>
          {kind !== 'file' ? (
            <Button variant="primary" disabled={!id} onClick={() => void add({ kind, id })} data-testid="offer-item-save">
              {t('portal.offer.addItem')}
            </Button>
          ) : null}
        </div>
        <MediaPicker open={picking} onOpenChange={setPicking} onPick={(files) => (files[0] ? void add({ kind: 'file', id: files[0].id }) : undefined)} />
      </DialogContent>
    </Dialog>
  );
}

const INTERVALS = ['once', 'week', 'month', 'year'] as const;
type Interval = (typeof INTERVALS)[number];

function PlansCard({ offer }: { offer: Offer }) {
  const { t } = useApp();
  const act = useAct();
  const price = usePlanPrice();
  const visitWords = useVisitWords();
  const api = useApi();
  const copy = useCopyLink();
  const toast = useToast();
  const [linking, setLinking] = useState(false);
  const copyLink = async (plan: Plan) => {
    setLinking(true);
    try {
      const url = await checkoutLink(api, offer.id, plan.id);
      if (url) copy(url, t('portal.plan.linkCopied', { name: plan.name }));
    } catch (caught) {
      toast({ message: errorOf(caught).message, tone: 'danger' });
    } finally {
      setLinking(false);
    }
  };
  const [editing, setEditing] = useState<Plan | 'new' | null>(null);
  const withdraw = (plan: Plan, remove: boolean) =>
    void act({
      tool: 'memberships.offers.plans.withdraw',
      input: { id: plan.id, ...(remove ? { delete: true } : {}) },
      done: (p) => t(remove ? 'portal.plan.deleted' : 'portal.plan.withdrawn', { name: p.name }),
      refresh: OFFER_READS,
    });
  return (
    <Card
      title={t('portal.offer.pricing')}
      data-testid="offer-plans"
      actions={
        <Button size="sm" onClick={() => setEditing('new')} data-testid="plan-add">
          <Icon icon={Plus} size="sm" />
          {t('portal.plan.add')}
        </Button>
      }
    >
      {offer.plans.length === 0 ? (
        <p className="p-3 text-body text-text-muted">{t('portal.offer.noPlans')}</p>
      ) : (
        <ul className="flex flex-col">
          {offer.plans.map((p) => (
            <li key={p.id} className="flex flex-wrap items-center gap-2 border-b border-border px-3 py-2 last:border-b-0" data-testid="plan-row">
              <span className="min-w-0 flex-1 text-body-medium text-text sm:flex-none">{p.name}</span>
              <span className="order-last basis-full text-body text-text-secondary sm:order-none sm:min-w-0 sm:flex-1 sm:basis-0">
                {price(p)}
                {p.visits ? ` · ${visitWords.granted(p.visits, p.recurring)}` : null}
              </span>
              {p.status === 'withdrawn' ? <Badge tone="neutral">{t('portal.plan.withdrawnBadge')}</Badge> : null}
              {offer.status === 'published' && p.status === 'on-sale' && p.priceId && p.amount.amountMicros > 0 ? (
                <Button size="sm" disabled={linking} onClick={() => void copyLink(p)} data-testid="plan-copy-link">
                  <Icon icon={Link2} size="sm" />
                  {t('portal.plan.copyLink')}
                </Button>
              ) : null}
              <Menu>
                <MenuTrigger asChild>
                  <Button size="icon-sm" variant="ghost" aria-label={t('portal.plan.actions', { name: p.name })}>
                    <Icon icon={MoreHorizontal} size="sm" />
                  </Button>
                </MenuTrigger>
                <MenuContent>
                  <MenuItem onSelect={() => setEditing(p)}>{t('portal.edit')}</MenuItem>
                  {p.status === 'on-sale' ? (
                    <MenuItem onSelect={() => withdraw(p, false)}>{t('portal.plan.withdraw')}</MenuItem>
                  ) : (
                    <MenuItem onSelect={() => void act({ tool: 'memberships.offers.plans.update', input: { id: p.id, onSale: true }, done: (x) => t('portal.plan.onSale', { name: x.name }), refresh: OFFER_READS })}>
                      {t('portal.plan.putOnSale')}
                    </MenuItem>
                  )}
                  <MenuItem onSelect={() => withdraw(p, true)}>{t('portal.delete')}</MenuItem>
                </MenuContent>
              </Menu>
            </li>
          ))}
        </ul>
      )}
      <PlanDialog offer={offer} plan={editing} onClose={() => setEditing(null)} />
    </Card>
  );
}

const PAYMENTS = 'payments';

function PlanDialog({ offer, plan, onClose }: { offer: Offer; plan: Plan | 'new' | null; onClose: () => void }) {
  const { t } = useApp();
  const act = useAct();
  const existing = plan !== null && plan !== 'new' ? plan : null;
  const [seen, setSeen] = useState<string | null>(null);
  const [name, setName] = useState('');
  const [micros, setMicros] = useState<number | null>(null);
  const own = useOwnCurrency() ?? '';
  const [picked, setCurrency] = useState<string | null>(null);
  const currency = picked ?? own;
  const [billing, setBilling] = useState<Interval | typeof PAYMENTS>('month');
  const [trial, setTrial] = useState('0');
  const [visits, setVisits] = useState<PlanVisits | null>(null);
  const [payments, setPayments] = useState('3');
  const money = useMoney();
  const [error, setError] = useState<ToolCallError | null>(null);
  const stamp = plan === null ? null : existing ? existing.id : 'new';
  if (stamp !== seen) {
    setSeen(stamp);
    setName(existing?.name ?? '');
    setMicros(existing?.amount.amountMicros ?? null);
    setCurrency(existing?.amount.currency ?? offer.plans[0]?.amount.currency ?? null);
    setBilling(existing ? (existing.recurring?.payments ? PAYMENTS : ((existing.recurring?.interval ?? 'once') as Interval)) : 'month');
    setPayments(String(existing?.recurring?.payments ?? 3));
    setTrial(String(existing?.trialDays ?? 0));
    setVisits(existing?.visits ?? null);
    setError(null);
  }
  const trialDays = visits || billing === 'once' || billing === PAYMENTS ? 0 : Math.max(0, Number.parseInt(trial, 10) || 0);
  const { calendars } = useCalendars(plan !== null);
  const priced = calendars.filter((c) => c.payment && !c.rental && ((c.product?.price ?? c.payment.price ?? c.payment.deposit)?.amountMicros ?? 0) > 0);
  const calendarIds = visits?.calendarIds.length || priced.some((c) => c.seats > 1) ? (visits?.calendarIds ?? []) : priced.map((c) => c.id);
  const grants = visits && { ...visits, calendarIds, validFor: billing === 'once' ? (visits.validFor ?? THREE_MONTHS) : null };
  const count = Number.parseInt(payments, 10);
  const recurring = billing === 'once' ? null : billing === PAYMENTS ? { interval: 'month' as const, every: 1, payments: count } : { interval: billing, every: 1 };
  const save = async () => {
    if (micros === null) return;
    const amount = { amountMicros: micros, currency: currency.trim().toUpperCase() };
    const done = await act({
      tool: existing ? 'memberships.offers.plans.update' : 'memberships.offers.plans.create',
      input: existing
        ? { id: existing.id, ...(name.trim() ? { name: name.trim() } : {}), amount, trialDays, ...(JSON.stringify(grants) === JSON.stringify(existing.visits) ? {} : { visits: grants }) }
        : { offerId: offer.id, ...(name.trim() ? { name: name.trim() } : {}), amount, recurring, trialDays, visits: grants },
      done: (p) => t(existing ? 'portal.plan.saved' : 'portal.plan.added', { name: p.name }),
      refresh: OFFER_READS,
      onError: (e) => {
        setError(e);
        return true;
      },
    });
    if (done) onClose();
  };
  return (
    <Dialog open={plan !== null} onOpenChange={(next) => (next ? null : onClose())}>
      <DialogContent title={existing ? t('portal.plan.edit', { name: existing.name }) : t('portal.plan.add')} closeLabel={t('shell.close')} data-testid="plan-dialog">
        <form
          className="flex flex-col gap-3"
          onSubmit={(e) => {
            e.preventDefault();
            void save();
          }}
        >
          {error ? <Notice tone="danger" title={t('portal.refused')} description={error.message} /> : null}
          <FieldRow label={t('portal.plan.name')} htmlFor="plan-name">
            <Input id="plan-name" value={name} onChange={(e) => setName(e.target.value)} placeholder={t('portal.plan.namePlaceholder')} data-testid="plan-name" />
          </FieldRow>
          <FieldRow label={t('portal.plan.price')}>
            <div className="flex gap-2">
              <MoneyInput className="min-w-0 flex-1" value={micros} onChange={setMicros} currency={/^[A-Z]{3}$/.test(currency.toUpperCase()) ? currency.toUpperCase() : own} label={t('portal.plan.price')} />
              <Input className="w-20" aria-label={t('portal.plan.currency')} value={currency} maxLength={3} onChange={(e) => setCurrency(e.target.value.toUpperCase())} disabled={existing !== null} />
            </div>
          </FieldRow>
          <FieldRow label={t('portal.plan.billing')}>
            <Select value={billing} onValueChange={(v) => setBilling(v as Interval | typeof PAYMENTS)} disabled={existing !== null}>
              <SelectTrigger className="w-full" aria-label={t('portal.plan.billing')} data-testid="plan-interval">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                {INTERVALS.map((i) => (
                  <SelectItem key={i} value={i}>
                    {t(`portal.plan.interval.${i}` as MessageKey)}
                  </SelectItem>
                ))}
                <SelectItem value={PAYMENTS}>{t('portal.plan.interval.payments')}</SelectItem>
              </SelectContent>
            </Select>
          </FieldRow>
          <PlanVisitsRows value={grants} priced={priced} once={billing === 'once'} onChange={setVisits} />
          {billing === PAYMENTS ? (
            <FieldRow label={t('portal.plan.payments')} htmlFor="plan-payments">
              <div className="flex flex-wrap items-center gap-2">
                <Input id="plan-payments" type="number" min={2} max={120} className="w-24" value={payments} onChange={(e) => setPayments(e.target.value)} disabled={existing !== null} data-testid="plan-payments" />
                {micros !== null && count >= 2 ? (
                  <span className="text-body text-text-muted" data-testid="plan-payments-total">
                    {t('money.checkout.paymentsTotal', { count, amount: money({ amountMicros: micros, currency }), total: money({ amountMicros: micros * count, currency }) })}
                  </span>
                ) : null}
              </div>
            </FieldRow>
          ) : null}
          {visits || billing === 'once' || billing === PAYMENTS ? null : (
            <FieldRow label={t('portal.plan.trial')} htmlFor="plan-trial">
              <div className="flex items-center gap-2">
                <Input id="plan-trial" type="number" min={0} className="w-24" value={trial} onChange={(e) => setTrial(e.target.value)} data-testid="plan-trial" />
                <span className="text-body text-text-muted">{t('portal.plan.days')}</span>
              </div>
            </FieldRow>
          )}
          {existing ? <p className="text-small text-text-muted">{t('portal.plan.priceHint')}</p> : null}
          <div className="flex justify-end gap-2">
            <Button variant="ghost" onClick={onClose}>
              {t('records.cancel')}
            </Button>
            <Button variant="primary" type="submit" disabled={micros === null || (billing === PAYMENTS && !(count >= 2 && count <= 120))} data-testid="plan-save">
              {t('portal.save')}
            </Button>
          </div>
        </form>
      </DialogContent>
    </Dialog>
  );
}

const THREE_MONTHS = { interval: 'month', every: 3 } as const;
const UNITS = ['day', 'week', 'month', 'year'] as const;

function PlanVisitsRows({ value, priced, once, onChange }: { value: PlanVisits | null; priced: readonly CalendarItem[]; once: boolean; onChange: (visits: PlanVisits | null) => void }) {
  const { t } = useApp();
  const classes = priced.filter((c) => c.seats > 1).map((c) => c.id);
  if (value === null && priced.length === 0) return null;
  const kind = value === null ? 'none' : value.count === null ? 'unlimited' : 'some';
  const used = value?.calendarIds.length ? value.calendarIds : classes;
  const use = (id: string, on: boolean) => {
    if (!value) return;
    const next = on ? [...used, id] : used.filter((x) => x !== id);
    if (next.length) onChange({ ...value, calendarIds: next.length === classes.length && classes.every((c) => next.includes(c)) ? [] : next });
  };
  const amount = (text: string) => Math.max(1, Number.parseInt(text, 10) || 1);
  return (
    <>
      <FieldRow label={t('portal.plan.visits')}>
        <div className="flex gap-2">
          <Select value={kind} onValueChange={(v) => onChange(v === 'none' ? null : { validFor: null, calendarIds: [], ...value, count: v === 'some' ? 10 : null })}>
            <SelectTrigger className="min-w-0 flex-1" aria-label={t('portal.plan.visits')} data-testid="plan-visits">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              {(['none', 'some', 'unlimited'] as const).map((k) => (
                <SelectItem key={k} value={k}>
                  {t(`portal.plan.visits.${k}`)}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
          {value && value.count !== null ? (
            <Input type="number" min={1} className="w-20" aria-label={t('portal.plan.visits.count')} value={value.count} onChange={(e) => onChange({ ...value, count: amount(e.target.value) })} data-testid="plan-visits-count" />
          ) : null}
        </div>
      </FieldRow>
      {value && once ? (
        <FieldRow label={t('portal.plan.visits.valid')}>
          <div className="flex gap-2">
            <Input
              type="number"
              min={1}
              className="w-20"
              aria-label={t('portal.plan.visits.valid')}
              value={value.validFor?.every ?? THREE_MONTHS.every}
              onChange={(e) => onChange({ ...value, validFor: { interval: value.validFor?.interval ?? THREE_MONTHS.interval, every: amount(e.target.value) } })}
              data-testid="plan-visits-every"
            />
            <Select value={value.validFor?.interval ?? THREE_MONTHS.interval} onValueChange={(v) => onChange({ ...value, validFor: { interval: v as (typeof UNITS)[number], every: value.validFor?.every ?? THREE_MONTHS.every } })}>
              <SelectTrigger className="min-w-0 flex-1" aria-label={t('portal.plan.visits.unit')} data-testid="plan-visits-interval">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                {UNITS.map((u) => (
                  <SelectItem key={u} value={u}>
                    {t(`portal.plan.visits.unit.${u}`)}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
          </div>
        </FieldRow>
      ) : null}
      {value && priced.length > (classes.length ? 1 : 0) ? (
        <FieldRow label={t('portal.plan.visits.calendars')}>
          <div className="flex flex-col gap-2" data-testid="plan-visits-calendars">
            {priced.map((c) => (
              <span key={c.id} className="flex items-center gap-2">
                <Checkbox id={`plan-visits-${c.id}`} checked={used.includes(c.id)} onCheckedChange={(on) => use(c.id, on === true)} />
                <Label htmlFor={`plan-visits-${c.id}`}>{c.name}</Label>
              </span>
            ))}
          </div>
        </FieldRow>
      ) : null}
    </>
  );
}

const NONE = 'none';

function DetailsCard({ offer }: { offer: Offer }) {
  const { t } = useApp();
  const { zone } = useBusinessZone();
  const day = (at: string | null) => (at ? dateOf(Date.parse(at), zone) : '');
  const act = useAct();
  const offers = useToolQuery('memberships.offers.list', {});
  const accounts = useToolQuery('payments.accounts.list', {});
  const [name, setName] = useState(offer.name);
  const [description, setDescription] = useState(offer.description);
  const [opensAt, setOpensAt] = useState<string>(day(offer.opensAt));
  const lastDay = offer.closesAt ? dateOf(Date.parse(offer.closesAt) - 1, zone) : '';
  const [closesAt, setClosesAt] = useState<string>(lastDay);
  const [accessDays, setAccessDays] = useState(offer.accessDays === null ? '' : String(offer.accessDays));
  const [hidden, setHidden] = useState(offer.hidden);
  const [once, setOnce] = useState(offer.oncePerPerson);
  const [upsell, setUpsell] = useState(offer.upsellOfferId ?? NONE);
  const [account, setAccount] = useState(offer.paymentAccountId ?? NONE);
  const [error, setError] = useState<ToolCallError | null>(null);
  const { paying } = useHeldBy(offer.id);
  const days = accessDays.trim() === '' ? null : Number.parseInt(accessDays, 10);
  const input = {
    ...(name.trim() !== offer.name ? { name: name.trim() } : {}),
    ...(description.trim() !== offer.description ? { description: description.trim() } : {}),
    ...(opensAt !== day(offer.opensAt) ? { opensAt: dayStart(opensAt, zone) } : {}),
    ...(closesAt !== lastDay ? { closesAt: dayEnd(closesAt, zone) } : {}),
    ...(days !== offer.accessDays && (days === null || Number.isInteger(days)) ? { accessDays: days } : {}),
    ...(hidden !== offer.hidden ? { hidden } : {}),
    ...(once !== offer.oncePerPerson ? { oncePerPerson: once } : {}),
    ...((upsell === NONE ? null : upsell) !== offer.upsellOfferId ? { upsellOfferId: upsell === NONE ? null : upsell } : {}),
    ...((account === NONE ? null : account) !== offer.paymentAccountId ? { paymentAccountId: account === NONE ? null : account } : {}),
  };
  const dirty = Object.keys(input).length > 0;
  const guard = useLeaveGuard(() => dirty);
  return (
    <Card title={t('portal.offer.details')} className="self-start" data-testid="offer-details">
      {guard.question}
      <form
        className="flex flex-col gap-3 p-3"
        onSubmit={(e) => {
          e.preventDefault();
          void act({
            tool: 'memberships.offers.update',
            input: { id: offer.id, ...input },
            done: (o) => t('portal.offer.saved', { name: o.name }),
            refresh: OFFER_READS,
            onError: (err) => {
              setError(err);
              return true;
            },
          });
        }}
      >
        {error ? <Notice tone="danger" title={t('portal.refused')} description={error.message} /> : null}
        <label className="flex flex-col gap-1 text-small text-text-muted" htmlFor="offer-name">
          {t('portal.offer.name')}
          <Input id="offer-name" value={name} onChange={(e) => setName(e.target.value)} data-testid="offer-name" />
        </label>
        <label className="flex flex-col gap-1 text-small text-text-muted" htmlFor="offer-description">
          {t('portal.course.descriptionLabel')}
          <Textarea id="offer-description" value={description} onChange={(e) => setDescription(e.target.value)} />
        </label>
        <div className="grid grid-cols-2 gap-2">
          <label className="flex flex-col gap-1 text-small text-text-muted" htmlFor="offer-opens">
            {t('portal.offer.opensAt')}
            <Input id="offer-opens" type="date" value={opensAt} onChange={(e) => setOpensAt(e.target.value)} />
            <ZoneNote zone={zone} at={dayStart(opensAt, zone)} />
          </label>
          <label className="flex flex-col gap-1 text-small text-text-muted" htmlFor="offer-closes">
            {t('portal.offer.closesAt')}
            <Input id="offer-closes" type="date" value={closesAt} onChange={(e) => setClosesAt(e.target.value)} />
            <ZoneNote zone={zone} at={dayEnd(closesAt, zone)} />
          </label>
        </div>
        {closesAt && closesAt !== lastDay && paying > 0 ? <Notice tone="info" title={t('portal.offer.deleteSubscriptions', { n: paying })} description={t('portal.offer.closesSubscriptionsHint')} data-testid="offer-closes-subscriptions" /> : null}
        <label className="flex flex-col gap-1 text-small text-text-muted" htmlFor="offer-days">
          {t('portal.offer.accessDays')}
          <Input id="offer-days" type="number" min={1} value={accessDays} placeholder={t('portal.offer.accessForever')} onChange={(e) => setAccessDays(e.target.value)} />
          {accessDays && offer.plans.some((p) => p.recurring) ? <span data-testid="offer-days-subscriptions">{t('portal.offer.accessDaysSubscriptions')}</span> : null}
        </label>
        <div className="flex items-center gap-2">
          <Checkbox id="offer-hidden" checked={hidden} onCheckedChange={(v) => setHidden(v === true)} />
          <Label htmlFor="offer-hidden">{t('portal.offer.hidden')}</Label>
        </div>
        {offer.paid ? (
          <div className="flex items-center gap-2">
            <Checkbox id="offer-once" checked={once} onCheckedChange={(v) => setOnce(v === true)} data-testid="offer-once" />
            <Label htmlFor="offer-once">{t('portal.offer.once')}</Label>
          </div>
        ) : null}
        <div className="flex flex-col gap-1 text-small text-text-muted">
          {t('portal.offer.upsell')}
          <Select value={upsell} onValueChange={setUpsell}>
            <SelectTrigger className="w-full" aria-label={t('portal.offer.upsell')}>
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              <SelectItem value={NONE}>{t('portal.offer.noUpsell')}</SelectItem>
              {(offers.data?.offers ?? [])
                .filter((x) => x.id !== offer.id && x.paid)
                .map((x) => (
                  <SelectItem key={x.id} value={x.id}>
                    {x.name}
                  </SelectItem>
                ))}
            </SelectContent>
          </Select>
        </div>
        {offer.paid ? (
          <div className="flex flex-col gap-1 text-small text-text-muted">
            {t('portal.offer.paymentAccount')}
            <Select value={account} onValueChange={setAccount}>
              <SelectTrigger className="w-full" aria-label={t('portal.offer.paymentAccount')}>
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                <SelectItem value={NONE}>{t('portal.offer.defaultAccount')}</SelectItem>
                {(accounts.data?.accounts ?? []).map((a) => (
                  <SelectItem key={a.id} value={a.id}>
                    {a.provider}
                    {a.isDefault ? ` · ${t('portal.offer.default')}` : ''}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
          </div>
        ) : null}
        <Button type="submit" variant="primary" className="self-end" disabled={!dirty || !name.trim()} data-testid="offer-save">
          {t('portal.save')}
        </Button>
      </form>
    </Card>
  );
}

const ENDED: readonly Entitlement['status'][] = ['expired', 'revoked', 'refunded', 'removed', 'deleted', 'cancelled'];

function HoldersCard({ offer }: { offer: Offer }) {
  const { t, format } = useApp();
  const holders = useToolQuery('memberships.entitlements.list', { offerId: offer.id });
  const [granting, setGranting] = useState(false);
  const [revoking, setRevoking] = useState<string | null>(null);
  return (
    <Card
      title={t('portal.offer.holders')}
      data-testid="offer-holders"
      actions={
        <Button size="sm" disabled={offer.status !== 'published'} onClick={() => setGranting(true)} data-testid="offer-grant">
          <Icon icon={Plus} size="sm" />
          {t('portal.offer.grant')}
        </Button>
      }
    >
      {offer.status !== 'published' ? <p className="px-3 pt-3 text-small text-text-muted">{t('portal.offer.grantDraftHint')}</p> : null}
      <ul className="flex flex-col">
        <MemberNameRows rows={holders.data?.entitlements ?? []}>{(e, name) => (
          <li key={e.id} className="flex flex-wrap items-center gap-2 border-b border-border px-3 py-2 last:border-b-0" data-testid="holder-row">
            <span className="min-w-0 flex-1 truncate text-body text-text">
              {name}
            </span>
            <span className="text-small text-text-muted">{t(`portal.source.${e.source}` as MessageKey)}</span>
            <span className="text-small text-text-muted">{format.date(new Date(e.startsAt))}</span>
            <Badge tone={e.status === 'active' ? 'success' : ENDED.includes(e.status) ? 'neutral' : 'accent'}>{t(`portal.entitlement.${e.status}` as MessageKey)}</Badge>
            {!ENDED.includes(e.status) ? (
              <Button size="sm" variant="ghost" onClick={() => setRevoking(e.contactId)} data-testid="holder-revoke">
                {t('portal.offer.revoke')}
              </Button>
            ) : null}
          </li>
        )}</MemberNameRows>
      </ul>
      <GrantDialog open={granting} offer={offer} onClose={() => setGranting(false)} />
      <RevokeDialog asked={revoking ? { contactId: revoking, offerId: offer.id } : null} offerName={offer.name} onClose={() => setRevoking(null)} />
    </Card>
  );
}

export function GrantDialog({ open, offer, onClose }: { open: boolean; offer: Offer; onClose: () => void }) {
  const { t } = useApp();
  const act = useAct();
  const [contactIds, setContactIds] = useState<string[]>([]);
  const [error, setError] = useState<ToolCallError | null>(null);
  const [message, setMessage] = useState<string | null>(null);
  const [seen, setSeen] = useState(false);
  if (open !== seen) {
    setSeen(open);
    if (open) {
      setContactIds([]);
      setError(null);
      setMessage(null);
    }
  }
  const save = async () => {
    const done = await act({
      tool: 'memberships.entitlements.grant',
      input: { offerId: offer.id, contactIds },
      done: () => t('portal.offer.granted', { name: offer.name }),
      refresh: OFFER_READS,
      onError: (e) => {
        setError(e);
        return true;
      },
    });
    if (done?.message) setMessage(done.message);
    else if (done) onClose();
  };
  return (
    <Dialog open={open} onOpenChange={(next) => (next ? null : onClose())}>
      <DialogContent title={t('portal.offer.grantTitle', { name: offer.name })} description={t('portal.offer.grantHint')} closeLabel={t('shell.close')} data-testid="grant-dialog">
        {error ? <Notice tone="danger" title={t('portal.refused')} description={error.message} /> : null}
        {message ? <Notice title={message} /> : null}
        <ContactsPicker value={contactIds} onChange={setContactIds} label={t('portal.contacts.add')} id="grant-contacts" />
        <div className="flex justify-end gap-2">
          <Button variant="ghost" onClick={onClose}>
            {message ? t('shell.close') : t('records.cancel')}
          </Button>
          <Button variant="primary" disabled={contactIds.length === 0} onClick={() => void save()} data-testid="grant-save">
            {t('portal.offer.grant')}
          </Button>
        </div>
      </DialogContent>
    </Dialog>
  );
}
