// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, Card, Dialog, DialogContent, FieldRow, Icon, Notice, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Textarea } from '@mados/ui';
import { CalendarClock, ChevronLeft, ChevronRight, ShoppingBag } from 'lucide-react';
import { useState } from 'react';
import { useApi, useToolQuery } from '../../api/api-context.tsx';
import { useApp } from '../../app-context.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { errorOf, useAct, useMoney, type Money } from '../../money/common.tsx';
import { useToast } from '../../shell/toasts.tsx';
import { MemberRead, MemberTitle } from './parts.tsx';

interface CatalogueEntry {
  id: string;
  name: string;
  description: string;
  items: { kind: 'course' | 'community' | 'channel' | 'page' | 'event' | 'file'; id: string }[];
  held: boolean;
  paid: boolean;
  plans: { id: string; name: string; amount: Money; recurring: { interval: 'day' | 'week' | 'month' | 'year'; every: number } | null }[];
  canBuy: boolean;
}

export function MemberCatalogueScreen() {
  const { t } = useApp();
  const list = useToolQuery('memberships.catalogue.list', { surface: 'web' });
  return (
    <div className="flex flex-col gap-4" data-testid="member-catalogue">
      <MemberTitle title={t('portal.m.shop.title')} />
      <MemberRead query={list} empty={(d) => d.offers.length === 0} icon={ShoppingBag} emptyTitle={t('portal.m.shop.none')}>
        {(d) => (
          <ul className="grid grid-cols-1 gap-3 md:grid-cols-2">
            {d.offers.map((o) => (
              <CatalogueCard key={o.id} offer={o} />
            ))}
          </ul>
        )}
      </MemberRead>
    </div>
  );
}

function usePriceOf(): (plan: CatalogueEntry['plans'][number]) => string {
  const { t } = useApp();
  const money = useMoney();
  return (plan) =>
    plan.recurring
      ? plan.recurring.every === 1
        ? t(`portal.plan.every.${plan.recurring.interval}` as MessageKey, { price: money(plan.amount) })
        : t(`portal.plan.everyN.${plan.recurring.interval}` as MessageKey, { price: money(plan.amount), n: plan.recurring.every })
      : t('portal.plan.once', { price: money(plan.amount) });
}

