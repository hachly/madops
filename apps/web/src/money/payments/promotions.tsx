// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, Checkbox, Dialog, DialogContent, FieldRow, Icon, Input, Label, Mono, Notice, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Switch, Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from '@mados/ui';
import { Copy, Gift, TicketPercent, Wand2 } from 'lucide-react';
import { useState } from 'react';
import { useToolQuery } from '../../api/api-context.tsx';
import type { ToolCallError } from '../../api/tools.ts';
import { useApp } from '../../app-context.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { contactKind } from '../../records/kinds.ts';
import { useContactPage } from '../../shared/contact-page.ts';
import { MoneyInput } from '../../shared/money-input.tsx';
import { RecordPicker } from '../../shared/record-picker.tsx';
import { ContactLabel, useAct, useMoney } from '../common.tsx';
import { useSellingCurrency } from './commerce-data.ts';
import { usePrices } from './lines-editor.tsx';
import { useCopyLink } from './links-list.tsx';
import { DateRange, ListBody, ListCard, Pager, SearchBox, Segments, useListState } from './list-parts.tsx';
import { PAYMENT_READS, type Coupon, type GiftCard, type IssuedGiftCard } from './types.ts';
import { CreateFooter } from '../../shared/create-dialog.tsx';

export const dayStart = (day: string): string => new Date(`${day}T00:00:00`).toISOString();

export const wholeOf = (text: string): number | undefined => (/^\d+$/.test(text.trim()) ? Number(text.trim()) : undefined);

const COUPON_VIEWS = ['all', 'active', 'scheduled', 'expired'] as const;
type CouponView = (typeof COUPON_VIEWS)[number];

const couponState = (c: Coupon, now: number): Exclude<CouponView, 'all'> | 'off' =>
  c.endsAt !== null && Date.parse(c.endsAt) <= now ? 'expired' : c.startsAt !== null && Date.parse(c.startsAt) > now ? 'scheduled' : c.active ? 'active' : 'off';

const COUPON_TONE = { active: 'success', scheduled: 'accent', expired: 'neutral', off: 'neutral' } as const;

