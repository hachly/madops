// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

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
import { MoreHorizontal, Plus, Tag, X } from 'lucide-react';
import { useState } from 'react';
import { useOptionalApi, useToolQuery } from '../../api/api-context.tsx';
import type { ToolCallError } from '../../api/tools.ts';
import { useApp } from '../../app-context.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { MediaPicker } from '../../money/media-picker.tsx';
import { ReadState, useAct } from '../../money/common.tsx';
import { ModulePage } from '../../pages/module-page.tsx';
import { MoneyInput } from '../../shared/money-input.tsx';
import { BackToPart, MemberNameRows, StatusBadge, useItemNames } from '../common.tsx';
import { ContactsPicker } from '../contacts-picker.tsx';
import { ITEM_KINDS, OFFER_READS, type Entitlement, type ItemKind, type Offer, type OfferItem, type Plan } from '../types.ts';
import { DeleteOfferDialog } from './delete-offer.tsx';
import { usePlanPrice } from './offers-part.tsx';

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
  const navigate = useNavigate();
  const o = offer.data;
  const publish = (published: boolean) =>
    void act({
      tool: 'memberships.offers.publish',
      input: { id: offerId, published },
      done: (x) => t(published ? 'portal.offer.published' : 'portal.offer.unpublished', { name: x.name }),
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
                <Button variant="primary" onClick={() => publish(true)} data-testid="offer-publish">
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
              <DeleteOfferDialog offer={deleting ? o : null} onClose={() => setDeleting(false)} onDeleted={() => void navigate({ to: '/s/$subAccountId/memberships/$part', params: { subAccountId, part: 'offers' } })} />
            </>
          ) : null
        }
      />
      <div className="px-4 py-4 md:px-6 md:py-5">
        {error ? <Notice tone="danger" className="mb-4" title={t('portal.refused')} description={error.message} /> : null}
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
  return <>{file.error ? t('portal.item.gone') : (file.data?.name ?? '…')}</>;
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
              <span className="text-body-medium text-text">{p.name}</span>
              <span className="min-w-0 flex-1 text-body text-text-secondary">{price(p)}</span>
              {p.status === 'withdrawn' ? <Badge tone="neutral">{t('portal.plan.withdrawnBadge')}</Badge> : null}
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

