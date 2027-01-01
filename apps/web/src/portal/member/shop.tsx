// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { figuresKept } from '@mados/shared/text-direction';
import { dateOf } from '@mados/shared/local-time';
import { Badge, Button, Card, Dialog, DialogContent, FieldRow, Icon, Notice, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Skeleton, Textarea } from '@mados/ui';
import { CalendarClock, ChevronLeft, ChevronRight, Globe, ShoppingBag } from 'lucide-react';
import { useEffect, useState } from 'react';
import { useApi, useToolQuery } from '../../api/api-context.tsx';
import { visitorClient } from '../../api/visitor.ts';
import { useApp } from '../../app-context.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { errorOf, useAct, useLocalDate, type Money } from '../../money/common.tsx';
import { pageTitle } from '../../index.ts';
import { PortalMark, usePortalLook } from '../../member/sign-in.tsx';
import { useToast } from '../../shell/toasts.tsx';
import { usePlanPrice } from '../common.tsx';
import { appointmentKey } from '../../automation/calendars/occurrence.ts';
import { NO_PLACE, PlaceChoice, placeToSend, usePriceWords, type BookingPrice, type MeetingPlace } from '../../automation/calendars/visitor-parts.tsx';
import { useDepositWords, type PaidBack } from '../../shared/deposit-words.ts';
import { useVisitWords, type PlanVisits, type VisitBalance } from '../../shared/visits.tsx';
import { zoneCity } from '../../shared/zone-picker.tsx';
import { MemberRead, MemberTitle, PortalLink } from './parts.tsx';

interface CatalogueEntry {
  id: string;
  name: string;
  description: string;
  items: { kind: 'course' | 'community' | 'channel' | 'page' | 'event' | 'file'; id: string }[];
  held: boolean;
  paused: { until: string | null } | null;
  paid: boolean;
  plans: { id: string; name: string; amount: Money; recurring: { interval: 'day' | 'week' | 'month' | 'year'; every: number } | null; trialDays: number; visits: PlanVisits | null; canBuy: boolean }[];
  canBuy: boolean;
  opensOn: string | null;
}

const hasVisits = (b: VisitBalance | undefined): b is VisitBalance => b !== undefined && (b.unlimited || b.left > 0);

function VisitsLeft() {
  const balance = useToolQuery('memberships.visits.list', {}).data?.balances[0];
  const words = useVisitWords();
  return balance?.packs.length ? (
    <ul className="flex flex-col text-body-medium text-text" data-testid="member-visits">
      {balance.packs.map((p) => (
        <li key={p.id}>{words.left(p)}</li>
      ))}
    </ul>
  ) : null;
}

export function MemberCatalogueScreen() {
  const { t } = useApp();
  const api = useApi();
  const list = useToolQuery('memberships.catalogue.list', { surface: 'web' });
  return (
    <div className="flex flex-col gap-4" data-testid="member-catalogue">
      <MemberTitle title={t('portal.m.shop.title')} />
      <VisitsLeft />
      <MemberRead query={list} empty={(d) => d.offers.length === 0} icon={ShoppingBag} emptyTitle={t('portal.m.shop.none')}>
        {(d) => (
          <ul className="grid grid-cols-1 gap-3 md:grid-cols-2">
            {d.offers.map((o) => (
              <CatalogueCard key={o.id} offer={o} start={async (picked) => (await api.change('memberships.checkout.start', picked)).data} />
            ))}
          </ul>
        )}
      </MemberRead>
    </div>
  );
}

const visitor = visitorClient(null, undefined, true);