export function CouponsList({ creating, onNew, onClosed }: { creating: boolean; onNew: () => void; onClosed: () => void }) {
  const { t, format } = useApp();
  const act = useAct();
  const money = useMoney();
  const [view, setView] = useState<CouponView>('all');
  const state = useListState(view);
  const [now] = useState(() => Date.now());
  const [editing, setEditing] = useState<Coupon | null>(null);
  const list = useToolQuery('payments.coupons.list', { ...state.input, ...(view === 'all' ? {} : { status: view }) });
  const turn = (c: Coupon, active: boolean) =>
    void act({ tool: 'payments.coupons.update', input: { id: c.id, active }, done: () => t(active ? 'money.coupon.turnedOn' : 'money.coupon.turnedOff', { code: c.code }), refresh: PAYMENT_READS });
  const off = (c: Coupon) => (c.percentOffBps !== null ? t('money.coupon.percentValue', { value: format.number(c.percentOffBps / 100) }) : money(c.amountOff));
  const shown = (coupons: readonly Coupon[]) => coupons.filter((c) => view === 'all' || couponState(c, now) === view);
  const segments = COUPON_VIEWS.map((v) => ({ id: v, label: v === 'all' ? t('money.payments.all') : t(`money.coupon.state.${v}` as MessageKey) }));
  const filtered = view !== 'all' || state.narrowed;
  return (
    <>
      <ListCard
        label={t('money.payments.filters')}
        toolbar={
          <>
            <Segments label={t('money.payments.status')} segments={segments} value={view} onChange={setView} testId="coupons-view" />
            <DateRange value={state.range} onChange={state.setRange} testId="coupons-dates" />
            <SearchBox label={t('money.coupon.search')} onSearch={state.setQuery} testId="coupons-search" />
          </>
        }
      >
        <ListBody
          query={list}
          empty={(d) => shown(d.coupons).length === 0}
          icon={TicketPercent}
          emptyTitle={filtered ? t('money.payments.noMatch') : t('money.coupon.empty')}
          emptyAction={filtered ? undefined : <Button variant="primary" onClick={onNew}>{t('money.coupon.new')}</Button>}
          testId="coupons"
        >
          {(d) => (
            <Table data-testid="coupons-table">
              <TableHeader>
                <TableRow>
                  <TableHead {...state.sortOf('name')}>{t('money.coupon.name')}</TableHead>
                  <TableHead {...state.sortOf('code')}>{t('money.coupon.code')}</TableHead>
                  <TableHead>{t('money.coupon.off')}</TableHead>
                  <TableHead>{t('money.coupon.appliesTo')}</TableHead>
                  <TableHead {...state.sortOf('startsAt')}>{t('money.coupon.starts')}</TableHead>
                  <TableHead {...state.sortOf('endsAt')}>{t('money.coupon.ends')}</TableHead>
                  <TableHead className="text-end" {...state.sortOf('redemptions')}>
                    {t('money.coupon.uses')}
                  </TableHead>
                  <TableHead>{t('money.payments.status')}</TableHead>
                  <TableHead className="w-16">{t('money.coupon.active')}</TableHead>
                </TableRow>
              </TableHeader>
              <TableBody>
                {shown(d.coupons).map((c) => {
                  const state = couponState(c, now);
                  return (
                    <TableRow
                      key={c.id}
                      tabIndex={0}
                      className="cursor-pointer"
                      onClick={() => setEditing(c)}
                      onKeyDown={(e) => {
                        if (e.key === 'Enter' && e.target === e.currentTarget) {
                          e.preventDefault();
                          setEditing(c);
                        }
                      }}
                      data-testid={`coupon-row-${c.code}`}
                    >
                      <TableCell>{c.name ? <span className="text-body-medium text-text">{c.name}</span> : <span className="text-text-muted">—</span>}</TableCell>
                      <TableCell>
                        <Mono className="text-text">{c.code}</Mono>
                      </TableCell>
                      <TableCell>
                        <span className="flex flex-col">
                          <Mono className="text-text">{off(c)}</Mono>
                          <span className="text-small text-text-muted">{t(`money.coupon.duration.${c.duration}` as MessageKey, { cycles: c.cycles ?? 0 })}</span>
                        </span>
                      </TableCell>
                      <TableCell>{c.productIds.length === 0 ? t('money.coupon.allProducts') : t('money.coupon.someProducts', { count: c.productIds.length })}</TableCell>
                      <TableCell>{c.startsAt ? format.date(new Date(c.startsAt)) : '—'}</TableCell>
                      <TableCell>{c.endsAt ? format.date(new Date(c.endsAt)) : t('money.coupon.never')}</TableCell>
                      <TableCell className="text-end">
                        <Mono>{c.maxRedemptions === null ? format.number(c.redemptions) : t('money.coupon.usesOf', { used: format.number(c.redemptions), max: format.number(c.maxRedemptions) })}</Mono>
                      </TableCell>
                      <TableCell>
                        <Badge tone={COUPON_TONE[state]}>{t(`money.coupon.state.${state}` as MessageKey)}</Badge>
                      </TableCell>
                      <TableCell onClick={(e) => e.stopPropagation()} onKeyDown={(e) => e.stopPropagation()}>
                        <Switch checked={c.active} onCheckedChange={(v) => turn(c, v)} aria-label={t('money.coupon.activeFor', { code: c.code })} data-testid={`coupon-active-${c.code}`} />
                      </TableCell>
                    </TableRow>
                  );
                })}
              </TableBody>
            </Table>
          )}
        </ListBody>
        <Pager page={state.pages.page} nextCursor={list.data?.cursor} onNext={state.pages.next} onPrevious={state.pages.previous} testId="coupons-pager" />
      </ListCard>
      <CouponDialog open={creating || editing !== null} coupon={creating ? null : editing} onClose={() => (creating ? onClosed() : setEditing(null))} />
    </>
  );
}

