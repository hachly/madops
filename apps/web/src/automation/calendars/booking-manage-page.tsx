// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Icon, MonthPicker, Notice, Skeleton } from '@mados/ui';
import { useParams } from '@tanstack/react-router';
import { CalendarCheck, Globe, MapPin, Tag, UserRound, Users, Video } from 'lucide-react';
import { useEffect, useMemo, useState } from 'react';
import { errorOf } from '../../api/tools.ts';
import { useApp, useBusinessWords } from '../../app-context.tsx';
import { clockOptions, today as todayIn } from '../../i18n/format.ts';
import { visitorForLink, type VisitorClient } from '../../api/visitor.ts';
import { zoneCity } from '../../shared/zone-picker.tsx';
import { dateOf, readableZone, weekStartOf } from '@mados/shared/local-time';
import { useDepositWords, type PaidBack, type RestToPay } from '../../shared/deposit-words.ts';
import { Booked, bookedView } from './visitor-parts.tsx';

interface Occurrence {
  originalDate: string;
  start: string;
  end: string;
  changeUntil: string | null;
  money: PaidBack | null;
  moneyFromHere: PaidBack | null;
  paidWithVisit: boolean;
}

interface ManageView {
  business: string;
  country?: string | null;
  calendarId: string;
  calendar: string;
  start: string;
  end: string;
  timeZone: string;
  cancelled: boolean;
  confirm: boolean;
  changeUntil: string | null;
  paidWithVisit: boolean;
  money: PaidBack | null;
  bookedFor: string | null;
  places: number;
  placeMoney: PaidBack | null;
  rest: RestToPay | null;
  occurrences: Occurrence[];
  visit: { calendarId: string; calendar: string; start: string; end: string }[];
  where: string | null;
  who: string | null;
  resource: string | null;
  link: string | null;
}

interface Slot {
  start: string;
  day: string;
}

export function BookingManageScreen() {
  const { id, token } = useParams({ strict: false });
  return <BookingManage key={`${id ?? ''}/${token ?? ''}`} id={id ?? ''} token={token ?? ''} />;
}