function PlanDialog({ offer, plan, onClose }: { offer: Offer; plan: Plan | 'new' | null; onClose: () => void }) {
  const { t } = useApp();
  const act = useAct();
  const existing = plan !== null && plan !== 'new' ? plan : null;
  const [seen, setSeen] = useState<string | null>(null);
  const [name, setName] = useState('');
  const [micros, setMicros] = useState<number | null>(null);
  const [currency, setCurrency] = useState('USD');
  const [billing, setBilling] = useState<Interval>('month');
  const [trial, setTrial] = useState('0');
  const [error, setError] = useState<ToolCallError | null>(null);
  const stamp = plan === null ? null : existing ? existing.id : 'new';
  if (stamp !== seen) {
    setSeen(stamp);
    setName(existing?.name ?? '');
    setMicros(existing?.amount.amountMicros ?? null);
    setCurrency(existing?.amount.currency ?? offer.plans[0]?.amount.currency ?? 'USD');
    setBilling(existing ? ((existing.recurring?.interval ?? 'once') as Interval) : 'month');
    setTrial(String(existing?.trialDays ?? 0));
    setError(null);
  }
  const trialDays = Math.max(0, Number.parseInt(trial, 10) || 0);
  const save = async () => {
    if (micros === null) return;
    const amount = { amountMicros: micros, currency: currency.trim().toUpperCase() };
    const done = await act({
      tool: existing ? 'memberships.offers.plans.update' : 'memberships.offers.plans.create',
      input: existing
        ? { id: existing.id, ...(name.trim() ? { name: name.trim() } : {}), amount, trialDays }
        : { offerId: offer.id, ...(name.trim() ? { name: name.trim() } : {}), amount, recurring: billing === 'once' ? null : { interval: billing, every: 1 }, trialDays },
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
              <MoneyInput className="min-w-0 flex-1" value={micros} onChange={setMicros} currency={/^[A-Z]{3}$/.test(currency.toUpperCase()) ? currency.toUpperCase() : 'USD'} label={t('portal.plan.price')} />
              <Input className="w-20" aria-label={t('portal.plan.currency')} value={currency} maxLength={3} onChange={(e) => setCurrency(e.target.value.toUpperCase())} disabled={existing !== null} />
            </div>
          </FieldRow>
          <FieldRow label={t('portal.plan.billing')}>
            <Select value={billing} onValueChange={(v) => setBilling(v as Interval)} disabled={existing !== null}>
              <SelectTrigger className="w-full" aria-label={t('portal.plan.billing')} data-testid="plan-interval">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                {INTERVALS.map((i) => (
                  <SelectItem key={i} value={i}>
                    {t(`portal.plan.interval.${i}` as MessageKey)}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
          </FieldRow>
          <FieldRow label={t('portal.plan.trial')} htmlFor="plan-trial">
            <div className="flex items-center gap-2">
              <Input id="plan-trial" type="number" min={0} className="w-24" value={trial} onChange={(e) => setTrial(e.target.value)} data-testid="plan-trial" />
              <span className="text-body text-text-muted">{t('portal.plan.days')}</span>
            </div>
          </FieldRow>
          {existing ? <p className="text-small text-text-muted">{t('portal.plan.priceHint')}</p> : null}
          <div className="flex justify-end gap-2">
            <Button variant="ghost" onClick={onClose}>
              {t('records.cancel')}
            </Button>
            <Button variant="primary" type="submit" disabled={micros === null} data-testid="plan-save">
              {t('portal.save')}
            </Button>
          </div>
        </form>
      </DialogContent>
    </Dialog>
  );
}

const NONE = 'none';

function day(at: string | null): string {
  if (!at) return '';
  const d = new Date(at);
  const pad = (n: number) => String(n).padStart(2, '0');
  return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())}`;
}

const dayToIso = (value: string): string | null => (value ? new Date(`${value}T00:00:00`).toISOString() : null);

function DetailsCard({ offer }: { offer: Offer }) {
  const { t } = useApp();
  const act = useAct();
  const offers = useToolQuery('memberships.offers.list', {});
  const accounts = useToolQuery('payments.accounts.list', {});
  const [name, setName] = useState(offer.name);
  const [description, setDescription] = useState(offer.description);
  const [opensAt, setOpensAt] = useState(day(offer.opensAt));
  const [closesAt, setClosesAt] = useState(day(offer.closesAt));
  const [accessDays, setAccessDays] = useState(offer.accessDays === null ? '' : String(offer.accessDays));
  const [hidden, setHidden] = useState(offer.hidden);
  const [upsell, setUpsell] = useState(offer.upsellOfferId ?? NONE);
  const [account, setAccount] = useState(offer.paymentAccountId ?? NONE);
  const [error, setError] = useState<ToolCallError | null>(null);
  const days = accessDays.trim() === '' ? null : Number.parseInt(accessDays, 10);
  const input = {
    ...(name.trim() !== offer.name ? { name: name.trim() } : {}),
    ...(description.trim() !== offer.description ? { description: description.trim() } : {}),
    ...(opensAt !== day(offer.opensAt) ? { opensAt: dayToIso(opensAt) } : {}),
    ...(closesAt !== day(offer.closesAt) ? { closesAt: dayToIso(closesAt) } : {}),
    ...(days !== offer.accessDays && (days === null || Number.isInteger(days)) ? { accessDays: days } : {}),
    ...(hidden !== offer.hidden ? { hidden } : {}),
    ...((upsell === NONE ? null : upsell) !== offer.upsellOfferId ? { upsellOfferId: upsell === NONE ? null : upsell } : {}),
    ...((account === NONE ? null : account) !== offer.paymentAccountId ? { paymentAccountId: account === NONE ? null : account } : {}),
  };
  const dirty = Object.keys(input).length > 0;
  return (
    <Card title={t('portal.offer.details')} className="self-start" data-testid="offer-details">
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
          </label>
          <label className="flex flex-col gap-1 text-small text-text-muted" htmlFor="offer-closes">
            {t('portal.offer.closesAt')}
            <Input id="offer-closes" type="date" value={closesAt} onChange={(e) => setClosesAt(e.target.value)} />
          </label>
        </div>
        <label className="flex flex-col gap-1 text-small text-text-muted" htmlFor="offer-days">
          {t('portal.offer.accessDays')}
          <Input id="offer-days" type="number" min={1} value={accessDays} placeholder={t('portal.offer.accessForever')} onChange={(e) => setAccessDays(e.target.value)} />
        </label>
        <div className="flex items-center gap-2">
          <Checkbox id="offer-hidden" checked={hidden} onCheckedChange={(v) => setHidden(v === true)} />
          <Label htmlFor="offer-hidden">{t('portal.offer.hidden')}</Label>
        </div>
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
  const act = useAct();
  const holders = useToolQuery('memberships.entitlements.list', { offerId: offer.id });
  const [granting, setGranting] = useState(false);
  const revoke = (e: Entitlement) =>
    void act({ tool: 'memberships.entitlements.revoke', input: { offerId: offer.id, contactIds: [e.contactId] }, done: () => t('portal.offer.revoked'), refresh: OFFER_READS });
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
            {e.status === 'active' || e.status === 'scheduled' ? (
              <Button size="sm" variant="ghost" onClick={() => revoke(e)} data-testid="holder-revoke">
                {t('portal.offer.revoke')}
              </Button>
            ) : null}
          </li>
        )}</MemberNameRows>
      </ul>
      <GrantDialog open={granting} offer={offer} onClose={() => setGranting(false)} />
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