type Off = 'percent' | 'amount';
const DURATIONS = ['once', 'repeating', 'forever'] as const;

export const bpsOf = (text: string): number | null => {
  const m = /^(\d{1,3})(?:[.,](\d{1,2}))?$/.exec(text.trim());
  if (!m) return null;
  const bps = Number(m[1]) * 100 + Number((m[2] ?? '').padEnd(2, '0'));
  return bps >= 1 && bps <= 10_000 ? bps : null;
};

export const dayEnd = (day: string): string => new Date(`${day}T23:59:59.999`).toISOString();

const localDay = (iso: string | null): string => {
  if (!iso) return '';
  const d = new Date(iso);
  return `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, '0')}-${String(d.getDate()).padStart(2, '0')}`;
};

export function generateCode(): string {
  const letters = 'ABCDEFGHJKMNPQRSTUVWXYZ23456789';
  const bytes = crypto.getRandomValues(new Uint8Array(8));
  return [...bytes].map((b) => letters[b % letters.length]).join('');
}

function CouponDialog({ open, coupon, onClose }: { open: boolean; coupon: Coupon | null; onClose: () => void }) {
  const { t, format } = useApp();
  const act = useAct();
  const money = useMoney();
  const currency = useSellingCurrency();
  const { products } = usePrices();
  const [seen, setSeen] = useState<string | null>(null);
  const [code, setCode] = useState('');
  const [name, setName] = useState('');
  const [kind, setKind] = useState<Off>('percent');
  const [percent, setPercent] = useState('');
  const [amount, setAmount] = useState<number | null>(null);
  const [duration, setDuration] = useState<(typeof DURATIONS)[number]>('once');
  const [cycles, setCycles] = useState('');
  const [startsOn, setStartsOn] = useState('');
  const [endsOn, setEndsOn] = useState('');
  const [max, setMax] = useState('');
  const [perCustomer, setPerCustomer] = useState('');
  const [some, setSome] = useState<string[] | null>(null);
  const [active, setActive] = useState(true);
  const [error, setError] = useState<ToolCallError | null>(null);
  const [busy, setBusy] = useState(false);
  const stamp = open ? (coupon?.id ?? 'new') : null;
  if (stamp !== seen) {
    setSeen(stamp);
    setCode(coupon?.code ?? '');
    setName(coupon?.name ?? '');
    setKind(coupon?.amountOff ? 'amount' : 'percent');
    setPercent(coupon?.percentOffBps ? String(coupon.percentOffBps / 100) : '');
    setAmount(coupon?.amountOff?.amountMicros ?? null);
    setDuration(coupon?.duration ?? 'once');
    setCycles(coupon?.cycles ? String(coupon.cycles) : '');
    setStartsOn(localDay(coupon?.startsAt ?? null));
    setEndsOn(localDay(coupon?.endsAt ?? null));
    setMax(coupon?.maxRedemptions ? String(coupon.maxRedemptions) : '');
    setPerCustomer(coupon?.perCustomer ? String(coupon.perCustomer) : '');
    setSome(coupon && coupon.productIds.length > 0 ? coupon.productIds : null);
    setActive(coupon?.active ?? true);
    setError(null);
  }
  const bps = bpsOf(percent);
  const percentWrong = kind === 'percent' && percent.trim() !== '' && bps === null;
  const used = coupon !== null && coupon.redemptions > 0;
  const offCurrency = coupon?.amountOff?.currency ?? currency;
  const termsReady = code.trim() !== '' && (kind === 'percent' ? bps !== null : amount !== null && amount > 0 && offCurrency !== null);
  const ready = used || termsReady;
  const terms = () => ({
    ...(kind === 'percent' ? { percentOffBps: bps ?? 0 } : { amountOff: { amountMicros: amount ?? 0, currency: offCurrency ?? '' } }),
    duration,
    ...(duration === 'repeating' && wholeOf(cycles) !== undefined ? { cycles: wholeOf(cycles) } : {}),
  });
  const onError = (caught: ToolCallError) => {
    setError(caught);
    return true;
  };
  const save = async () => {
    if (!ready) return;
    setBusy(true);
    setError(null);
    const done = coupon
      ? await act({
          tool: 'payments.coupons.update',
          input: {
            id: coupon.id,
            name: name.trim() || null,
            active,
            startsAt: startsOn ? dayStart(startsOn) : null,
            endsAt: endsOn ? dayEnd(endsOn) : null,
            maxRedemptions: wholeOf(max) ?? null,
            perCustomer: wholeOf(perCustomer) ?? null,
            ...(used ? {} : { code: code.trim(), ...terms(), ...(duration === 'repeating' ? {} : { cycles: null }), productIds: some ?? [] }),
          },
          done: (c) => t('money.coupon.saved', { code: c.code }),
          refresh: PAYMENT_READS,
          onError,
        })
      : await act({
          tool: 'payments.coupons.create',
          input: {
            code: code.trim(),
            ...(name.trim() ? { name: name.trim() } : {}),
            ...terms(),
            ...(startsOn ? { startsAt: dayStart(startsOn) } : {}),
            ...(endsOn ? { endsAt: dayEnd(endsOn) } : {}),
            ...(wholeOf(max) !== undefined ? { maxRedemptions: wholeOf(max) } : {}),
            ...(wholeOf(perCustomer) !== undefined ? { perCustomer: wholeOf(perCustomer) } : {}),
            ...(some !== null && some.length > 0 ? { productIds: some } : {}),
          },
          done: (c) => t('money.coupon.made', { code: c.code }),
          refresh: PAYMENT_READS,
          onError,
        });
    setBusy(false);
    if (done) onClose();
  };
  const field = (path: string) => error?.fieldMessage(path) ?? null;
  const fixed = used;
  return (
    <Dialog open={open} onOpenChange={(next) => (next ? null : onClose())}>
      <DialogContent title={coupon ? t('money.coupon.editTitle', { code: coupon.code }) : t('money.coupon.new')} {...(used ? { description: t('money.coupon.editDescriptionUsed', { count: format.number(coupon?.redemptions ?? 0) }) } : {})} closeLabel={t('shell.close')} className="sm:max-w-2xl" data-testid="coupon-dialog">
        <form
          className="flex flex-col gap-3"
          onSubmit={(e) => {
            e.preventDefault();
            void save();
          }}
        >
          {error && error.body.fields === undefined ? <Notice tone="danger" title={t('money.coupon.refused')} description={error.message} /> : null}
          <FieldRow label={t('money.coupon.name')} htmlFor="coupon-name" error={field('name')}>
            <Input id="coupon-name" value={name} maxLength={200} onChange={(e) => setName(e.target.value)} data-testid="coupon-name" />
          </FieldRow>
          {!fixed && kind === 'amount' && offCurrency === null ? <Notice tone="warning" title={t('money.productPage.noCurrency')} description={t('money.productPage.noCurrencyDescription')} /> : null}
          <FieldRow label={t('money.coupon.code')} htmlFor="coupon-code" error={field('code')}>
            <span className="flex gap-2">
              <Input id="coupon-code" autoFocus={!fixed} disabled={fixed} className="min-w-0 flex-1" value={code} onChange={(e) => setCode(e.target.value.toUpperCase())} data-testid="coupon-code" />
              {!fixed ? (
                <Button onClick={() => setCode(generateCode())} data-testid="coupon-generate">
                  <Icon icon={Wand2} size="sm" />
                  {t('money.coupon.generate')}
                </Button>
              ) : null}
            </span>
          </FieldRow>
          {coupon && used ? (
            <p className="text-body text-text-secondary" data-testid="coupon-terms">
              {t('money.coupon.terms', {
                off: coupon.percentOffBps !== null ? t('money.coupon.percentValue', { value: format.number(coupon.percentOffBps / 100) }) : money(coupon.amountOff),
                duration: t(`money.coupon.duration.${coupon.duration}` as MessageKey, { cycles: coupon.cycles ?? 0 }),
              })}
            </p>
          ) : (
            <>
              <div className="grid gap-3 sm:grid-cols-2">
                <FieldRow label={t('money.coupon.kind')} htmlFor="coupon-kind">
                  <Select value={kind} onValueChange={(v) => setKind(v as Off)}>
                    <SelectTrigger id="coupon-kind">
                      <SelectValue />
                    </SelectTrigger>
                    <SelectContent>
                      <SelectItem value="percent">{t('money.coupon.kind.percent')}</SelectItem>
                      <SelectItem value="amount">{t('money.coupon.kind.amount')}</SelectItem>
                    </SelectContent>
                  </Select>
                </FieldRow>
                {kind === 'percent' ? (
                  <FieldRow label={t('money.coupon.percent')} htmlFor="coupon-percent" error={percentWrong ? t('money.coupon.percentRange') : field('percentOffBps')}>
                    <Input id="coupon-percent" inputMode="decimal" value={percent} onChange={(e) => setPercent(e.target.value)} data-testid="coupon-percent" />
                  </FieldRow>
                ) : (
                  <FieldRow label={t('money.coupon.amount')} htmlFor="coupon-amount" error={field('amountOff')}>
                    {offCurrency ? <MoneyInput id="coupon-amount" value={amount} onChange={setAmount} currency={offCurrency} label={t('money.coupon.amount')} /> : <Input id="coupon-amount" disabled />}
                  </FieldRow>
                )}
              </div>
              <div className="grid gap-3 sm:grid-cols-2">
                <FieldRow label={t('money.coupon.durationLabel')} htmlFor="coupon-duration">
                  <Select value={duration} onValueChange={(v) => setDuration(v as (typeof DURATIONS)[number])}>
                    <SelectTrigger id="coupon-duration">
                      <SelectValue />
                    </SelectTrigger>
                    <SelectContent>
                      {DURATIONS.map((d) => (
                        <SelectItem key={d} value={d}>
                          {t(`money.coupon.durationPick.${d}` as MessageKey)}
                        </SelectItem>
                      ))}
                    </SelectContent>
                  </Select>
                </FieldRow>
                {duration === 'repeating' ? (
                  <FieldRow label={t('money.coupon.cycles')} htmlFor="coupon-cycles" error={field('cycles')}>
                    <Input id="coupon-cycles" inputMode="numeric" value={cycles} onChange={(e) => setCycles(e.target.value)} />
                  </FieldRow>
                ) : null}
              </div>
            </>
          )}
          <div className="grid gap-3 sm:grid-cols-2">
            <FieldRow label={t('money.coupon.startsOn')} htmlFor="coupon-starts">
              <Input id="coupon-starts" type="date" value={startsOn} onChange={(e) => setStartsOn(e.target.value)} data-testid="coupon-starts" />
            </FieldRow>
            <FieldRow label={t('money.coupon.endsOn')} htmlFor="coupon-ends" error={field('endsAt')}>
              <Input id="coupon-ends" type="date" value={endsOn} onChange={(e) => setEndsOn(e.target.value)} data-testid="coupon-ends" />
            </FieldRow>
            <FieldRow label={t('money.coupon.max')} htmlFor="coupon-max" error={field('maxRedemptions') ?? (used && wholeOf(max) !== undefined && (wholeOf(max) ?? 0) < (coupon?.redemptions ?? 0) ? t('money.coupon.maxBelowUses', { count: format.number(coupon?.redemptions ?? 0) }) : null)}>
              <Input id="coupon-max" inputMode="numeric" value={max} onChange={(e) => setMax(e.target.value)} data-testid="coupon-max" />
            </FieldRow>
            <FieldRow label={t('money.coupon.perCustomer')} htmlFor="coupon-per" error={field('perCustomer')}>
              <Input id="coupon-per" inputMode="numeric" value={perCustomer} onChange={(e) => setPerCustomer(e.target.value)} data-testid="coupon-per" />
            </FieldRow>
          </div>
          {coupon ? (
            <div className="flex items-center gap-2">
              <Switch id="coupon-on" checked={active} onCheckedChange={setActive} data-testid="coupon-on" />
              <Label htmlFor="coupon-on">{t('money.coupon.active')}</Label>
            </div>
          ) : null}
          {fixed ? null : (
            <fieldset className="flex flex-col gap-2">
              <legend className="pb-1 text-small text-text-muted">{t('money.coupon.appliesTo')}</legend>
              <div className="flex items-center gap-2">
                <Checkbox id="coupon-all" checked={some === null} onCheckedChange={(v) => setSome(v === true ? null : [])} />
                <Label htmlFor="coupon-all">{t('money.coupon.allProducts')}</Label>
              </div>
              {some !== null ? (
                <div className="flex max-h-40 flex-col gap-1 overflow-y-auto rounded-md border border-border p-2">
                  {products.length === 0 ? <span className="text-small text-text-muted">{t('money.product.empty')}</span> : null}
                  {products.map((p) => (
                    <div key={p.id} className="flex items-center gap-2">
                      <Checkbox id={`coupon-product-${p.id}`} checked={some.includes(p.id)} onCheckedChange={(v) => setSome(v === true ? [...some, p.id] : some.filter((x) => x !== p.id))} />
                      <Label htmlFor={`coupon-product-${p.id}`}>{p.name}</Label>
                    </div>
                  ))}
                </div>
              ) : null}
            </fieldset>
          )}
          <CreateFooter onCancel={onClose} action={coupon ? t('money.coupon.save') : t('money.coupon.create')} disabled={busy || !ready} testId="coupon-submit" />
        </form>
      </DialogContent>
    </Dialog>
  );
}