function BookingManage({ id, token }: { id: string; token: string }) {
  const { t, prefs, format: { dateLocale } } = useApp();
  const deposit = useDepositWords();
  const [client, setClient] = useState<VisitorClient | null>(null);
  const [view, setView] = useState<ManageView | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [mode, setMode] = useState<'view' | 'change' | 'cancel'>('view');
  const [day, setDay] = useState('');
  const [month, setMonth] = useState('');
  const [slots, setSlots] = useState<Slot[] | null>(null);
  const [slot, setSlot] = useState<Slot | null>(null);
  const [refusal, setRefusal] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [done, setDone] = useState<'moved' | 'cancelled' | 'following' | 'confirmed' | 'fewer' | null>(null);
  const [picked, setPicked] = useState<string | null>(null);
  const justBooked = new URLSearchParams(window.location.search).has('booked');

  useEffect(() => {
    let live = true;
    void (async () => {
      const found = await visitorForLink((c) => c.call('calendars.bookings.manage-get', { id, token }));
      if (!live) return;
      if (found.error) setError(found.error.message);
      else {
        setClient(found.client);
        setView(found.data);
        setPicked(found.data.occurrences[0]?.originalDate ?? null);
        const own = dateOf(Date.parse(found.data.occurrences[0]?.start ?? found.data.visit[0]?.start ?? found.data.start), found.data.timeZone);
        setDay(own);
        setMonth(own.slice(0, 7));
      }
    })();
    return () => {
      live = false;
    };
  }, [id, token]);

  const business = view?.business ?? '';
  useEffect(() => {
    if (business) document.title = business;
  }, [business]);

  const chosen = view?.occurrences.find((o) => o.originalDate === picked) ?? null;
  const shown = chosen ?? view;
  const visit = view && view.visit.length > 0 ? view.visit : null;
  const first = visit?.[0] ?? null;
  const today = view ? todayIn(view.timeZone) : '';
  useEffect(() => {
    if (!client || !view || mode !== 'change' || !month) return;
    const [y = 1970, m = 1] = month.split('-').map(Number);
    const last = new Date(Date.UTC(y, m, 0)).toISOString().slice(0, 10);
    const from = `${month}-01` < today ? today : `${month}-01`;
    let live = true;
    setSlots(null);
    setSlot(null);
    if (from > last) {
      setSlots([]);
      return;
    }
    const lead = first ? Date.parse(view.start) - Date.parse(first.start) : 0;
    client.call('calendars.slots.list', { calendarId: view.calendarId, bookingId: id, token, ...(picked ? { occurrenceDate: picked } : {}), from, to: last, timeZone: view.timeZone }).then(
      (out) => {
        if (!live) return;
        const starts = out.slots.map((x) => {
          const start = new Date(Date.parse(x.start) - lead).toISOString();
          return { start, day: dateOf(Date.parse(start), view.timeZone) };
        });
        setSlots(starts);
        setDay((shownDay) => (shownDay.startsWith(month) ? shownDay : (starts[0]?.day ?? shownDay)));
      },
      (caught: unknown) => live && setRefusal(errorOf(caught).message),
    );
    return () => {
      live = false;
    };
  }, [client, view, mode, month, today, first, id, token, picked]);
  const open = useMemo(() => new Set((slots ?? []).map((x) => x.day)), [slots]);
  const onDay = (slots ?? []).filter((x) => x.day === day);

  const hourCycle = prefs.hourCycle;
  const weekStart = weekStartOf(view?.country);
  useBusinessWords(view?.country);
  const format = (iso: string, zone: string, withDay: boolean) =>
    new Intl.DateTimeFormat(dateLocale, { timeZone: readableZone(zone), ...(withDay ? { weekday: 'long', day: 'numeric', month: 'long' } : {}), ...clockOptions(hourCycle), timeZoneName: 'short' }).format(new Date(iso));
  const tooLate = shown?.changeUntil !== null && shown?.changeUntil !== undefined && Date.parse(shown.changeUntil) <= Date.now();

  const over = shown !== null && Date.parse(visit?.at(-1)?.end ?? shown.end) <= Date.now();

  const online = /^https?:\/\//.test(view?.where ?? '');
  const bookAgain = view?.link ? (
    <Button asChild variant="primary">
      <a href={view.link} data-testid="booking-manage-again">{t('booking.bookAgain')}</a>
    </Button>
  ) : null;

  const refundLine = view?.rest?.refund ? <p className="w-full text-body text-text" data-testid="booking-manage-refund">{deposit.refund(view.rest)}</p> : null;
  const moneyLine = (money: PaidBack | null) => (view && money ? <p className="w-full text-body text-text" data-testid="booking-manage-money">{deposit.back(money, view.business)}</p> : null);
  const several = view !== null && view.places > 1 && visit === null && view.occurrences.length === 0;
  const byVisit = shown?.paidWithVisit === true;
  const visitStillOn = byVisit && shown !== null && Date.parse(shown.start) > Date.now();
  const mayConfirm = view?.confirm === true && (chosen === null || chosen === view.occurrences[0]);

  const act = async (name: 'calendars.bookings.reschedule' | 'calendars.bookings.cancel' | 'calendars.bookings.confirm', following = false, keepSeats?: number) => {
    if (!client || !view) return;
    setBusy(true);
    setRefusal(null);
    const on = chosen ? { occurrenceDate: chosen.originalDate } : {};
    const shownStart = (first ?? shown ?? view).start;
    const money = keepSeats !== undefined ? view.placeMoney : chosen ? (following ? chosen.moneyFromHere : chosen.money) : view.money;
    const shownRefund = money?.refunded ? { shownRefund: money.amount } : {};
    const showNow = async (why: 'booking.manageTimeChanged' | 'booking.manageRefundChanged') => {
      setRefusal(t(why));
      setView(await client.call('calendars.bookings.manage-get', { id, token }).catch(() => view));
    };
    try {
      if (name === 'calendars.bookings.confirm') {
        const { confirmed } = await client.call(name, { id, token, ...on, shownStart });
        if (confirmed) setDone('confirmed');
        else await showNow('booking.manageTimeChanged');
        return;
      }
      if (name === 'calendars.bookings.reschedule' && slot && first) {
        const offset = Date.parse(view.start) - Date.parse(first.start);
        await client.call(name, { id, token, start: new Date(Date.parse(slot.start) + offset).toISOString() });
        setView(await client.call('calendars.bookings.manage-get', { id, token }));
      } else if (name === 'calendars.bookings.reschedule' && slot) {
        const moved = await client.call(name, { id, token, start: slot.start, ...on });
        const now = chosen ? moved.occurrences.find((o) => o.originalDate === chosen.originalDate) : null;
        const start = now?.start ?? moved.start;
        const end = now?.end ?? moved.end;
        setView({ ...view, start, end, occurrences: view.occurrences.map((o) => (o.originalDate === chosen?.originalDate ? { ...o, start, end } : o)) });
      } else if (keepSeats !== undefined) {
        await client.call('calendars.bookings.cancel', { id, token, keepSeats, shownStart, ...shownRefund });
        setView(await client.call('calendars.bookings.manage-get', { id, token }));
        setMode('view');
        setDone('fewer');
        return;
      } else await client.call('calendars.bookings.cancel', { id, token, ...on, shownStart, ...shownRefund, ...(following && chosen ? { scope: 'following' as const } : {}) });
      setDone(name === 'calendars.bookings.cancel' ? (following ? 'following' : 'cancelled') : 'moved');
    } catch (caught) {
      if (errorOf(caught).fieldMessage('shownStart')) return await showNow('booking.manageTimeChanged');
      if (errorOf(caught).fieldMessage('shownRefund')) return await showNow('booking.manageRefundChanged');
      setRefusal(errorOf(caught).message);
      const now = await client.call('calendars.bookings.manage-get', { id, token }).catch(() => null);
      if (now) {
        setView(now);
        if (chosen && !now.occurrences.some((o) => o.originalDate === chosen.originalDate)) {
          setPicked(now.occurrences[0]?.originalDate ?? null);
          setMode('view');
        }
      }
    } finally {
      setBusy(false);
    }
  };

  return (
    <div className="min-h-dvh bg-bg px-4 py-10" data-testid="booking-manage-page">
      <main className="mx-auto flex max-w-4xl flex-col rounded-lg border border-border bg-surface md:flex-row">
        {error ? (
          <div className="flex-1 p-6">
            <Notice tone="danger" title={t('booking.manageUnavailable')} description={error} />
          </div>
        ) : null}
        {!view && !error ? (
          <div className="flex-1 p-6">
            <Skeleton className="h-40 w-full" />
          </div>
        ) : null}
        {view && justBooked && !view.cancelled ? (
          <Booked client={client} id={id} token={token} view={bookedView(view)} manage={window.location.pathname} />
        ) : view ? (
          <>
            <aside className="flex flex-col gap-4 border-b border-border p-6 md:w-72 md:shrink-0 md:border-e md:border-b-0" aria-label={t('booking.about')}>
              <span className="-mb-3 text-small text-text-muted">{view.business}</span>
              <h1 className="text-title-md text-text">{visit ? t('booking.manageVisit') : view.calendar}</h1>
              <ul className="flex flex-col gap-2 text-body text-text-secondary">
                <li className="flex items-start gap-2 text-text">
                  <Icon icon={CalendarCheck} size="sm" className="mt-0.5 text-text-muted" />
                  <span data-testid="booking-manage-when">{format(first?.start ?? shown?.start ?? view.start, view.timeZone, true)}</span>
                </li>
                {view.where ? (
                  <li className="flex items-start gap-2" data-testid="booking-manage-where">
                    <Icon icon={online ? Video : MapPin} size="sm" className="mt-0.5 shrink-0 text-text-muted" />
                    {online ? (
                      <a href={view.where} target="_blank" rel="noreferrer" className="min-w-0 break-words text-text-accent hover:underline">
                        {view.where}
                      </a>
                    ) : (
                      <span className="min-w-0 break-words">{view.where}</span>
                    )}
                  </li>
                ) : null}
                {view.bookedFor || view.places > 1 ? (
                  <li className="flex items-start gap-2" data-testid="booking-manage-places">
                    <Icon icon={Users} size="sm" className="mt-0.5 shrink-0 text-text-muted" />
                    <span className="min-w-0 break-words">{[view.bookedFor, view.places > 1 ? t('booking.places', { count: view.places }) : null].filter(Boolean).join(' · ')}</span>
                  </li>
                ) : null}
                {view.who ? (
                  <li className="flex items-start gap-2" data-testid="booking-manage-who">
                    <Icon icon={UserRound} size="sm" className="mt-0.5 shrink-0 text-text-muted" />
                    <span className="min-w-0 break-words">{view.who}</span>
                  </li>
                ) : null}
                {view.resource ? (
                  <li className="flex items-start gap-2" data-testid="booking-manage-resource">
                    <Icon icon={Tag} size="sm" className="mt-0.5 shrink-0 text-text-muted" />
                    <span className="min-w-0 break-words">{view.resource}</span>
                  </li>
                ) : null}
                <li className="flex items-center gap-2">
                  <Icon icon={Globe} size="sm" className="text-text-muted" />
                  <span className="min-w-0 truncate">{zoneCity(readableZone(view.timeZone))}</span>
                </li>
              </ul>
              {visit ? (
                <div className="flex flex-col gap-2">
                  <ul className="flex flex-col gap-2 text-body" data-testid="booking-manage-visit">
                    {visit.map((v) => (
                      <li key={`${v.calendarId}-${v.start}`} className="flex flex-col" data-testid="booking-manage-service">
                        <span className="text-text">{v.calendar}</span>
                        <span className="text-text-secondary">{format(v.start, view.timeZone, false)}</span>
                      </li>
                    ))}
                  </ul>
                  <p className="text-small text-text-muted">{t('booking.manageVisitTogether')}</p>
                </div>
              ) : null}
              {view.occurrences.length > 1 && done === null ? (
                <fieldset className="flex min-w-0 flex-col gap-2" data-testid="booking-manage-occurrences">
                  <legend className="mb-1 text-small text-text-muted">{t('booking.managePick')}</legend>
                  <div className="flex max-h-72 min-w-0 flex-col gap-1 overflow-y-auto" role="radiogroup" aria-label={t('booking.managePick')}>
                    {view.occurrences.map((o) => (
                      <Button
                        key={o.originalDate}
                        role="radio"
                        aria-checked={o.originalDate === picked}
                        variant={o.originalDate === picked ? 'primary' : 'secondary'}
                        className="h-auto w-full min-w-0 justify-start whitespace-normal py-2 text-start leading-normal"
                        onClick={() => {
                          setPicked(o.originalDate);
                          const own = dateOf(Date.parse(o.start), view.timeZone);
                          setDay(own);
                          setMonth(own.slice(0, 7));
                          setMode('view');
                          setSlot(null);
                          setRefusal(null);
                        }}
                        data-testid="booking-manage-occurrence"
                      >
                        {format(o.start, view.timeZone, true)}
                      </Button>
                    ))}
                  </div>
                </fieldset>
              ) : null}
            </aside>
            <section className="flex min-w-0 flex-1 flex-col gap-4 p-6">
            {refusal ? <Notice tone="danger" title={t('booking.manageRefused')} description={refusal} /> : null}
            {done ? (
              <div className="flex flex-col items-center gap-2 py-6 text-center" role="status" data-testid="booking-manage-done">
                <Icon icon={CalendarCheck} size="md" className="text-success" />
                <h2 className="text-title-sm text-text">
                  {t(done === 'confirmed' ? 'booking.manageConfirmed' : done === 'fewer' ? 'booking.managePlaceBack' : done === 'moved' ? (visit ? 'booking.manageVisitMoved' : 'booking.manageMoved') : done === 'following' ? 'booking.manageWereCancelled' : visit ? 'booking.manageVisitCancelled' : 'booking.manageWasCancelled')}
                </h2>
                {done === 'fewer' && view.places > 1 ? <Button onClick={() => setDone(null)}>{t('booking.manageChangeMore')}</Button> : done === 'moved' || done === 'confirmed' || done === 'fewer' ? null : bookAgain}
              </div>
            ) : view.cancelled ? (
              <div className="flex flex-col items-center gap-2 py-6 text-center">
                <h2 className="text-title-sm text-text">{t('booking.manageCancelled')}</h2>
                {bookAgain}
              </div>
            ) : over ? (
              <div className="flex flex-col items-center gap-2 py-6 text-center" data-testid="booking-manage-over">
                <h2 className="text-title-sm text-text">{t('booking.manageOver')}</h2>
                {bookAgain}
              </div>
            ) : tooLate && !visitStillOn && !mayConfirm ? (
              <>
                {view.rest?.refund?.until ? refundLine : null}
                <Notice tone="info" title={t('booking.manageTooLate', { until: format(shown?.changeUntil ?? view.start, view.timeZone, true) })} />
              </>
            ) : mode === 'view' ? (
              <div className="flex flex-wrap gap-2">
                {refundLine}
                {mayConfirm ? (
                  <Button variant="primary" disabled={busy} onClick={() => void act('calendars.bookings.confirm')} data-testid="booking-manage-confirm">
                    {t('booking.manageConfirm')}
                  </Button>
                ) : null}
                {tooLate ? null : (
                  <Button variant={mayConfirm ? 'secondary' : 'primary'} onClick={() => setMode('change')} data-testid="booking-manage-change">
                    {t('booking.manageChange')}
                  </Button>
                )}
                {tooLate && !visitStillOn ? null : (
                  <Button variant="danger" onClick={() => setMode('cancel')} data-testid="booking-manage-cancel">
                    {t(visit ? 'booking.manageCancelVisit' : 'booking.manageCancel')}
                  </Button>
                )}
              </div>
            ) : mode === 'cancel' ? (
              <div className="flex flex-wrap gap-2" data-testid="booking-manage-cancel-ask">
                <h2 className="w-full text-title-sm text-text">{t(visit ? 'booking.cancelVisitAsk' : 'portal.m.book.cancelTitle')}</h2>
                {byVisit ? <p className="w-full text-body text-text">{t(tooLate ? 'portal.m.book.visitUsed' : 'portal.m.book.visitBack')}</p> : null}
                {several ? (
                  <>
                    {moneyLine(view.placeMoney)}
                    <Button variant="secondary" disabled={busy} onClick={() => void act('calendars.bookings.cancel', false, view.places - 1)} data-testid="booking-manage-place-back">
                      {t('booking.manageGiveBack')}
                    </Button>
                  </>
                ) : null}
                {moneyLine(chosen ? chosen.money : view.money)}
                <Button variant="danger" disabled={busy} onClick={() => void act('calendars.bookings.cancel')} data-testid="booking-manage-cancel-confirm">
                  {several ? t('booking.manageCancelPlaces', { count: view.places }) : t(chosen ? 'booking.manageCancelThis' : 'booking.manageCancelSure')}
                </Button>
                {chosen?.moneyFromHere?.refunded ? moneyLine(chosen.moneyFromHere) : null}
                {chosen ? (
                  <Button variant="danger" disabled={busy} onClick={() => void act('calendars.bookings.cancel', true)} data-testid="booking-manage-cancel-following">
                    {t('booking.manageCancelFollowing')}
                  </Button>
                ) : null}
                <Button onClick={() => setMode('view')}>{t('booking.manageKeep')}</Button>
              </div>
            ) : (
              <div className="flex flex-col gap-3" data-testid="booking-manage-change-form">
                <div className="flex flex-col gap-6 md:flex-row">
                  <div className="min-w-0 flex-1">
                    <MonthPicker
                      month={month}
                      onMonthChange={(m) => {
                        setMonth(m);
                        setSlot(null);
                      }}
                      value={day || null}
                      onSelect={(d) => {
                        setDay(d);
                        setSlot(null);
                      }}
                      locale={dateLocale}
                      {...(weekStart === null ? {} : { weekStart })}
                      today={today}
                      min={today}
                      marked={open}
                      loading={slots === null}
                      isDisabled={(d) => slots !== null && !open.has(d)}
                      labels={{ previous: t('booking.earlierMonth'), next: t('booking.laterMonth'), marked: t('booking.hasTimes') }}
                    />
                  </div>
                  <div className="flex flex-col gap-2 md:w-48 md:shrink-0">
                    {slots === null ? <Skeleton className="h-40 w-full" /> : null}
                    {slots !== null && onDay.length === 0 ? <p className="text-body text-text-muted">{slots.length === 0 ? t('booking.noneThisMonth') : t('booking.noneThisDay')}</p> : null}
                    <div className="flex max-h-80 flex-col gap-2 overflow-y-auto pe-1" role="listbox" aria-label={t('booking.times')}>
                      {onDay.map((x) => (
                        <Button key={x.start} role="option" aria-selected={slot?.start === x.start} variant={slot?.start === x.start ? 'primary' : 'secondary'} onClick={() => setSlot(x)} data-testid="booking-manage-slot">
                          {format(x.start, view.timeZone, false)}
                        </Button>
                      ))}
                    </div>
                  </div>
                </div>
                <div className="flex flex-wrap gap-2">
                  <Button variant="primary" className="h-auto min-h-control max-w-full whitespace-normal py-2" disabled={busy || slot === null} onClick={() => void act('calendars.bookings.reschedule')} data-testid="booking-manage-move">
                    {slot ? t('booking.manageMove', { time: format(slot.start, view.timeZone, true) }) : t('booking.manageChange')}
                  </Button>
                  <Button onClick={() => setMode('view')}>{t('booking.manageKeep')}</Button>
                </div>
              </div>
            )}
            </section>
          </>
        ) : null}
      </main>
    </div>
  );
}