export function ShopFront({ slug, onSignIn }: { slug: string; onSignIn: () => void }) {
  const { t } = useApp();
  const look = usePortalLook();
  const [offers, setOffers] = useState<CatalogueEntry[] | null>(null);
  useEffect(() => {
    let live = true;
    const show = (found: CatalogueEntry[]) => {
      if (live && found.length) setOffers(found);
      else if (live) onSignIn();
    };
    visitor.call('memberships.catalogue.list', { portal: slug, surface: 'web' }).then((d) => show(d.offers.filter((o) => o.canBuy)), () => show([]));
    return () => {
      live = false;
    };
  }, [slug, onSignIn]);
  useEffect(() => {
    if (look) document.title = pageTitle(t('portal.m.shop.title'), look.name);
  }, [look, t]);
  return (
    <div className="flex min-h-dvh flex-col bg-bg text-text" data-testid="shop-front">
      <header className="flex h-top-bar shrink-0 items-center gap-3 border-b border-border px-4 md:px-6">
        <span className="flex min-w-0 items-center gap-2">{look ? <PortalMark {...look} /> : <Skeleton className="h-5 w-24" />}</span>
        <Button variant="secondary" className="ms-auto shrink-0" onClick={onSignIn} data-testid="shop-sign-in">
          {t('member.signIn.submit')}
        </Button>
      </header>
      <main className="mx-auto w-full max-w-5xl flex-1 px-4 py-4 md:px-6 md:py-6">
        <MemberTitle title={t('portal.m.shop.title')} />
        {offers ? (
          <ul className="grid grid-cols-1 gap-3 md:grid-cols-2">
            {offers.map((o) => (
              <CatalogueCard key={o.id} offer={o} start={(picked) => visitor.call('memberships.checkout.start', { portal: slug, ...picked })} />
            ))}
          </ul>
        ) : (
          <Skeleton className="h-32 w-full" />
        )}
      </main>
    </div>
  );
}

