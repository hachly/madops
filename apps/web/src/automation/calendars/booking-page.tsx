// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Checkbox, Combobox, Icon, Input, Label, MonthPicker, Notice, Skeleton, cn } from '@mados/ui';
import { LINK_GONE } from '@mados/shared';
import { useNavigate, useParams } from '@tanstack/react-router';
import { ArrowLeft, CalendarCheck, CalendarPlus, Clock, CreditCard, Download, Globe, Plus, X } from 'lucide-react';
import { useEffect, useMemo, useRef, useState, type ReactNode } from 'react';
import { ToolCallError } from '../../api/tools.ts';
import type { ToolInput } from '../../api/tools.generated.ts';
import { useApp } from '../../app-context.tsx';
import { clockOptions, deviceTimeZone } from '../../i18n/format.ts';
import { visitorForLink, type LinkLookup, type VisitorClient } from '../../api/visitor.ts';
import { QuestionsForm, answersToSend, checkAnswers, startingAnswers, type Answers, type Problem } from '../../shared/questions/questions-form.tsx';
import type { FormField as SharedField } from '@mados/shared/form-fields';
import { daysThenHours, instantAt, timeZoneNames, weekStartOf, type LocalDate } from '@mados/shared/local-time';
import { bookingIcs, googleCalendarLink, type BookedEvent } from './booking-ics.ts';
import type { PageView, Slot } from './types.ts';

function todayIn(zone: string): string {
  return new Intl.DateTimeFormat('en-CA', { timeZone: zone, year: 'numeric', month: '2-digit', day: '2-digit' }).format(new Date());
}

function monthEnd(month: string): string {
  const [y = 1970, m = 1] = month.split('-').map(Number);
  return new Date(Date.UTC(y, m, 0)).toISOString().slice(0, 10);
}

function funnelNextStep(): string | null {
  const path = new URLSearchParams(window.location.search).get('next');
  if (!path?.startsWith('/') || window.top === window || !document.referrer) return null;
  try {
    const origin = new URL(document.referrer).origin;
    const url = new URL(path, origin);
    return url.origin === origin ? url.href : null;
  } catch {
    return null;
  }
}

function afterBooking(address: string | null | undefined): string | null {
  if (!address) return null;
  try {
    const url = new URL(address);
    return url.protocol === 'https:' || url.protocol === 'http:' ? url.href : null;
  } catch {
    return null;
  }
}

export function BookingPageScreen() {
  const { slug } = useParams({ strict: false });
  return <BookingPage key={slug} slug={slug ?? ''} />;
}

const addOnKey = (serviceId: string, addOnId: string) => `${serviceId}/${addOnId}`;

function Field({ label, htmlFor, error, className, children }: { label: string; htmlFor: string; error?: string | null; className?: string; children: ReactNode }) {
  return (
    <div className={cn('flex min-w-0 flex-col gap-1.5', className)}>
      <Label htmlFor={htmlFor} className="text-body-medium text-text">
        {label}
      </Label>
      {children}
      {error ? (
        <p role="alert" className="text-small text-danger">
          {error}
        </p>
      ) : null}
    </div>
  );
}

type Step = 'service' | 'time' | 'details' | 'done';

interface PageMoney {
  amountMicros: number;
  currency: string;
}
interface PagePayment {
  price: PageMoney | null;
  deposit: PageMoney | null;
}

const moneyOf = (value: unknown): PageMoney | null => {
  if (!value || typeof value !== 'object') return null;
  const { amountMicros, currency } = value as Record<string, unknown>;
  return typeof amountMicros === 'number' && typeof currency === 'string' ? { amountMicros, currency } : null;
};

function paymentOf(calendar: object | undefined): PagePayment | null {
  const raw = calendar ? (calendar as Record<string, unknown>)['payment'] : null;
  if (!raw || typeof raw !== 'object') return null;
  const price = moneyOf((raw as Record<string, unknown>)['price']);
  const deposit = moneyOf((raw as Record<string, unknown>)['deposit']);
  return price || deposit ? { price, deposit } : null;
}

function takesPayment(calendar: object | undefined): boolean {
  const raw = calendar ? (calendar as Record<string, unknown>)['payment'] : null;
  return typeof raw === 'object' && raw !== null;
}

const NO_FORM: PageView['form'] = { fields: [], consent: null };
interface Guest {
  name: string;
  email: string;
}

async function openPage(slug: string): Promise<(LinkLookup<PageView> & { current: string | null })> {
  if (/^[a-z]-[a-z0-9]{8,40}$/.test(slug)) return { ...(await visitorForLink((c) => c.call('calendars.pages.get', { link: `/book/${slug}` }))), current: null };
  const named = await visitorForLink((c) => c.call('calendars.pages.resolve', { slug }));
  if (named.error) return { ...named, error: named.error.code === 'not_found' ? new ToolCallError({ code: 'not_found', message: LINK_GONE }) : named.error, current: null };
  try {
    return { client: named.client, data: await named.client.call('calendars.pages.get', { link: named.data.link }), error: null, current: named.data.slug };
  } catch (caught) {
    return { client: named.client, data: null, error: caught instanceof ToolCallError ? caught : new ToolCallError({ code: 'internal', message: String(caught) }), current: null };
  }
}