function CatalogueCard({ offer }: { offer: CatalogueEntry }) {
  const { t } = useApp();
  const api = useApi();
  const toast = useToast();
  const priceOf = usePriceOf();
  const [planId, setPlanId] = useState(offer.plans[0]?.id ?? '');
  const [busy, setBusy] = useState(false);
  const counts = (['course', 'community', 'page', 'event', 'file'] as const).map((kind) => ({ kind, n: offer.items.filter((i) => i.kind === kind || (kind === 'community' && i.kind === 'channel')).length })).filter((c) => c.n > 0);
  const buy = async () => {
    setBusy(true);
    try {
      const { data } = await api.change('memberships.checkout.start', { offerId: offer.id, ...(planId ? { planId } : {}) });
      const url = data.checkout['payUrl'];
      if (typeof url === 'string') window.location.assign(url);
    } catch (caught) {
      toast({ message: errorOf(caught).message, tone: 'danger' });
    } finally {
      setBusy(false);
    }
  };
  return (
    <li className="flex flex-col gap-3 rounded-md border border-border bg-surface p-4" data-testid="member-offer">
      <div className="flex items-start justify-between gap-2">
        <span className="text-body-medium text-text">{offer.name}</span>
        {offer.held ? <Badge tone="success">{t('portal.m.shop.yours')}</Badge> : null}
      </div>
      {offer.description ? <p className="whitespace-pre-wrap text-body text-text-muted">{offer.description}</p> : null}
      {counts.length ? (
        <ul className="flex flex-wrap gap-1.5">
          {counts.map((c) => (
            <li key={c.kind}>
              <Badge tone="neutral">{t(`portal.m.shop.opens.${c.kind}` as MessageKey, { n: c.n })}</Badge>
            </li>
          ))}
        </ul>
      ) : null}
      {offer.held ? null : offer.paid && offer.canBuy && offer.plans.length ? (
        <div className="flex flex-col gap-2 sm:flex-row sm:items-center">
          {offer.plans.length > 1 ? (
            <Select value={planId} onValueChange={setPlanId}>
              <SelectTrigger className="w-full sm:flex-1" aria-label={t('portal.m.shop.plan')} data-testid="member-offer-plan">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                {offer.plans.map((p) => (
                  <SelectItem key={p.id} value={p.id}>
                    {p.name}: {priceOf(p)}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
          ) : (
            <span className="font-mono text-body text-text sm:flex-1">{offer.plans[0] ? priceOf(offer.plans[0]) : null}</span>
          )}
          <Button variant="primary" disabled={busy} onClick={() => void buy()} data-testid="member-offer-buy">
            {t('portal.m.shop.buy')}
          </Button>
        </div>
      ) : offer.paid ? (
        <p className="text-small text-text-muted">{t('portal.m.shop.notHere')}</p>
      ) : (
        <p className="text-small text-text-muted">{t('portal.m.shop.free')}</p>
      )}
    </li>
  );
}

interface PortalBooking {
  id: string;
  calendarId: string;
  startsAt: string;
  endsAt: string;
  status: string;
  timeZone: string;
  checkout: { id: string; url: string; expiresAt: string } | null;
}

interface Slot {
  startsAt: string;
  endsAt: string;
  label: string;
  seatsLeft: number | null;
}

const BOOKINGS = ['memberships.portal.bookings.list', 'memberships.portal.bookings.slots'] as const;
const zone = () => Intl.DateTimeFormat().resolvedOptions().timeZone;
const day = (ms: number) => new Date(ms).toISOString().slice(0, 10);

export function MemberBookingsScreen() {
  const { t, format } = useApp();
  const act = useAct();
  const list = useToolQuery('memberships.portal.bookings.list', {});
  const [moving, setMoving] = useState<PortalBooking | null>(null);
  const [cancelling, setCancelling] = useState<PortalBooking | null>(null);
  const [reason, setReason] = useState('');
  const calendarName = (id: string) => list.data?.calendars.find((c) => c.id === id)?.name ?? t('portal.m.book.calendar');
  return (
    <div className="flex flex-col gap-4" data-testid="member-bookings">
      <MemberTitle title={t('portal.m.book.title')} />
      <MemberRead query={list} empty={() => false} icon={CalendarClock} emptyTitle="">
        {(d) => (
          <>
            <Card title={t('portal.m.book.upcoming')}>
              {d.bookings.length === 0 ? <p className="p-4 text-body text-text-muted">{t('portal.m.book.none')}</p> : null}
              <ul className="flex flex-col">
                {d.bookings.map((b) => (
                  <li key={b.id} className="flex flex-col gap-2 border-b border-border p-4 last:border-b-0 sm:flex-row sm:items-center" data-testid="member-booking">
                    <span className="flex min-w-0 flex-1 flex-col gap-0.5">
                      <span className="text-body-medium text-text">{calendarName(b.calendarId)}</span>
                      <span className="text-body text-text-secondary">{format.dateTime(new Date(b.startsAt))}</span>
                    </span>
                    {b.status === 'held' && b.checkout ? (
                      <a href={b.checkout.url} className="inline-flex h-control items-center rounded-md bg-accent px-3 text-body-medium text-accent-text" data-testid="member-booking-pay">
                        {t('portal.m.pay')}
                      </a>
                    ) : b.status === 'cancelled' ? (
                      <Badge tone="neutral">{t('portal.m.book.status.cancelled')}</Badge>
                    ) : null}
                    {b.status === 'cancelled' ? null : (
                      <span className="flex gap-2">
                        <Button size="sm" onClick={() => setMoving(b)} data-testid="member-booking-move">
                          {t('portal.m.book.move')}
                        </Button>
                        <Button size="sm" variant="ghost" onClick={() => (setReason(''), setCancelling(b))} data-testid="member-booking-cancel">
                          {t('portal.m.book.cancel')}
                        </Button>
                      </span>
                    )}
                  </li>
                ))}
              </ul>
            </Card>
            {d.calendars.length ? <BookNew calendars={d.calendars} /> : null}
          </>
        )}
      </MemberRead>
      <Dialog open={moving !== null} onOpenChange={(o) => (o ? null : setMoving(null))}>
        <DialogContent title={t('portal.m.book.moveTitle')} closeLabel={t('shell.close')} data-testid="member-booking-move-dialog">
          {moving ? (
            <SlotPicker
              calendarId={moving.calendarId}
              action={t('portal.m.book.moveHere')}
              onPick={(slot) =>
                act({ tool: 'memberships.portal.bookings.update', input: { id: moving.id, startsAt: slot.startsAt }, done: () => t('portal.m.book.moved'), refresh: BOOKINGS, undoable: false }).then((done) => {
                  if (done) setMoving(null);
                })
              }
            />
          ) : null}
        </DialogContent>
      </Dialog>
      <Dialog open={cancelling !== null} onOpenChange={(o) => (o ? null : setCancelling(null))}>
        <DialogContent title={t('portal.m.book.cancelTitle')} closeLabel={t('shell.close')}>
          <FieldRow label={t('portal.m.book.reason')} htmlFor="cancel-reason">
            <Textarea id="cancel-reason" value={reason} onChange={(e) => setReason(e.target.value)} />
          </FieldRow>
          <Button
            variant="danger"
            className="self-end"
            data-testid="member-booking-cancel-confirm"
            onClick={() =>
              cancelling &&
              void act({ tool: 'memberships.portal.bookings.update', input: { id: cancelling.id, cancel: true, ...(reason.trim() ? { reason: reason.trim() } : {}) }, done: () => t('portal.m.book.cancelled'), refresh: BOOKINGS, undoable: false }).then((done) => {
                if (done) setCancelling(null);
              })
            }
          >
            {t('portal.m.book.cancel')}
          </Button>
        </DialogContent>
      </Dialog>
    </div>
  );
}

function BookNew({ calendars }: { calendars: { id: string; name: string }[] }) {
  const { t } = useApp();
  const act = useAct();
  const [calendarId, setCalendarId] = useState(calendars[0]?.id ?? '');
  const [made, setMade] = useState<PortalBooking | null>(null);
  return (
    <Card title={t('portal.m.book.new')} data-testid="member-book">
      <div className="flex flex-col gap-3 p-4">
        {calendars.length > 1 ? (
          <Select value={calendarId} onValueChange={setCalendarId}>
            <SelectTrigger aria-label={t('portal.m.book.calendar')} data-testid="member-book-calendar">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              {calendars.map((c) => (
                <SelectItem key={c.id} value={c.id}>
                  {c.name}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        ) : (
          <span className="text-body-medium text-text">{calendars[0]?.name}</span>
        )}
        {made?.checkout ? <Notice tone="info" title={t('portal.m.book.payToKeep')} action={<a href={made.checkout.url} className="text-body-medium text-text-accent underline">{t('portal.m.pay')}</a>} /> : null}
        <SlotPicker
          key={calendarId}
          calendarId={calendarId}
          action={t('portal.m.book.book')}
          onPick={(slot) =>
            act({ tool: 'memberships.portal.bookings.create', input: { calendarId, startsAt: slot.startsAt, timeZone: zone() }, done: (b) => t(b.status === 'held' ? 'portal.m.book.held' : 'portal.m.book.booked'), refresh: BOOKINGS, undoable: false }).then((b) => {
              if (b) setMade(b);
            })
          }
        />
      </div>
    </Card>
  );
}

function SlotPicker({ calendarId, action, onPick }: { calendarId: string; action: string; onPick: (slot: Slot) => Promise<unknown> }) {
  const { t, format } = useApp();
  const [week, setWeek] = useState(0);
  const [picked, setPicked] = useState<Slot | null>(null);
  const [busy, setBusy] = useState(false);
  const from = Date.now() + week * 7 * 86_400_000;
  const slots = useToolQuery('memberships.portal.bookings.slots', { calendarId, from: day(from), to: day(from + 6 * 86_400_000), timeZone: zone() });
  const byDay = new Map<string, Slot[]>();
  for (const s of slots.data?.slots ?? []) {
    const key = format.date(new Date(s.startsAt));
    byDay.set(key, [...(byDay.get(key) ?? []), s]);
  }
  return (
    <div className="flex flex-col gap-3" data-testid="member-slots">
      <div className="flex items-center justify-between gap-2">
        <Button variant="ghost" size="icon" disabled={week === 0} onClick={() => setWeek((w) => w - 1)} aria-label={t('portal.m.book.earlier')}>
          <Icon icon={ChevronLeft} size="sm" className="rtl:-scale-x-100" />
        </Button>
        <span className="text-body text-text-secondary">{t('portal.m.book.weekOf', { date: format.date(new Date(from)) })}</span>
        <Button variant="ghost" size="icon" disabled={week >= 7} onClick={() => setWeek((w) => w + 1)} aria-label={t('portal.m.book.later')}>
          <Icon icon={ChevronRight} size="sm" className="rtl:-scale-x-100" />
        </Button>
      </div>
      {slots.error ? <Notice tone="danger" title={slots.error.message} /> : null}
      {slots.data && byDay.size === 0 ? <p className="text-body text-text-muted">{t('portal.m.book.noTimes')}</p> : null}
      {[...byDay.entries()].map(([label, list]) => (
        <div key={label} className="flex flex-col gap-1.5">
          <span className="text-small text-text-muted">{label}</span>
          <div className="flex flex-wrap gap-1.5">
            {list.map((s) => (
              <Button key={s.startsAt} size="sm" variant={picked?.startsAt === s.startsAt ? 'primary' : 'secondary'} aria-pressed={picked?.startsAt === s.startsAt} onClick={() => setPicked(s)} data-testid="member-slot">
                {format.time(new Date(s.startsAt))}
              </Button>
            ))}
          </div>
        </div>
      ))}
      <Button
        variant="primary"
        className="self-end"
        disabled={picked === null || busy}
        onClick={() => {
          if (!picked) return;
          setBusy(true);
          void onPick(picked).finally(() => setBusy(false));
        }}
        data-testid="member-slot-confirm"
      >
        {picked ? `${action}: ${format.dateTime(new Date(picked.startsAt))}` : action}
      </Button>
    </div>
  );
}