const GIFT_VIEWS = ['all', 'open', 'spent'] as const;
type GiftView = (typeof GIFT_VIEWS)[number];

export function GiftCardsList({ creating, onNew, onClosed }: { creating: boolean; onNew: () => void; onClosed: () => void }) {
  const { t } = useApp();
  const money = useMoney();
  const [redeeming, setRedeeming] = useState<GiftCard | null>(null);
  const [view, setView] = useState<GiftView>('all');
  const list = useToolQuery('payments.gift-cards.list', { limit: 200 });
  const shown = (list.data?.giftCards ?? []).filter((g) => view === 'all' || (g.balance.amountMicros > 0) === (view === 'open'));
  const recipients = useContactPage(shown.flatMap(g => g.contactId ? [g.contactId] : []));
  const segments = GIFT_VIEWS.map((v) => ({ id: v, label: v === 'all' ? t('money.payments.all') : t(`money.gift.view.${v}` as MessageKey) }));
  return (
    <>
      <ListCard label={t('money.payments.filters')} toolbar={<Segments label={t('money.payments.status')} segments={segments} value={view} onChange={setView} testId="gift-cards-view" />}>
        <ListBody
          query={list}
          empty={() => shown.length === 0}
          icon={Gift}
          emptyTitle={view !== 'all' ? t('money.payments.noMatch') : t('money.gift.empty')}
          emptyAction={view !== 'all' ? undefined : <Button variant="primary" onClick={onNew}>{t('money.gift.new')}</Button>}
          testId="gift-cards"
        >
          {() => (
            <Table data-testid="gift-cards-table">
              <TableHeader>
                <TableRow>
                  <TableHead>{t('money.gift.code')}</TableHead>
                  <TableHead>{t('money.gift.issuedTo')}</TableHead>
                  <TableHead className="text-end">{t('money.gift.initial')}</TableHead>
                  <TableHead className="text-end">{t('money.gift.balance')}</TableHead>
                  <TableHead className="w-28">
                    <span className="sr-only">{t('money.payments.actions')}</span>
                  </TableHead>
                </TableRow>
              </TableHeader>
              <TableBody>
                {shown.map((g) => (
                  <TableRow key={g.id} data-testid="gift-card-row">
                    <TableCell>
                      <Mono className="text-text">{t('money.gift.ending', { last4: g.last4 })}</Mono>
                    </TableCell>
                    <TableCell>
                      <ContactLabel id={g.contactId} row={g.contactId ? recipients.rows.get(g.contactId) : undefined} loading={recipients.loading} />
                    </TableCell>
                    <TableCell className="text-end">
                      <Mono>{money(g.initial)}</Mono>
                    </TableCell>
                    <TableCell className="text-end">
                      {g.balance.amountMicros === 0 ? <Badge tone="neutral">{t('money.gift.spent')}</Badge> : <Mono className="text-text">{money(g.balance)}</Mono>}
                    </TableCell>
                    <TableCell className="text-end">
                      {g.balance.amountMicros > 0 ? (
                        <Button size="sm" onClick={() => setRedeeming(g)} data-testid="gift-card-redeem">
                          {t('money.gift.redeem')}
                        </Button>
                      ) : null}
                    </TableCell>
                  </TableRow>
                ))}
              </TableBody>
            </Table>
          )}
        </ListBody>
      </ListCard>
      <GiftCardDialog open={creating} onClose={onClosed} />
      <RedeemDialog card={redeeming} onClose={() => setRedeeming(null)} />
    </>
  );
}

