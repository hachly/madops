// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Icon, MonthPicker, Notice, Skeleton } from '@mados/ui';
import { useParams } from '@tanstack/react-router';
import { CalendarCheck, Globe } from 'lucide-react';
import { useEffect, useMemo, useState } from 'react';
import { ToolCallError } from '../../api/tools.ts';
import { useApp } from '../../app-context.tsx';
import { clockOptions } from '../../i18n/format.ts';
import { visitorForLink, type VisitorClient } from '../../api/visitor.ts';
import { weekStartOf } from '@mados/shared/local-time';

interface Occurrence {
  originalDate: string;
  start: string;
  end: string;
  changeUntil: string | null;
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
  changeUntil: string | null;
  occurrences: Occurrence[];
  visit: { calendarId: string; calendar: string; start: string; end: string }[];
}

interface Slot {
  start: string;
  local: { date: string; time: string };
}

function dayIn(iso: string, zone: string): string {
  return new Intl.DateTimeFormat('en-CA', { timeZone: zone, year: 'numeric', month: '2-digit', day: '2-digit' }).format(new Date(iso));
}

export function BookingManageScreen() {
  const { id, token } = useParams({ strict: false });
  return <BookingManage key={`${id ?? ''}/${token ?? ''}`} id={id ?? ''} token={token ?? ''} />;
}

function BookingManage({ id, token }: { id: string; token: string }) {
  const { t, prefs } = useApp();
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
  const [done, setDone] = useState<'moved' | 'cancelled' | 'following' | null>(null);
  const [picked, setPicked] = useState<string | null>(null);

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
        const own = dayIn(found.data.occurrences[0]?.start ?? found.data.visit[0]?.start ?? found.data.start, found.data.timeZone);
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
  const today = view ? new Intl.DateTimeFormat('en-CA', { timeZone: view.timeZone, year: 'numeric', month: '2-digit', day: '2-digit' }).format(new Date()) : '';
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
    const services = first && visit ? { serviceIds: visit.slice(1).map((v) => v.calendarId), durationMinutes: Math.round((Date.parse(first.end) - Date.parse(first.start)) / 60_000) } : {};
    client.call('calendars.slots.list', { calendarId: first?.calendarId ?? view.calendarId, from, to: last, timeZone: view.timeZone, ...services }).then(
      (out) => {
        if (!live) return;
        setSlots(out.slots);
        setDay((chosen) => (chosen.startsWith(month) ? chosen : (out.slots[0]?.local.date ?? chosen)));
      },
      (caught: unknown) => live && setRefusal(caught instanceof ToolCallError ? caught.message : String(caught)),
    );
    return () => {
      live = false;
    };
  }, [client, view, mode, month, today, first, visit]);
  const open = useMemo(() => new Set((slots ?? []).map((x) => x.local.date)), [slots]);
  const onDay = (slots ?? []).filter((x) => x.local.date === day);

  const hourCycle = prefs.hourCycle;
  const weekStart = weekStartOf(view?.country);
  const format = (iso: string, zone: string, withDay: boolean) =>
    new Intl.DateTimeFormat(prefs.dateLocale, { timeZone: zone, ...(withDay ? { weekday: 'long', day: 'numeric', month: 'long' } : {}), ...clockOptions(hourCycle), timeZoneName: 'short' }).format(new Date(iso));
  const tooLate = shown?.changeUntil !== null && shown?.changeUntil !== undefined && Date.parse(shown.changeUntil) <= Date.now();

  const act = async (name: 'calendars.bookings.reschedule' | 'calendars.bookings.cancel', following = false) => {
    if (!client || !view) return;
    setBusy(true);
    setRefusal(null);
    const on = chosen ? { occurrenceDate: chosen.originalDate } : {};
    try {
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
      } else await client.call('calendars.bookings.cancel', { id, token, ...on, ...(following && chosen ? { scope: 'following' as const } : {}) });
      setDone(name === 'calendars.bookings.cancel' ? (following ? 'following' : 'cancelled') : 'moved');
    } catch (caught) {
      setRefusal(caught instanceof ToolCallError ? caught.message : String(caught));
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
        {view ? (
          <>
            <aside className="flex flex-col gap-4 border-b border-border p-6 md:w-72 md:shrink-0 md:border-e md:border-b-0" aria-label={t('booking.about')}>
              <h1 className="text-title-md text-text">{visit ? t('booking.manageVisit') : view.calendar}</h1>
              <ul className="flex flex-col gap-2 text-body text-text-secondary">
                <li className="flex items-start gap-2 text-text">
                  <Icon icon={CalendarCheck} size="sm" className="mt-0.5 text-text-muted" />
                  <span data-testid="booking-manage-when">{format(first?.start ?? shown?.start ?? view.start, view.timeZone, true)}</span>
                </li>
                <li className="flex items-center gap-2">
                  <Icon icon={Globe} size="sm" className="text-text-muted" />
                  <span className="min-w-0 truncate">{view.timeZone.replace(/_/g, ' ')}</span>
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
              {view.cancelled && done === null ? <Notice tone="warning" title={t('booking.manageCancelled')} /> : null}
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
                          const own = dayIn(o.start, view.timeZone);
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
                  {t(done === 'moved' ? (visit ? 'booking.manageVisitMoved' : 'booking.manageMoved') : done === 'following' ? 'booking.manageWereCancelled' : visit ? 'booking.manageVisitCancelled' : 'booking.manageWasCancelled')}
                </h2>
              </div>
            ) : view.cancelled ? null : tooLate ? (
              <Notice tone="info" title={t('booking.manageTooLate')} />
            ) : mode === 'view' ? (
              <div className="flex flex-wrap gap-2">
                <Button variant="primary" onClick={() => setMode('change')} data-testid="booking-manage-change">
                  {t('booking.manageChange')}
                </Button>
                <Button variant="danger" onClick={() => setMode('cancel')} data-testid="booking-manage-cancel">
                  {t(visit ? 'booking.manageCancelVisit' : 'booking.manageCancel')}
                </Button>
              </div>
            ) : mode === 'cancel' ? (
              <div className="flex flex-wrap gap-2">
                <Button variant="danger" disabled={busy} onClick={() => void act('calendars.bookings.cancel')} data-testid="booking-manage-cancel-confirm">
                  {t(chosen ? 'booking.manageCancelThis' : 'booking.manageCancelSure')}
                </Button>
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
                      locale={prefs.dateLocale}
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
                  <Button variant="primary" className="h-auto min-h-control whitespace-normal py-2" disabled={busy || slot === null} onClick={() => void act('calendars.bookings.reschedule')} data-testid="booking-manage-move">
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