function CatalogueCard({ offer, start }: { offer: CatalogueEntry; start: (picked: { offerId: string; planId?: string }) => Promise<{ checkout: Record<string, unknown> }> }) {
  const { t } = useApp();
  const toast = useToast();
  const priceOf = usePlanPrice();
  const visitWords = useVisitWords();
  const localDate = useLocalDate();
  const plans = offer.plans.filter((p) => p.canBuy);
  const planWords = (p: CatalogueEntry['plans'][number]) => (p.visits ? `${priceOf(p)} · ${visitWords.granted(p.visits, p.recurring)}` : priceOf(p));
  const [planId, setPlanId] = useState(plans[0]?.id ?? '');
  const [busy, setBusy] = useState(false);
  const counts = (['course', 'community', 'page', 'event', 'file'] as const).map((kind) => ({ kind, n: offer.items.filter((i) => i.kind === kind || (kind === 'community' && i.kind === 'channel')).length })).filter((c) => c.n > 0);
  const buy = async () => {
    setBusy(true);
    try {
      const { checkout } = await start({ offerId: offer.id, ...(planId ? { planId } : {}) });
      const url = checkout['payUrl'];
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
        {offer.held ? <Badge tone="success">{t('portal.m.shop.yours')}</Badge> : offer.paused ? <Badge tone="warning">{t('money.status.paused')}</Badge> : null}
      </div>
      {offer.opensOn ? <p className="text-small text-text-muted" data-testid="member-offer-opens">{t('money.checkout.opens', { date: localDate(offer.opensOn) })}</p> : null}
      {offer.description ? <p className="whitespace-pre-wrap text-body text-text-muted">{figuresKept(offer.description)}</p> : null}
      {counts.length ? (
        <ul className="flex flex-wrap gap-1.5">
          {counts.map((c) => (
            <li key={c.kind}>
              <Badge tone="neutral">{t(`portal.m.shop.opens.${c.kind}` as MessageKey, { n: c.n })}</Badge>
            </li>
          ))}
        </ul>
      ) : null}
      {offer.paused || (offer.held && !(offer.canBuy && plans.length)) ? null : offer.paid && offer.canBuy && plans.length ? (
        <div className="flex flex-col gap-2 sm:flex-row sm:items-center">
          {plans.length > 1 ? (
            <Select value={planId} onValueChange={setPlanId}>
              <SelectTrigger className="h-auto min-h-control w-full py-1.5 text-start sm:flex-1 [&>span]:whitespace-normal" aria-label={t('portal.m.shop.plan')} data-testid="member-offer-plan">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                {plans.map((p) => (
                  <SelectItem key={p.id} value={p.id}>
                    {p.name}: {planWords(p)}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
          ) : (
            <span className="font-mono text-body text-text sm:flex-1">{plans[0] ? planWords(plans[0]) : null}</span>
          )}
          <Button variant="primary" disabled={busy} onClick={() => void buy()} data-testid="member-offer-buy">
            {t(offer.plans.find((p) => p.id === planId)?.trialDays ? 'money.checkout.startTrial' : 'portal.m.shop.buy')}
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
  occurrenceDate: string | null;
  following: { count: number; visitsBack: number; money: PaidBack | null } | null;
  name: string | null;
  money: PaidBack | null;
  calendarId: string;
  startsAt: string;
  endsAt: string;
  status: string;
  timeZone: string;
  checkout: { id: string; url: string; expiresAt: string } | null;
  changeUntil: string | null;
  visitBackUntil: string | null;
  visits: { used: number; left: number | null; until: string | null } | null;
  bookedFor: string | null;
  places: number;
  placeMoney: PaidBack | null;
}

interface Slot {
  startsAt: string;
  endsAt: string;
  label: string;
  seatsLeft: number | null;
}

const BOOKINGS = ['memberships.portal.bookings.list', 'memberships.portal.bookings.slots', 'memberships.visits.list'] as const;

const onDate = (b: PortalBooking) => (b.occurrenceDate ? { occurrenceDate: b.occurrenceDate } : {});

function useBookedWords(): (b: Pick<PortalBooking, 'status' | 'visits'>) => string {
  const { t } = useApp();
  const words = useVisitWords();
  return (b) => (b.visits ? t('portal.m.book.bookedVisits', { visits: words.left(b.visits) }) : t(b.status === 'held' ? 'portal.m.book.held' : 'portal.m.book.booked'));
}

export function MemberBookingsScreen() {
  const { t, format } = useApp();
  const act = useAct();
  const bookedWords = useBookedWords();
  const list = useToolQuery('memberships.portal.bookings.list', {});
  const [moving, setMoving] = useState<PortalBooking | null>(null);
  const [cancelling, setCancelling] = useState<PortalBooking | null>(null);
  const deposit = useDepositWords();
  const portal = useToolQuery('memberships.portal.home', {}).data?.portal;
  const [reason, setReason] = useState('');
  const closed = (b: PortalBooking) => b.status !== 'cancelled' && !!b.changeUntil && Date.parse(b.changeUntil) < Date.now();
  const named = (b: PortalBooking) => [b.name, format.when(new Date(b.startsAt))].filter(Boolean).join(' · ');
  const cancel = (b: PortalBooking, following = false) =>
    void act({
      tool: 'memberships.portal.bookings.update',
      input: { id: b.id, ...onDate(b), cancel: true, ...(following ? { scope: 'following' as const } : {}), ...(reason.trim() ? { reason: reason.trim() } : {}) },
      done: () => t(following ? 'booking.manageWereCancelled' : 'portal.m.book.cancelled'),
      refresh: BOOKINGS,
      undoable: false,
    }).then((done) => {
      if (done) setCancelling(null);
    });
  return (
    <div className="flex flex-col gap-4" data-testid="member-bookings">
      <MemberTitle title={t('portal.m.book.title')} />
      <VisitsLeft />
      <MemberRead query={list} empty={() => false} icon={CalendarClock} emptyTitle="">
        {(d) => (
          <>
            <Card title={t('portal.m.book.upcoming')}>
              {d.bookings.length + d.waiting.length === 0 ? <p className="p-4 text-body text-text-muted">{t('portal.m.book.none')}</p> : null}
              <ul className="flex flex-col">
                {d.bookings.map((b) => (
                  <li key={appointmentKey(b)} className="flex flex-col gap-2 border-b border-border p-4 last:border-b-0 sm:flex-row sm:items-center" data-testid="member-booking">
                    <span className="flex min-w-0 flex-1 flex-col gap-0.5">
                      <span className="text-body-medium text-text">{b.name ?? t('portal.m.book.calendar')}</span>
                      <span className="text-body text-text-secondary">{format.when(new Date(b.startsAt))}</span>
                      {closed(b) && !b.visitBackUntil ? <span className="text-small text-text-muted" data-testid="member-booking-closed">{t('booking.manageTooLate', { until: format.when(new Date(b.changeUntil ?? b.startsAt)) })}</span> : null}
                      {b.bookedFor || b.places > 1 ? <span className="text-body text-text-secondary" data-testid="member-booking-places">{[b.bookedFor, b.places > 1 ? t('booking.places', { count: b.places }) : null].filter(Boolean).join(' · ')}</span> : null}
                    </span>
                    {b.status === 'held' ? <Badge tone="warning" className="self-start sm:self-center">{t('portal.m.book.notPaid')}</Badge> : null}
                    {b.status === 'held' && b.checkout ? (
                      <a href={b.checkout.url} className="inline-flex h-control self-start sm:self-center items-center rounded-md bg-accent px-3 text-body-medium text-accent-text" data-testid="member-booking-pay">
                        {t('portal.m.pay')}
                      </a>
                    ) : b.status === 'cancelled' ? (
                      <Badge tone="neutral">{t('portal.m.book.status.cancelled')}</Badge>
                    ) : null}
                    {b.status === 'cancelled' || (closed(b) && !b.visitBackUntil) ? null : (
                      <span className="flex gap-2">
                        {closed(b) || (b.visitBackUntil && Date.parse(b.visitBackUntil) < Date.now()) ? null : (
                          <Button size="sm" onClick={() => setMoving(b)} data-testid="member-booking-move">
                            {t('portal.m.book.move')}
                          </Button>
                        )}
                        <Button size="sm" variant="ghost" onClick={() => (setReason(''), setCancelling(b))} data-testid="member-booking-cancel">
                          {t('portal.m.book.cancel')}
                        </Button>
                      </span>
                    )}
                  </li>
                ))}
                {d.waiting.map((w) => (
                  <li key={`${w.calendarId}-${w.startsAt}`} className="flex flex-col gap-2 border-b border-border p-4 last:border-b-0 sm:flex-row sm:items-center" data-testid="member-waiting">
                    <span className="flex min-w-0 flex-1 flex-col gap-0.5">
                      <span className="text-body-medium text-text">{w.name}</span>
                      <span className="text-body text-text-secondary">{format.when(new Date(w.startsAt))}</span>
                      <span className="text-small text-text-muted">{w.placeOpen ? t('portal.m.book.placeOpen') : t('portal.m.book.waiting', { number: format.number(w.number) })}</span>
                    </span>
                    <span className="flex gap-2">
                      {w.placeOpen ? (
                        <Button size="sm" variant="primary" onClick={() => void act({ tool: 'memberships.portal.bookings.create', input: { calendarId: w.calendarId, startsAt: w.startsAt }, done: bookedWords, refresh: BOOKINGS, undoable: false }).then((b) => b?.checkout && window.location.assign(b.checkout.url))} data-testid="member-waiting-book">
                          {t('portal.m.book.book')}
                        </Button>
                      ) : null}
                      <Button size="sm" variant="ghost" onClick={() => void act({ tool: 'memberships.portal.bookings.wait', input: { calendarId: w.calendarId, startsAt: w.startsAt, leave: true }, done: () => t('portal.m.book.left'), refresh: BOOKINGS, undoable: false })} data-testid="member-waiting-leave">
                        {t('portal.m.book.leave')}
                      </Button>
                    </span>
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
          {moving?.occurrenceDate ? <p className="text-body-medium text-text">{named(moving)}</p> : null}
          {moving ? (
            <SlotPicker
              calendarId={moving.calendarId}
              moving={moving}
              action={t('portal.m.book.moveHere')}
              onPick={(slot) =>
                act({ tool: 'memberships.portal.bookings.update', input: { id: moving.id, ...onDate(moving), startsAt: slot.startsAt }, done: () => t('portal.m.book.moved'), refresh: BOOKINGS, undoable: false }).then((done) => {
                  if (done) setMoving(null);
                })
              }
            />
          ) : null}
        </DialogContent>
      </Dialog>
      <Dialog open={cancelling !== null} onOpenChange={(o) => (o ? null : setCancelling(null))}>
        <DialogContent title={t('portal.m.book.cancelTitle')} closeLabel={t('shell.close')}>
          {cancelling?.occurrenceDate ? <p className="text-body-medium text-text">{named(cancelling)}</p> : null}
          {cancelling?.visitBackUntil ? <p className="text-body text-text">{t(Date.now() <= Date.parse(cancelling.visitBackUntil) ? 'portal.m.book.visitBack' : 'portal.m.book.visitUsed')}</p> : null}
          {cancelling && cancelling.places > 1 && !cancelling.occurrenceDate ? (
            <div className="flex flex-wrap items-center justify-between gap-2">
              <span className="text-body text-text">{cancelling.placeMoney ? deposit.back(cancelling.placeMoney, portal?.name ?? '') : null}</span>
              <Button
                data-testid="member-booking-place-back"
                onClick={() => void act({ tool: 'memberships.portal.bookings.update', input: { id: cancelling.id, cancel: true, keepPlaces: cancelling.places - 1 }, done: () => t('booking.managePlaceBack'), refresh: BOOKINGS, undoable: false }).then((done) => (done ? setCancelling(null) : undefined))}
              >
                {t('booking.manageGiveBack')}
              </Button>
            </div>
          ) : null}
          {cancelling?.money ? <p className="text-body text-text" data-testid="member-booking-money">{deposit.back(cancelling.money, portal?.name ?? '')}</p> : null}
          <FieldRow label={t('portal.m.book.reason')} htmlFor="cancel-reason">
            <Textarea id="cancel-reason" value={reason} onChange={(e) => setReason(e.target.value)} />
          </FieldRow>
          <Button
            variant="danger"
            className="self-end"
            data-testid="member-booking-cancel-confirm"
            onClick={() => cancelling && cancel(cancelling)}
          >
            {cancelling && cancelling.places > 1 ? t('booking.manageCancelPlaces', { count: cancelling.places }) : t(cancelling?.occurrenceDate ? 'booking.manageCancelThis' : 'portal.m.book.cancel')}
          </Button>
          {cancelling?.following ? (
            <div className="flex flex-col gap-2 border-t border-border pt-4" data-testid="member-booking-following">
              <p className="text-body text-text">
                {[t('calendars.dialog.repeatDates', { count: cancelling.following.count }), cancelling.following.visitsBack ? t('portal.m.book.visitsBack', { count: cancelling.following.visitsBack }) : null].filter(Boolean).join(' · ')}
              </p>
              {cancelling.following.money ? <p className="text-body text-text">{deposit.back(cancelling.following.money, portal?.name ?? '')}</p> : null}
              <Button className="self-end" onClick={() => cancelling && cancel(cancelling, true)} data-testid="member-booking-cancel-following">
                {t('booking.manageCancelFollowing')}
              </Button>
            </div>
          ) : null}
        </DialogContent>
      </Dialog>
    </div>
  );
}

function BookNew({ calendars }: { calendars: { id: string; name: string; payment: BookingPrice | null; locations: MeetingPlace[] }[] }) {
  const { t, prefs } = useApp();
  const act = useAct();
  const [calendarId, setCalendarId] = useState(calendars[0]?.id ?? '');
  const [meet, setMeet] = useState(NO_PLACE);
  const priceWords = usePriceWords();
  const visitWords = useVisitWords();
  const bookedWords = useBookedWords();
  const [soon] = useState(() => new Date().toISOString());
  const [start, setStart] = useState<string | null>(null);
  const calendar = calendars.find((c) => c.id === calendarId);
  const visits = useToolQuery('memberships.visits.list', calendar?.payment ? { class: { calendarId, start: start ?? soon } } : null).data?.balances[0];
  const covered = hasVisits(visits);
  const shop = useToolQuery('memberships.catalogue.list', calendar?.payment && visits && !covered ? { surface: 'web' } : null);
  const unpaid = useToolQuery('memberships.portal.invoices.list', calendar?.payment && visits && !covered ? {} : null).data?.subscriptions.find((s) => s.status === 'past-due');
  const packs = shop.data?.offers.some((o) => o.canBuy && o.plans.some((p) => p.canBuy && p.visits && (p.visits.calendarIds.length === 0 || p.visits.calendarIds.includes(calendarId))));
  const places = calendar?.locations ?? [];
  const pick = (id: string) => {
    setCalendarId(id);
    setMeet(NO_PLACE);
    setStart(null);
  };
  return (
    <Card title={t('portal.m.book.new')} data-testid="member-book">
      <div className="flex flex-col gap-3 p-4">
        {calendars.length > 1 ? (
          <Select value={calendarId} onValueChange={pick}>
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
        {calendar?.payment ? (
          <p className="flex flex-wrap items-center gap-x-3 text-body text-text" data-testid="member-book-price">
            {covered ? visitWords.uses(visits) : priceWords(calendar.payment)}
            {unpaid && !covered ? (
              <PortalLink to="billing" className="text-text-accent hover:underline" testId="member-book-unpaid">
                {t('portal.m.book.unpaid', { name: unpaid.name })}
              </PortalLink>
            ) : packs && !covered ? (
              <PortalLink to="catalogue" className="text-text-accent hover:underline" testId="member-book-packs">
                {t('portal.m.book.buyPack')}
              </PortalLink>
            ) : null}
          </p>
        ) : null}
        <PlaceChoice places={places} value={meet} onChange={setMeet} askPhone askAddress />
        <SlotPicker
          key={calendarId}
          calendarId={calendarId}
          action={t(calendar?.payment && !covered ? 'booking.toPayment' : 'portal.m.book.book')}
          onChoose={setStart}
          onPick={(slot) =>
            act({ tool: 'memberships.portal.bookings.create', input: { calendarId, startsAt: slot.startsAt, timeZone: prefs.timeZone, ...placeToSend(places, meet) }, done: bookedWords, refresh: BOOKINGS, undoable: false }).then((b) => {
              if (b?.checkout) window.location.assign(b.checkout.url);
              return b;
            })
          }
          onWait={(slot) => act({ tool: 'memberships.portal.bookings.wait', input: { calendarId, startsAt: slot.startsAt }, done: (r) => t('portal.m.book.joined', { number: r.number ?? 1 }), refresh: BOOKINGS, undoable: false })}
        />
      </div>
    </Card>
  );
}

function SlotPicker({ calendarId, moving, action, onChoose, onPick, onWait }: { calendarId: string; moving?: PortalBooking; action: string; onChoose?: (startsAt: string) => void; onPick: (slot: Slot) => Promise<unknown>; onWait?: (slot: Slot) => Promise<unknown> }) {
  const { t, format, prefs } = useApp();
  const zone = prefs.timeZone;
  const [own] = useState(() => (moving ? Math.max(0, Math.floor((Date.parse(moving.startsAt) - Date.now()) / (7 * 86_400_000))) : 0));
  const [week, setWeek] = useState(own);
  const [picked, setPicked] = useState<Slot | null>(null);
  const [busy, setBusy] = useState(false);
  const from = Date.now() + week * 7 * 86_400_000;
  const slots = useToolQuery('memberships.portal.bookings.slots', { calendarId, ...(moving ? { bookingId: moving.id, ...onDate(moving) } : {}), from: dateOf(from, zone), to: dateOf(from + 6 * 86_400_000, zone), timeZone: zone });
  const byDay = new Map<string, Slot[]>();
  const full = onWait ? (slots.data?.full ?? []) : [];
  const joining = picked?.seatsLeft === 0;
  const shownAction = joining ? t('portal.m.book.join') : action;
  for (const s of [...(slots.data?.slots ?? []), ...full].sort((a, b) => Date.parse(a.startsAt) - Date.parse(b.startsAt))) {
    const key = format.day(new Date(s.startsAt));
    byDay.set(key, [...(byDay.get(key) ?? []), s]);
  }
  return (
    <div className="flex flex-col gap-3" data-testid="member-slots">
      <div className="flex items-center justify-between gap-2">
        <Button variant="ghost" size="icon" disabled={week === 0} onClick={() => setWeek((w) => w - 1)} aria-label={t('portal.m.book.earlier')}>
          <Icon icon={ChevronLeft} size="sm" className="rtl:-scale-x-100" />
        </Button>
        <span className="text-body text-text-secondary">{t('portal.m.book.weekOf', { date: format.day(new Date(from)) })}</span>
        <Button variant="ghost" size="icon" disabled={week >= own + 7} onClick={() => setWeek((w) => w + 1)} aria-label={t('portal.m.book.later')}>
          <Icon icon={ChevronRight} size="sm" className="rtl:-scale-x-100" />
        </Button>
      </div>
      <p className="flex items-center justify-center gap-1.5 text-small text-text-muted" data-testid="member-slots-zone">
        <Icon icon={Globe} size="sm" />
        {zoneCity(zone)}
      </p>
      {slots.error ? <Notice tone="danger" title={slots.error.message} /> : null}
      {slots.data && byDay.size === 0 ? <p className="text-body text-text-muted">{t('portal.m.book.noTimes')}</p> : null}
      {[...byDay.entries()].map(([label, list]) => (
        <div key={label} className="flex flex-col gap-1.5">
          <span className="text-small text-text-muted">{label}</span>
          <div className="flex flex-wrap gap-1.5">
            {list.map((s) => (
              <Button key={s.startsAt} size="sm" variant={picked?.startsAt === s.startsAt ? 'primary' : 'secondary'} aria-pressed={picked?.startsAt === s.startsAt} onClick={() => (setPicked(s), onChoose?.(s.startsAt))} data-testid="member-slot">
                {format.time(new Date(s.startsAt))}
                {s.seatsLeft === 0 ? <span className="text-caption">{t('portal.m.book.full')}</span> : null}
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
          void (joining && onWait ? onWait(picked).then(() => setPicked(null)) : onPick(picked).then((done) => (done ? setPicked(null) : undefined))).finally(() => setBusy(false));
        }}
        data-testid="member-slot-confirm"
      >
        {picked ? `${shownAction}: ${format.when(new Date(picked.startsAt))}` : shownAction}
      </Button>
    </div>
  );
}