function GiftCardDialog({ open, onClose }: { open: boolean; onClose: () => void }) {
  const { t } = useApp();
  const act = useAct();
  const copy = useCopyLink();
  const currency = useSellingCurrency();
  const [amount, setAmount] = useState<number | null>(null);
  const [contactId, setContactId] = useState<string | null>(null);
  const [email, setEmail] = useState('');
  const [issued, setIssued] = useState<IssuedGiftCard | null>(null);
  const [error, setError] = useState<ToolCallError | null>(null);
  const [busy, setBusy] = useState(false);
  const close = () => {
    setAmount(null);
    setContactId(null);
    setEmail('');
    setIssued(null);
    setError(null);
    onClose();
  };
  const save = async () => {
    if (amount === null || amount <= 0) return;
    setBusy(true);
    const made = await act({
      tool: 'payments.gift-cards.issue',
      input: { amount: { amountMicros: amount ?? 0, currency: currency ?? '' }, ...(contactId ? { contactId } : {}), ...(email.trim() ? { email: email.trim() } : {}) },
      done: () => t('money.gift.made'),
      refresh: PAYMENT_READS,
      undoable: false,
      onError: (caught) => {
        setError(caught);
        return true;
      },
    });
    setBusy(false);
    if (made) setIssued(made);
  };
  return (
    <Dialog open={open} onOpenChange={(next) => (next ? null : close())}>
      <DialogContent title={issued ? t('money.gift.issuedTitle') : t('money.gift.new')} closeLabel={t('shell.close')} data-testid="gift-card-dialog">
        {issued ? (
          <div className="flex flex-col gap-3">
            <p className="text-body text-text-secondary">{t('money.gift.codeOnce')}</p>
            <div className="flex items-center gap-2 rounded-md border border-border p-3">
              <Mono className="min-w-0 flex-1 truncate" data-testid="gift-card-code">
                {issued.code}
              </Mono>
              <Button size="sm" onClick={() => copy(issued.code, t('money.gift.copied'))} data-testid="gift-card-copy">
                <Icon icon={Copy} size="sm" />
                {t('money.gift.copy')}
              </Button>
            </div>
            <div className="flex justify-end pt-2">
              <Button variant="primary" onClick={close} data-testid="gift-card-done">
                {t('money.gift.done')}
              </Button>
            </div>
          </div>
        ) : (
          <form
            className="flex flex-col gap-3"
            onSubmit={(e) => {
              e.preventDefault();
              void save();
            }}
          >
            {error ? <Notice tone="danger" title={t('money.gift.refused')} description={error.message} /> : null}
            <FieldRow label={t('money.gift.amount')} htmlFor="gift-amount">
              {currency ? <MoneyInput id="gift-amount" value={amount} onChange={setAmount} currency={currency} label={t('money.gift.amount')} /> : <Input id="gift-amount" disabled />}
            </FieldRow>
            <FieldRow label={t('money.gift.contact')} htmlFor="gift-contact">
              <RecordPicker id="gift-contact" kind={contactKind} value={contactId} onChange={(id) => setContactId(id)} label={t('money.gift.contact')} clearable />
            </FieldRow>
            <FieldRow label={t('money.gift.email')} htmlFor="gift-email">
              <Input id="gift-email" type="email" value={email} onChange={(e) => setEmail(e.target.value)} />
            </FieldRow>
            <CreateFooter onCancel={close} action={t('money.gift.issue')} disabled={busy || currency === null || amount === null || amount <= 0} testId="gift-card-submit" />
          </form>
        )}
      </DialogContent>
    </Dialog>
  );
}