function BookingPage({ slug }: { slug: string }) {
  const { t, prefs, format } = useApp();
  const navigate = useNavigate();
  const [client, setClient] = useState<VisitorClient | null>(null);
  const [page, setPage] = useState<PageView | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [calendarId, setCalendarId] = useState<string | null>(null);
  const [duration, setDuration] = useState<number | null>(null);
  const [zone, setZone] = useState(deviceTimeZone());
  const [month, setMonth] = useState<string | null>(null);
  const [day, setDay] = useState<string | null>(null);
  const [slots, setSlots] = useState<Slot[] | null>(null);
  const [slotsError, setSlotsError] = useState<string | null>(null);
  const [slot, setSlot] = useState<Slot | null>(null);
  const [step, setStep] = useState<Step>('time');
  const [reread, setReread] = useState(0);
  const [person, setPerson] = useState({ firstName: '', lastName: '', email: '', phone: '' });
  const [answers, setAnswers] = useState<Answers>({});
  const [checked, setChecked] = useState<readonly Problem[]>([]);
  const [guests, setGuests] = useState<Guest[]>([]);
  const [consent, setConsent] = useState(false);
  const [refusal, setRefusal] = useState<ToolCallError | null>(null);
  const [busy, setBusy] = useState(false);
  const [booked, setBooked] = useState<{ slot: Slot; manage: string | null; total: PageMoney | null; id: string; token: string | null; place: string | null } | null>(null);
  const [picked, setPicked] = useState<string[]>([]);
  const [addOnKeys, setAddOnKeys] = useState<string[]>([]);

  useEffect(() => {
    if (window.parent === window || !document.referrer) return;
    const take = (event: MessageEvent<unknown>) => {
      if (event.source !== window.parent) return;
      const data = event.data as { type?: unknown; person?: Record<string, unknown> } | null;
      if (data?.type !== 'ps-prefill' || !data.person) return;
      const given = data.person;
      const text = (key: string) => {
        const value = given[key];
        return typeof value === 'string' ? value.slice(0, 200) : '';
      };
      setPerson((now) => ({ firstName: now.firstName || text('firstName'), lastName: now.lastName || text('lastName'), email: now.email || text('email'), phone: now.phone || text('phone') }));
    };
    window.addEventListener('message', take);
    try {
      window.parent.postMessage({ type: 'ps-ready' }, new URL(document.referrer).origin);
    } catch {
    }
    return () => window.removeEventListener('message', take);
  }, []);
  const framed = window.parent !== window;
  const root = useRef<HTMLDivElement>(null);
  useEffect(() => {
    const el = root.current;
    if (!framed || !document.referrer || !el) return;
    let origin: string;
    try {
      origin = new URL(document.referrer).origin;
    } catch {
      return;
    }
    const tell = () => window.parent.postMessage({ type: 'ps-height', height: Math.ceil(el.getBoundingClientRect().height) }, origin);
    const watch = new ResizeObserver(tell);
    watch.observe(el);
    return () => watch.disconnect();
  }, [framed]);

  useEffect(() => {
    let live = true;
    void (async () => {
      try {
        const found = await openPage(slug);
        if (found.error) throw found.error;
        const view = found.data;
        if (!live) return;
        if (found.current !== null && found.current !== slug) void navigate({ href: `/book/${found.current}${window.location.search}${window.location.hash}`, replace: true });
        setClient(found.client);
        setPage(view);
        const first = view.calendars[0];
        setCalendarId(first?.id ?? null);
        setDuration(first?.durations[0] ?? null);
        if (view.menu) setStep('service');
        const shown = view.fixedTimeZone ? view.timeZone : deviceTimeZone();
        setZone(shown);
        setMonth(todayIn(shown).slice(0, 7));
      } catch (caught) {
        if (live) setError(caught instanceof ToolCallError ? caught.message : String(caught));
      }
    })();
    return () => {
      live = false;
    };
  }, [slug, navigate]);

  const business = page?.business ?? '';
  useEffect(() => {
    if (business) document.title = business;
  }, [business]);

  const linkToken = page?.kind === 'link' ? slug : undefined;
  const today = todayIn(zone);

  const menu = page?.menu ?? null;
  const visiting = menu !== null;
  const visit = useMemo(() => (menu ? menu.categories.flatMap((c) => c.services).filter((s, i, all) => picked.includes(s.calendarId) && all.findIndex((x) => x.calendarId === s.calendarId) === i) : []), [menu, picked]);
  const later = useMemo(() => visit.slice(1).map((s) => s.calendarId), [visit]);
  const laterKey = later.join(',');
  const chosen = (serviceId: string, addOnId: string) => addOnKeys.includes(addOnKey(serviceId, addOnId));
  const ownAddOns = calendarId ? addOnKeys.filter((k) => k.startsWith(`${calendarId}/`)).map((k) => k.slice(calendarId.length + 1)) : [];
  const serviceAddOns = visit.map((s) => ({ calendarId: s.calendarId, addOnIds: s.addOns.filter((a) => chosen(s.calendarId, a.id)).map((a) => a.id) }));
  const serviceAddOnsKey = JSON.stringify(serviceAddOns.filter((s) => s.addOnIds.length > 0));
  const ownAddOnsKey = ownAddOns.join(',');
  const choosing = step === 'service';

  useEffect(() => {
    if (!client || !calendarId || !month || choosing) return;
    const from = `${month}-01` < today ? today : `${month}-01`;
    const to = monthEnd(month);
    let live = true;
    setSlots(null);
    setSlotsError(null);
    if (from > to) {
      setSlots([]);
      return;
    }
    client
      .call('calendars.slots.list', {
        calendarId,
        from,
        to,
        timeZone: zone,
        ...(duration && !visiting ? { durationMinutes: duration } : {}),
        ...(laterKey ? { serviceIds: laterKey.split(',') } : {}),
        ...(visiting
          ? serviceAddOnsKey !== '[]'
            ? { serviceAddOns: JSON.parse(serviceAddOnsKey) as { calendarId: string; addOnIds: string[] }[] }
            : {}
          : ownAddOnsKey
            ? { addOnIds: ownAddOnsKey.split(',') }
            : {}),
        ...(linkToken ? { linkToken } : {}),
      })
      .then(
        (out) => {
          if (!live) return;
          setSlots(out.slots);
          setDay((chosen) => (chosen !== null && out.slots.some((s) => s.local.date === chosen) ? chosen : (out.slots[0]?.local.date ?? null)));
        },
        (caught: unknown) => live && setSlotsError(caught instanceof ToolCallError ? caught.message : String(caught)),
      );
    return () => {
      live = false;
    };
  }, [client, calendarId, month, zone, duration, reread, linkToken, today, visiting, laterKey, serviceAddOnsKey, ownAddOnsKey, choosing]);

  const open = useMemo(() => new Set((slots ?? []).map((s) => s.local.date)), [slots]);
  const dayLabel = (date: string) => new Intl.DateTimeFormat(prefs.dateLocale, { timeZone: 'UTC', weekday: 'long', day: 'numeric', month: 'long' }).format(new Date(`${date}T00:00:00Z`));
  const hourCycle = prefs.hourCycle;
  const weekStart = weekStartOf(page?.country);
  const slotTime = (s: Slot) => new Intl.DateTimeFormat(prefs.dateLocale, { timeZone: zone, ...clockOptions(hourCycle) }).format(new Date(s.start));
  const onDay = (date: string) => (slots ?? []).filter((s) => s.local.date === date);
  const zones = useMemo(() => timeZoneNames(zone).map((z) => ({ id: z, label: z.replace(/_/g, ' ') })), [zone]);

  const calendar = page?.calendars.find((c) => c.id === calendarId);
  const form = calendar?.form ?? page?.form ?? NO_FORM;
  const rental = visiting ? null : (calendar?.rental ?? null);
  const hours = Math.max(1, Math.round((duration ?? 60) / 60));
  const guestsAllowed = !visiting && calendar?.guests !== false;
  const nameOf = (id: string) => page?.calendars.find((c) => c.id === id)?.name ?? '';
  const minutesOf = (id: string) => page?.calendars.find((c) => c.id === id)?.durations[0] ?? 0;
  const visitMinutes = visit.reduce((n, s) => n + minutesOf(s.calendarId) + s.addOns.filter((a) => chosen(s.calendarId, a.id)).reduce((m, a) => m + a.extraMinutes, 0), 0);
  const payment = paymentOf(calendar);
  const charged = takesPayment(visiting ? page?.calendars.find((c) => c.id === visit[0]?.calendarId) : calendar);
  const totalWords = (m: PageMoney) => t(charged ? 'booking.total' : 'booking.totalNotCharged', { amount: format.micros(m.amountMicros, m.currency) });
  const running = ((): PageMoney | null => {
    let amounts: PageMoney[] = [];
    if (visiting) amounts = visit.flatMap((s) => [s.price, ...s.addOns.filter((a) => chosen(s.calendarId, a.id)).map((a) => a.price)]);
    else if (rental) {
      const extras = rental.addOns.filter((a) => ownAddOns.includes(a.id));
      const start = slot ? Date.parse(slot.start) : instantAt((day ?? today) as LocalDate, '09:00', zone);
      const end = start + ((duration ?? 60) + extras.reduce((n, a) => n + a.extraMinutes, 0)) * 60_000;
      const { days, hours: rest } = daysThenHours(start, end, zone, Boolean(rental.perDay));
      amounts = [{ amountMicros: days * (rental.perDay?.amountMicros ?? 0) + rest * rental.perHour.amountMicros, currency: rental.perHour.currency }, ...extras.map((a) => a.price)];
    }
    const first = amounts[0];
    if (!first || amounts.some((m) => m.currency !== first.currency)) return null;
    return { amountMicros: amounts.reduce((n, m) => n + m.amountMicros, 0), currency: first.currency };
  })();
  const known = page?.kind === 'link' ? (page.contact ?? null) : null;
  const asked = useMemo(() => {
    if (!visiting) return form.fields;
    const seen = new Set<string>();
    return visit.flatMap((s) => page?.calendars.find((c) => c.id === s.calendarId)?.form?.fields ?? []).filter((f) => (seen.has(f.key) ? false : (seen.add(f.key), true)));
  }, [visiting, visit, page, form.fields]);
  const questions = useMemo<SharedField[]>(() => asked.map((f) => ({ type: 'text' as const, ...f })), [asked]);
  const answerPath = (key: string) => `answers.${key}`;
  useEffect(() => {
    setAnswers(startingAnswers(questions, new URLSearchParams(window.location.search)));
    setChecked([]);
  }, [questions]);
  const problems = useMemo<Problem[]>(
    () => [...checked, ...(refusal?.body.fields ?? []).filter((f) => f.path.startsWith('answers.')).map((f) => ({ path: f.path, message: f.message }))],
    [checked, refusal],
  );
  const fieldError = (path: string) => refusal?.fieldMessage(path) ?? null;
  const pickCalendar = (id: string) => {
    const next = page?.calendars.find((c) => c.id === id);
    setCalendarId(id);
    setDuration(next?.durations[0] ?? null);
    setAddOnKeys([]);
    setSlot(null);
    setStep('time');
  };
  const toggleAddOn = (serviceId: string, id: string, on: boolean) => {
    const key = addOnKey(serviceId, id);
    setAddOnKeys((now) => (on ? [...now.filter((x) => x !== key), key] : now.filter((x) => x !== key)));
    setSlot(null);
  };
  const toggleService = (id: string, on: boolean) => {
    setPicked((now) => (on ? [...now.filter((x) => x !== id), id] : now.filter((x) => x !== id)));
    if (!on) setAddOnKeys((now) => now.filter((x) => !x.startsWith(`${id}/`)));
  };
  const toTimes = () => {
    const lead = visit[0];
    if (!lead) return;
    setCalendarId(lead.calendarId);
    setDuration(null);
    setSlot(null);
    setDay(null);
    setStep('time');
  };

  const book = async () => {
    if (!client || !calendarId || !slot) return;
    const missing = checkAnswers(questions, answers, t, answerPath);
    setChecked(missing);
    if (missing.length) {
      document.getElementById(`b-${missing[0]?.path.slice('answers.'.length) ?? ''}`)?.focus();
      return;
    }
    setBusy(true);
    setRefusal(null);
    const filled = answersToSend(questions, answers);
    const invited = guests.map((g) => ({ name: g.name.trim(), email: g.email.trim() })).filter((g) => g.name !== '' || g.email !== '');
    const input: ToolInput<'calendars.bookings.create'> = {
      calendarId,
      start: slot.start,
      timeZone: zone,
      ...(duration && !visiting ? { durationMinutes: duration } : {}),
      ...(visiting ? { services: serviceAddOns } : ownAddOns.length ? { addOnIds: ownAddOns } : {}),
      ...(known ? {} : { person: { firstName: person.firstName.trim(), ...(person.lastName.trim() ? { lastName: person.lastName.trim() } : {}), ...(person.email.trim() ? { email: person.email.trim() } : {}), ...(person.phone.trim() ? { phone: person.phone.trim() } : {}) } }),
      ...(Object.keys(filled).length ? { answers: filled } : {}),
      ...(invited.length && guestsAllowed ? { guests: invited } : {}),
      ...(form.consent ? { consent } : {}),
      ...(linkToken ? { linkToken } : {}),
    };
    try {
      const made = await client.call('calendars.bookings.create', input);
      if (made.checkout) {
        (window.top ?? window).location.href = made.checkout.url;
        return;
      }
      const next = funnelNextStep();
      if (next) {
        (window.top ?? window).location.href = next;
        return;
      }
      const onward = afterBooking(calendar?.redirectUrl);
      if (onward) {
        (window.top ?? window).location.href = onward;
        return;
      }
      setBooked({
        slot,
        manage: made.selfService?.link ?? null,
        total: rental ? made.total : null,
        id: made.id,
        token: made.selfService?.token ?? null,
        place: made.location.kind === 'address' ? made.location.address : null,
      });
      setStep('done');
    } catch (caught) {
      const failure = caught instanceof ToolCallError ? caught : new ToolCallError({ code: 'internal', message: String(caught) });
      setRefusal(failure);
      if (failure.fieldMessage('start') !== null || failure.fieldMessage('local') !== null || failure.fieldMessage('seats') !== null) {
        setSlot(null);
        setStep('time');
        setReread((n) => n + 1);
      }
    } finally {
      setBusy(false);
    }
  };

  const eventOf = (b: NonNullable<typeof booked>): BookedEvent => ({ uid: b.id, start: b.slot.start, end: b.slot.end, title: visiting ? t('booking.menu.title') : (calendar?.name ?? ''), business: page?.business ?? '', place: b.place, now: new Date().toISOString() });
  const icsHref = (b: NonNullable<typeof booked>) => `data:text/calendar;charset=utf-8,${encodeURIComponent(bookingIcs(eventOf(b)))}`;
  const saveIcs = async (b: NonNullable<typeof booked>, token: string, visitor: VisitorClient) => {
    const place = await visitor.call('calendars.bookings.manage-get', { id: b.id, token }).then(
      (now) => now.where,
      () => b.place,
    );
    setBooked((shown) => (shown?.id === b.id ? { ...shown, place } : shown));
    const file = document.createElement('a');
    file.href = icsHref({ ...b, place });
    file.download = 'appointment.ics';
    document.body.append(file);
    file.click();
    file.remove();
  };

  return (
    <div ref={root} className={framed ? 'bg-surface' : 'min-h-dvh bg-bg px-4 py-6 md:py-12'} data-testid="booking-page">
      <main className={cn('mx-auto max-w-5xl bg-surface', !framed && 'rounded-lg border border-border')}>
        {error ? (
          <div className="p-6">
            <Notice tone="danger" title={t('booking.unavailable')} description={error} />
          </div>
        ) : null}
        {!page && !error ? (
          <div className="flex flex-col gap-3 p-6" aria-busy="true">
            <Skeleton className="h-8 w-64" />
            <Skeleton className="h-64 w-full" />
          </div>
        ) : null}
        {page && !page.available ? (
          <div className="p-6">
            <Notice tone="warning" title={t('booking.unavailable')} description={page.message ?? ''} />
          </div>
        ) : null}
        {page && page.available ? (
          <div className="flex flex-col md:flex-row">
            <aside className="flex flex-col gap-4 border-b border-border p-6 md:w-72 md:shrink-0 md:border-e md:border-b-0" aria-label={t('booking.about')}>
              <div className="flex flex-col gap-1">
                <span className="text-small text-text-muted">{page.business}</span>
                <h1 className="text-title-md text-text" data-testid="booking-calendar-name">
                  {visiting ? t('booking.menu.title') : (calendar?.name ?? '')}
                </h1>
                {!visiting && calendar?.description ? (
                  <p className="whitespace-pre-line pt-1 text-body text-text-secondary" data-testid="booking-calendar-description">
                    {calendar.description}
                  </p>
                ) : null}
              </div>
              {visiting && visit.length > 0 ? (
                <ul className="flex flex-col gap-2 text-body text-text" aria-label={t('booking.menu.chosen')} data-testid="booking-visit">
                  {visit.map((s) => (
                    <li key={s.calendarId} className="flex flex-col gap-0.5">
                      <span className="flex items-baseline justify-between gap-3">
                        <span className="min-w-0">{nameOf(s.calendarId)}</span>
                        <span className="shrink-0 tabular-nums">{format.micros(s.price.amountMicros, s.price.currency)}</span>
                      </span>
                      {s.addOns.filter((a) => chosen(s.calendarId, a.id)).map((a) => (
                        <span key={a.id} className="flex items-baseline justify-between gap-3 text-small text-text-secondary">
                          <span className="min-w-0">{a.name}</span>
                          <span className="shrink-0 tabular-nums">{format.micros(a.price.amountMicros, a.price.currency)}</span>
                        </span>
                      ))}
                    </li>
                  ))}
                  {running ? (
                    <li className="flex items-baseline justify-between gap-3 border-t border-border pt-2 text-body-medium" data-testid="booking-running-total">
                      {totalWords(running)}
                    </li>
                  ) : null}
                </ul>
              ) : null}
              {page.calendars.length > 1 && step !== 'done' && !visiting ? (
                <div className="flex flex-col gap-1.5" role="group" aria-label={t('booking.service')}>
                  {page.calendars.map((c) => (
                    <Button key={c.id} size="sm" className="justify-start" variant={c.id === calendarId ? 'primary' : 'secondary'} aria-pressed={c.id === calendarId} onClick={() => pickCalendar(c.id)} data-testid="booking-service">
                      {c.name}
                    </Button>
                  ))}
                </div>
              ) : null}
              <ul className="flex flex-col gap-2 text-body text-text-secondary">
                {visiting ? (
                  visitMinutes > 0 ? (
                    <li className="flex items-center gap-2">
                      <Icon icon={Clock} size="sm" className="text-text-muted" />
                      {t('booking.minutes', { count: visitMinutes })}
                    </li>
                  ) : null
                ) : rental ? (
                  <li className="flex flex-col gap-1.5" data-testid="booking-rental">
                    <span className="flex items-center gap-2">
                      <Icon icon={Clock} size="sm" className="text-text-muted" />
                      {step === 'time' ? <Label htmlFor="booking-hours">{t('booking.rental.hours')}</Label> : t('booking.rental.hoursChosen', { count: hours })}
                    </span>
                    {step === 'time' ? (
                      <Input
                        id="booking-hours"
                        type="number"
                        min={1}
                        max={168}
                        step={1}
                        className="w-24"
                        value={hours}
                        onChange={(e) => {
                          setDuration(Math.min(168, Math.max(1, Math.round(Number(e.target.value) || 1))) * 60);
                          setSlot(null);
                        }}
                        data-testid="booking-hours"
                      />
                    ) : null}
                    <span className="flex items-start gap-2 text-text" data-testid="booking-rental-rates">
                      <Icon icon={CreditCard} size="sm" className="mt-0.5 text-text-muted" />
                      {rental.perDay
                        ? t('booking.rental.rates', { hour: format.micros(rental.perHour.amountMicros, rental.perHour.currency), day: format.micros(rental.perDay.amountMicros, rental.perDay.currency) })
                        : t('booking.rental.rate', { hour: format.micros(rental.perHour.amountMicros, rental.perHour.currency) })}
                    </span>
                    {rental.addOns.length > 0 ? (
                      <span className="flex flex-col gap-1.5 pt-1" role="group" aria-label={t('booking.addOns')}>
                        {rental.addOns.map((a) => (
                          <span key={a.id} className="flex items-start gap-2">
                            <Checkbox id={`b-addon-${a.id}`} aria-labelledby={`b-addon-${a.id}-label`} checked={ownAddOns.includes(a.id)} disabled={step !== 'time' || !calendarId} onCheckedChange={(on) => calendarId && toggleAddOn(calendarId, a.id, on === true)} data-testid="booking-addon" />
                            <Label id={`b-addon-${a.id}-label`} htmlFor={`b-addon-${a.id}`} className="flex min-w-0 flex-1 items-baseline justify-between gap-3 text-body text-text">
                              <span className="min-w-0">{a.name}</span>
                              <span className="shrink-0 tabular-nums">{format.micros(a.price.amountMicros, a.price.currency)}</span>
                            </Label>
                          </span>
                        ))}
                      </span>
                    ) : null}
                    {running && step !== 'done' ? (
                      <span className="flex items-start gap-2 border-t border-border pt-2 text-body-medium text-text" data-testid="booking-running-total">
                        {totalWords(running)}
                      </span>
                    ) : null}
                  </li>
                ) : calendar && calendar.durations.length > 1 && step === 'time' ? (
                  <li className="flex flex-col gap-1.5">
                    <span className="flex items-center gap-2">
                      <Icon icon={Clock} size="sm" className="text-text-muted" />
                      {t('booking.length')}
                    </span>
                    <span className="flex flex-wrap gap-1.5" role="group" aria-label={t('booking.length')}>
                      {calendar.durations.map((d) => (
                        <Button key={d} size="sm" variant={d === duration ? 'primary' : 'secondary'} aria-pressed={d === duration} onClick={() => { setDuration(d); setSlot(null); }} data-testid="booking-duration">
                          {t('booking.minutes', { count: d })}
                        </Button>
                      ))}
                    </span>
                  </li>
                ) : duration ? (
                  <li className="flex items-center gap-2">
                    <Icon icon={Clock} size="sm" className="text-text-muted" />
                    {t('booking.minutes', { count: duration })}
                  </li>
                ) : null}
                {payment && !visiting && !rental ? (
                  <li className="flex items-start gap-2 text-text" data-testid="booking-price">
                    <Icon icon={CreditCard} size="sm" className="mt-0.5 text-text-muted" />
                    <span>
                      {payment.deposit && payment.price && payment.deposit.amountMicros < payment.price.amountMicros
                        ? t('booking.depositThenRest', {
                            deposit: format.micros(payment.deposit.amountMicros, payment.deposit.currency),
                            rest: format.micros(payment.price.amountMicros - payment.deposit.amountMicros, payment.price.currency),
                          })
                        : payment.price
                          ? format.micros(payment.price.amountMicros, payment.price.currency)
                          : payment.deposit
                            ? t('booking.depositOnly', { deposit: format.micros(payment.deposit.amountMicros, payment.deposit.currency) })
                            : null}
                    </span>
                  </li>
                ) : null}
                {step !== 'time' || page.fixedTimeZone ? (
                  <li className="flex items-center gap-2" data-testid="booking-zone-line">
                    <Icon icon={Globe} size="sm" className="text-text-muted" />
                    <span className="min-w-0 truncate">{zone.replace(/_/g, ' ')}</span>
                  </li>
                ) : null}
                {slot ? (
                  <li className="flex items-start gap-2 text-text" data-testid="booking-chosen">
                    <Icon icon={CalendarCheck} size="sm" className="mt-0.5 text-text-muted" />
                    <span>
                      {dayLabel(slot.local.date)}
                      <br />
                      {slotTime(slot)}
                    </span>
                  </li>
                ) : null}
              </ul>
            </aside>

            <section className="flex min-w-0 flex-1 flex-col gap-4 p-6">
              {step === 'service' && menu ? (
                <div className="flex max-w-xl flex-col gap-5" data-testid="booking-menu">
                  <h2 className="text-heading text-text">{t('booking.menu.pick')}</h2>
                  {menu.categories.map((category) => (
                    <section key={category.name} className="flex flex-col gap-2" aria-label={category.name} data-testid="booking-menu-category">
                      <h3 className="text-body-medium text-text-secondary">{category.name}</h3>
                      <ul className="flex flex-col divide-y divide-border border-y border-border">
                        {category.services.map((service) => {
                          const on = picked.includes(service.calendarId);
                          return (
                            <li key={service.calendarId} className="flex flex-col gap-2 py-3" data-testid="booking-menu-service" data-name={nameOf(service.calendarId)}>
                              <div className="flex items-start gap-3">
                                <Checkbox id={`b-service-${service.calendarId}`} aria-labelledby={`b-service-${service.calendarId}-label`} checked={on} onCheckedChange={(next) => toggleService(service.calendarId, next === true)} className="mt-0.5" />
                                <Label id={`b-service-${service.calendarId}-label`} htmlFor={`b-service-${service.calendarId}`} className="flex min-w-0 flex-1 flex-col gap-0.5">
                                  <span className="flex items-baseline justify-between gap-3 text-body-medium text-text">
                                    <span className="min-w-0">{nameOf(service.calendarId)}</span>
                                    <span className="shrink-0 tabular-nums" data-testid="booking-menu-price">{format.micros(service.price.amountMicros, service.price.currency)}</span>
                                  </span>
                                  <span className="text-small text-text-muted">{t('booking.minutes', { count: minutesOf(service.calendarId) })}</span>
                                </Label>
                              </div>
                              {on && service.addOns.length > 0 ? (
                                <div className="ms-7 flex flex-col gap-1.5" role="group" aria-label={t('booking.addOns')}>
                                  {service.addOns.map((a) => (
                                    <div key={a.id} className="flex items-start gap-2">
                                      <Checkbox id={`b-addon-${service.calendarId}-${a.id}`} aria-labelledby={`b-addon-${service.calendarId}-${a.id}-label`} checked={chosen(service.calendarId, a.id)} onCheckedChange={(next) => toggleAddOn(service.calendarId, a.id, next === true)} data-testid="booking-addon" />
                                      <Label id={`b-addon-${service.calendarId}-${a.id}-label`} htmlFor={`b-addon-${service.calendarId}-${a.id}`} className="flex min-w-0 flex-1 items-baseline justify-between gap-3 text-body text-text-secondary">
                                        <span className="min-w-0">
                                          {a.name}
                                          {a.extraMinutes > 0 ? <span className="text-text-muted">{` · ${t('booking.extraMinutes', { count: a.extraMinutes })}`}</span> : null}
                                        </span>
                                        <span className="shrink-0 tabular-nums">{format.micros(a.price.amountMicros, a.price.currency)}</span>
                                      </Label>
                                    </div>
                                  ))}
                                </div>
                              ) : null}
                            </li>
                          );
                        })}
                      </ul>
                    </section>
                  ))}
                  <Button variant="primary" size="lg" className="self-start" disabled={visit.length === 0} onClick={toTimes} data-testid="booking-menu-continue">
                    {t('booking.menu.continue')}
                  </Button>
                </div>
              ) : null}

              {step === 'time' && month ? (
                <div className="flex flex-col gap-6 lg:flex-row" aria-label={t('booking.pickTime')}>
                  <div className="flex min-w-0 flex-1 flex-col gap-4">
                    {visiting ? (
                      <Button type="button" variant="ghost" size="sm" className="self-start" onClick={() => setStep('service')} data-testid="booking-menu-back">
                        <Icon icon={ArrowLeft} size="sm" className="rtl:-scale-x-100" />
                        {t('booking.menu.change')}
                      </Button>
                    ) : null}
                    <h2 className="text-heading text-text">{t('booking.pickTime')}</h2>
                    {refusal && (refusal.fieldMessage('start') !== null || refusal.fieldMessage('local') !== null || refusal.fieldMessage('seats') !== null) ? (
                      <Notice tone="danger" title={t('booking.refused')} description={refusal.message} data-testid="booking-time-refused" />
                    ) : null}
                    <MonthPicker
                      month={month}
                      onMonthChange={(m) => {
                        setMonth(m);
                        setDay(null);
                        setSlot(null);
                      }}
                      value={day}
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
                    {page.fixedTimeZone ? null : (
                      <Field label={t('booking.zone')} htmlFor="booking-zone">
                        <Combobox
                          id="booking-zone"
                          options={zones}
                          value={zone}
                          valueLabel={zone.replace(/_/g, ' ')}
                          text={{ label: t('booking.zone'), placeholder: t('booking.zone'), search: t('booking.zoneSearch'), empty: t('booking.zoneNone') }}
                          onValueChange={(next) => {
                            if (!next) return;
                            setZone(next);
                            setSlot(null);
                          }}
                        />
                      </Field>
                    )}
                    {slotsError ? <Notice tone="danger" title={t('booking.slotsError')} description={slotsError} /> : null}
                    {slots !== null && slots.length === 0 && !slotsError ? <p className="text-body text-text-muted">{t('booking.noneThisMonth')}</p> : null}
                  </div>
                  <div className="flex flex-col gap-3 lg:w-56 lg:shrink-0">
                    {day ? <h3 className="text-body-medium text-text">{dayLabel(day)}</h3> : null}
                    {slots === null && !slotsError ? <Skeleton className="h-40 w-full" /> : null}
                    {day && onDay(day).length > 0 ? (
                      <div className="flex max-h-96 flex-col gap-2 overflow-y-auto pe-1" role="listbox" aria-label={t('booking.times')} data-testid="booking-slots">
                        {onDay(day).map((s) => (
                          <Button
                            key={s.start}
                            role="option"
                            aria-selected={slot?.start === s.start}
                            variant="secondary"
                            onClick={() => {
                              setSlot(s);
                              setStep('details');
                            }}
                            data-testid="booking-slot"
                          >
                            {slotTime(s)}
                            {s.seatsLeft !== null ? <span className="text-caption text-text-muted tabular-nums" data-testid="booking-seats-left">{t('booking.seatsLeft', { count: s.seatsLeft })}</span> : null}
                          </Button>
                        ))}
                      </div>
                    ) : null}
                  </div>
                </div>
              ) : null}

              {step === 'details' && slot ? (
                <form
                  className="flex max-w-xl flex-col gap-3"
                  aria-label={t('booking.details')}
                  onSubmit={(e) => {
                    e.preventDefault();
                    void book();
                  }}
                >
                  <Button type="button" variant="ghost" size="sm" className="self-start" onClick={() => setStep('time')} data-testid="booking-back">
                    <Icon icon={ArrowLeft} size="sm" className="rtl:-scale-x-100" />
                    {t('booking.back')}
                  </Button>
                  <h2 className="text-heading text-text">{t('booking.details')}</h2>
                  {refusal && !refusal.body.fields?.some((f) => f.path.startsWith('person') || f.path.startsWith('guests') || f.path.startsWith('answers.')) ? <Notice tone="danger" title={t('booking.refused')} description={refusal.message} /> : null}
                  {known ? (
                    <p className="text-body text-text" data-testid="booking-known">
                      {t('booking.bookingAs', { name: known.firstName })}
                    </p>
                  ) : (
                  <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
                    <Field label={t('booking.firstName')} htmlFor="b-first" error={fieldError('person.firstName')}>
                      <Input id="b-first" required autoComplete="given-name" value={person.firstName} onChange={(e) => setPerson({ ...person, firstName: e.target.value })} />
                    </Field>
                    <Field label={t('booking.lastName')} htmlFor="b-last" error={fieldError('person.lastName')}>
                      <Input id="b-last" autoComplete="family-name" value={person.lastName} onChange={(e) => setPerson({ ...person, lastName: e.target.value })} />
                    </Field>
                    <Field label={t('booking.email')} htmlFor="b-email" error={fieldError('person.email')}>
                      <Input id="b-email" type="email" autoComplete="email" value={person.email} onChange={(e) => setPerson({ ...person, email: e.target.value })} />
                    </Field>
                    <Field label={t('booking.phone')} htmlFor="b-phone" error={fieldError('person.phone')}>
                      <Input id="b-phone" type="tel" autoComplete="tel" value={person.phone} onChange={(e) => setPerson({ ...person, phone: e.target.value })} />
                    </Field>
                  </div>
                  )}
                  <QuestionsForm fields={questions} value={answers} onChange={setAnswers} problems={problems} pathOf={answerPath} idPrefix="b" disabled={busy} />
                  {guestsAllowed ? (
                  <div className="flex flex-col gap-2" data-testid="booking-guests">
                    {guests.map((g, i) => (
                      <div key={i} className="flex items-end gap-2">
                        <Field className="flex-1" label={t('booking.guestName')} htmlFor={`b-guest-${i}`} error={fieldError(`guests.${i}.name`)}>
                          <Input id={`b-guest-${i}`} value={g.name} onChange={(e) => setGuests(guests.map((x, j) => (j === i ? { ...x, name: e.target.value } : x)))} />
                        </Field>
                        <Field className="flex-1" label={t('booking.guestEmail')} htmlFor={`b-guest-email-${i}`} error={fieldError(`guests.${i}.email`)}>
                          <Input id={`b-guest-email-${i}`} type="email" value={g.email} onChange={(e) => setGuests(guests.map((x, j) => (j === i ? { ...x, email: e.target.value } : x)))} />
                        </Field>
                        <Button type="button" variant="ghost" size="icon" aria-label={t('booking.removeGuest')} onClick={() => setGuests(guests.filter((_, j) => j !== i))}>
                          <Icon icon={X} size="sm" />
                        </Button>
                      </div>
                    ))}
                    <Button type="button" variant="ghost" size="sm" className="self-start" onClick={() => setGuests([...guests, { name: '', email: '' }])} data-testid="booking-add-guest">
                      <Icon icon={Plus} size="sm" />
                      {t('booking.addGuest')}
                    </Button>
                  </div>
                  ) : null}
                  {form.consent ? (
                    <div className="flex items-start gap-2 py-1">
                      <Checkbox id="b-consent" aria-labelledby="b-consent-label" checked={consent} onCheckedChange={(on) => setConsent(on === true)} />
                      <Label id="b-consent-label" htmlFor="b-consent" className="text-body text-text-secondary">
                        {form.consent.wording}
                      </Label>
                    </div>
                  ) : null}
                  <Button type="submit" variant="primary" size="lg" disabled={busy || (!known && !person.firstName.trim())} className="self-start" data-testid="booking-submit">
                    {payment ? t('booking.toPayment') : t('booking.schedule')}
                  </Button>
                </form>
              ) : null}

              {step === 'done' && booked ? (
                <div className="flex flex-col items-center gap-3 py-10 text-center" role="status" data-testid="booking-confirmed">
                  <Icon icon={CalendarCheck} size="md" className="text-success" />
                  <h2 className="text-title-sm text-text">{t('booking.confirmed')}</h2>
                  {booked.total ? (
                    <p className="text-body text-text" data-testid="booking-total">
                      {totalWords(booked.total)}
                    </p>
                  ) : null}
                  <div className="flex flex-wrap justify-center gap-2 pt-2">
                    <Button asChild variant="secondary">
                      <a href={googleCalendarLink(eventOf(booked))} target="_blank" rel="noreferrer" data-testid="booking-add-google">
                        <Icon icon={CalendarPlus} size="sm" />
                        {t('booking.addGoogle')}
                      </a>
                    </Button>
                    <Button asChild variant="secondary">
                      <a
                        href={icsHref(booked)}
                        download="appointment.ics"
                        onClick={(e) => {
                          if (!booked.token || !client) return;
                          e.preventDefault();
                          void saveIcs(booked, booked.token, client);
                        }}
                        data-testid="booking-add-ics"
                      >
                        <Icon icon={Download} size="sm" />
                        {t('booking.addOther')}
                      </a>
                    </Button>
                  </div>
                  {booked.manage ? (
                    <a href={booked.manage} className="text-body text-text-accent hover:underline" data-testid="booking-manage-link">
                      {t('booking.changeOrCancel')}
                    </a>
                  ) : null}
                </div>
              ) : null}
            </section>
          </div>
        ) : null}
      </main>
    </div>
  );
}