function RedeemDialog({ card, onClose }: { card: GiftCard | null; onClose: () => void }) {
  const { t } = useApp();
  const act = useAct();
  const money = useMoney();
  const [code, setCode] = useState('');
  const [amount, setAmount] = useState<number | null>(null);
  const [error, setError] = useState<ToolCallError | null>(null);
  const close = () => {
    setCode('');
    setAmount(null);
    setError(null);
    onClose();
  };
  const save = async () => {
    if (!card || amount === null || amount <= 0) return;
    setError(null);
    const done = await act({
      tool: 'payments.gift-cards.redeem',
      input: { code: code.trim().toUpperCase(), amount: { amountMicros: amount ?? 0, currency: card.balance.currency } },
      done: (g) => t('money.gift.redeemed', { last4: card.last4, balance: money(g.balance) }),
      refresh: PAYMENT_READS,
      undoable: false,
      onError: (caught) => {
        setError(caught);
        return true;
      },
    });
    if (done) close();
  };
  const typed = code.trim().toUpperCase();
  const mismatch = typed.length >= 4 && card !== null && !typed.endsWith(card.last4);
  return (
    <Dialog open={card !== null} onOpenChange={(next) => (next ? null : close())}>
      <DialogContent title={t('money.gift.redeemTitle', { last4: card?.last4 ?? '' })} closeLabel={t('shell.close')} data-testid="redeem-dialog">
        <form
          className="flex flex-col gap-3"
          onSubmit={(e) => {
            e.preventDefault();
            void save();
          }}
        >
          <p className="text-body text-text-secondary">{t('money.gift.left', { balance: money(card?.balance) })}</p>
          {error && !error.fieldMessage('amount') ? <Notice tone="danger" title={t('money.gift.redeemRefused')} description={error.message} /> : null}
          <FieldRow label={t('money.gift.code')} htmlFor="redeem-code" error={mismatch ? t('money.gift.otherCard', { last4: card?.last4 ?? '' }) : null}>
            <Input id="redeem-code" autoFocus autoComplete="off" value={code} onChange={(e) => setCode(e.target.value)} data-testid="redeem-code" />
          </FieldRow>
          <FieldRow label={t('money.gift.redeemAmount')} htmlFor="redeem-amount" error={error?.fieldMessage('amount') ?? null}>
            <MoneyInput id="redeem-amount" value={amount} onChange={setAmount} currency={card?.balance.currency ?? ''} label={t('money.gift.redeemAmount')} />
          </FieldRow>
          <div className="flex justify-end gap-2 pt-2">
            <Button variant="ghost" onClick={close}>
              {t('records.cancel')}
            </Button>
            <Button variant="primary" type="submit" disabled={amount === null || amount <= 0 || typed === '' || mismatch} data-testid="redeem-submit">
              {t('money.gift.redeem')}
            </Button>
          </div>
        </form>
      </DialogContent>
    </Dialog>
  );
}
