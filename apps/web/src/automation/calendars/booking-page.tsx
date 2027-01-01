// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { figuresKept } from '@mados/shared/text-direction';
import { Avatar, Button, Checkbox, Combobox, Icon, Input, Label, MonthPicker, Notice, Skeleton, cn } from '@mados/ui';
import { LINK_GONE } from '@mados/shared';
import { useNavigate, useParams } from '@tanstack/react-router';
import { ArrowLeft, CalendarCheck, Clock, CreditCard, Globe, MapPin, Plus, UserRound, UsersRound, X } from 'lucide-react';
import { useEffect, useMemo, useRef, useState, type ReactNode, type RefObject } from 'react';
import { ToolCallError, errorOf } from '../../api/tools.ts';
import type { ToolInput } from '../../api/tools.generated.ts';
import { useApp, useBusinessWords } from '../../app-context.tsx';
import { clockOptions, deviceTimeZone, today as todayIn } from '../../i18n/format.ts';
import { cameFrom, creditReferral, visitorForLink, type LinkLookup, type VisitorClient } from '../../api/visitor.ts';
import { QuestionsForm, answersToSend, checkAnswers, startingAnswers, type Answers, type Problem } from '../../shared/questions/questions-form.tsx';
import type { FormField as SharedField } from '@mados/shared/form-fields';
import { daysThenHours, instantAt, readableZone, weekStartOf, type LocalDate } from '@mados/shared/local-time';
import { useVisitWords } from '../../shared/visits.tsx';
import { zoneCity, zoneOptions } from '../../shared/zone-picker.tsx';
import { WITH } from './custom-link.tsx';
import type { PageView, Slot } from './types.ts';
import { Booked, NO_PLACE, PlaceChoice, bookedView, placeName, placeToSend, usePriceWords, type BookedView } from './visitor-parts.tsx';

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

function Waiting({ waiting, busy, refusal, heading, onBook, onLeave }: { waiting: NonNullable<PageView['waiting']>; busy: boolean; refusal: string | null; heading: RefObject<HTMLHeadingElement | null>; onBook: () => void; onLeave: () => void }) {
  const { t, format } = useApp();
  const held = waiting.held;
  const payUrl = held?.payUrl;
  const title = held ? 'booking.waiting.held' : waiting.open ? 'booking.waiting.open' : waiting.told ? 'booking.waiting.taken' : 'booking.waiting.on';
  const hint = held ? (held.until === null ? null : t('booking.waiting.heldHint', { time: format.time(new Date(held.until)) })) : waiting.open ? t('booking.waiting.openHint') : t('booking.waiting.number', { number: format.number(waiting.number ?? 1) });
  return (
    <div className="flex max-w-xl flex-col gap-4" data-testid="booking-waiting">
      <div className="flex flex-col gap-1">
        <h2 ref={heading} tabIndex={-1} className="text-heading text-text outline-none">
          {t(title)}
        </h2>
        {hint === null ? null : <p className="text-body text-text-secondary">{hint}</p>}
      </div>
      {refusal ? <Notice tone="danger" title={t('booking.waiting.refused')} description={refusal} /> : null}
      <div className="flex flex-wrap gap-2">
        {waiting.open ? (
          <Button variant="primary" size="lg" disabled={busy} onClick={onBook} data-testid="booking-waiting-book">
            {t('booking.waiting.book')}
          </Button>
        ) : null}
        {payUrl ? (
          <Button variant="primary" size="lg" onClick={() => ((window.top ?? window).location.href = payUrl)} data-testid="booking-waiting-pay">
            {t('booking.waiting.pay')}
          </Button>
        ) : null}
        {held ? null : (
          <Button variant={waiting.open ? 'ghost' : 'secondary'} size={waiting.open ? 'lg' : 'md'} disabled={busy} onClick={onLeave} data-testid="booking-waiting-leave">
            {t('booking.waiting.leave')}
          </Button>
        )}
      </div>
    </div>
  );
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

type Step = 'service' | 'time' | 'details' | 'waiting' | 'done';

interface PageMoney {
  amountMicros: number;
  currency: string;
}
interface PagePayment {
  price: PageMoney | null;
  deposit: PageMoney | null;
  restHoursBefore: number | null;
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
  const hours = (raw as Record<string, unknown>)['restHoursBefore'];
  return price || deposit ? { price, deposit, restHoursBefore: typeof hours === 'number' ? hours : null } : null;
}

function timesPlaces(payment: ReturnType<typeof paymentOf>, places: number): ReturnType<typeof paymentOf> {
  const times = (m: PageMoney | null) => (m ? { ...m, amountMicros: m.amountMicros * places } : null);
  return payment ? { ...payment, price: times(payment.price), deposit: times(payment.deposit) } : null;
}

function takesPayment(calendar: object | undefined): boolean {
  const raw = calendar ? (calendar as Record<string, unknown>)['payment'] : null;
  return typeof raw === 'object' && raw !== null;
}

function waitedSlot(waiting: NonNullable<PageView['waiting']>, zone: string): Slot {
  const part = (options: Intl.DateTimeFormatOptions, locale: string) => new Intl.DateTimeFormat(locale, { timeZone: readableZone(zone), ...options }).format(new Date(waiting.start));
  const local = { date: part({ year: 'numeric', month: '2-digit', day: '2-digit' }, 'en-CA'), time: part({ hour: '2-digit', minute: '2-digit', hourCycle: 'h23' }, 'en-GB'), offset: '' };
  return { start: waiting.start, end: waiting.end, local, label: '', seatsLeft: null, userIds: [], resourceIds: [] };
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
    return { client: named.client, data: null, error: errorOf(caught), current: null };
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
  const [askedFor, setAskedFor] = useState(() => new URLSearchParams(window.location.search).get(WITH));
  const [ownZone, setOwnZone] = useState(deviceTimeZone());
  const [month, setMonth] = useState<string | null>(null);
  const [day, setDay] = useState<string | null>(null);
  const [slots, setSlots] = useState<Slot[] | null>(null);
  const [slotsError, setSlotsError] = useState<string | null>(null);
  const [slot, setSlot] = useState<Slot | null>(null);
  const [step, setStep] = useState<Step>('time');
  const moved = useRef(false);
  const heading = useRef<HTMLHeadingElement>(null);
  const go = (next: Step) => {
    moved.current = true;
    setStep(next);
  };
  useEffect(() => {
    if (moved.current) heading.current?.focus();
  }, [step]);
  const [reread, setReread] = useState(0);
  const [person, setPerson] = useState({ firstName: '', lastName: '', email: '', phone: '' });
  const [answers, setAnswers] = useState<Answers>({});
  const [checked, setChecked] = useState<readonly Problem[]>([]);
  const [guests, setGuests] = useState<Guest[]>([]);
  const [wanted, setWanted] = useState(1);
  const [consent, setConsent] = useState(false);
  const [refusal, setRefusal] = useState<ToolCallError | null>(null);
  const [busy, setBusy] = useState(false);
  const [booked, setBooked] = useState<{ id: string; token: string | null; manage: string | null; total: PageMoney | null; visits: { left: number | null; until: string | null } | null; view: BookedView } | null>(null);
  const [meet, setMeet] = useState(NO_PLACE);
  const [joined, setJoined] = useState<number | null>(null);
  const priceWords = usePriceWords();
  const visitWords = useVisitWords();
  const [packsUrl, setPacksUrl] = useState<string | null>(null);
  const [picked, setPicked] = useState<string[]>([]);
  const [addOnKeys, setAddOnKeys] = useState<string[]>([]);
  const cameTo = useRef<ReturnType<typeof cameFrom> | null>(null);
  const visitorToken = useRef<string | null>(null);

  useEffect(() => {
    if (window.parent === window || !document.referrer) return;
    const take = (event: MessageEvent<unknown>) => {
      if (event.source !== window.parent) return;
      const data = event.data as { type?: unknown; person?: Record<string, unknown>; page?: unknown; referrer?: unknown; visitor?: unknown } | null;
      if (data?.type === 'ps-from' && typeof data.page === 'string') cameTo.current = { page: data.page, ...(typeof data.referrer === 'string' ? { referrer: data.referrer } : {}) };
      if (data?.type === 'ps-from' && typeof data.visitor === 'string') visitorToken.current = data.visitor;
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
        const shown = first?.fixedTimeZone ? first.timeZone : deviceTimeZone();
        if (view.waiting) {
          setSlot(waitedSlot(view.waiting, shown));
          setDuration((Date.parse(view.waiting.end) - Date.parse(view.waiting.start)) / 60_000);
          setStep('waiting');
          return;
        }
        setMonth(todayIn(shown).slice(0, 7));
      } catch (caught) {
        if (live) setError(errorOf(caught).message);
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
  const menu = page?.menu ?? null;
  const visiting = menu !== null;
  const visit = useMemo(() => (menu ? menu.categories.flatMap((c) => c.services).filter((s, i, all) => picked.includes(s.calendarId) && all.findIndex((x) => x.calendarId === s.calendarId) === i) : []), [menu, picked]);
  const calendar = page?.calendars.find((c) => c.id === calendarId);
  const fixed = (visiting ? visit.map((s) => page?.calendars.find((c) => c.id === s.calendarId)) : [calendar]).find((c) => c?.fixedTimeZone);
  const zone = fixed?.timeZone ?? ownZone;
  const today = todayIn(zone);
  const later = useMemo(() => visit.slice(1).map((s) => s.calendarId), [visit]);
  const laterKey = later.join(',');
  const chosen = (serviceId: string, addOnId: string) => addOnKeys.includes(addOnKey(serviceId, addOnId));
  const ownAddOns = calendarId ? addOnKeys.filter((k) => k.startsWith(`${calendarId}/`)).map((k) => k.slice(calendarId.length + 1)) : [];
  const serviceAddOns = visit.map((s) => ({ calendarId: s.calendarId, addOnIds: s.addOns.filter((a) => chosen(s.calendarId, a.id)).map((a) => a.id) }));
  const serviceAddOnsKey = JSON.stringify(serviceAddOns.filter((s) => s.addOnIds.length > 0));
  const ownAddOnsKey = ownAddOns.join(',');
  const choosing = step === 'service';
  const peopleOf = (id: string | null) => page?.calendars.find((c) => c.id === id)?.people ?? [];
  const people = (visiting ? picked : [calendarId]).flatMap(peopleOf).filter((p, i, all) => all.findIndex((x) => x.id === p.id) === i);
  const chosenPerson = people.find((p) => p.id === askedFor) ?? null;
  const withId = chosenPerson?.id ?? null;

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
        ...(withId ? { userId: withId } : {}),
        ...(linkToken ? { linkToken } : {}),
      })
      .then(
        (out) => {
          if (!live) return;
          const all = [...out.slots, ...(out.full ?? [])].sort((a, b) => Date.parse(a.start) - Date.parse(b.start));
          setSlots(all);
          setDay((chosen) => (chosen !== null && all.some((s) => s.local.date === chosen) ? chosen : ((out.slots[0] ?? all[0])?.local.date ?? null)));
        },
        (caught: unknown) => live && setSlotsError(errorOf(caught).message),
      );
    return () => {
      live = false;
    };
  }, [client, calendarId, month, zone, duration, reread, linkToken, today, visiting, laterKey, serviceAddOnsKey, ownAddOnsKey, withId, choosing]);

  const listed = useMemo(() => new Set((slots ?? []).map((s) => s.local.date)), [slots]);
  const open = useMemo(() => new Set((slots ?? []).filter((s) => s.seatsLeft !== 0).map((s) => s.local.date)), [slots]);
  const joining = slot?.seatsLeft === 0;
  const dayLabel = (date: string) => new Intl.DateTimeFormat(format.dateLocale, { timeZone: 'UTC', weekday: 'long', day: 'numeric', month: 'long' }).format(new Date(`${date}T00:00:00Z`));
  const hourCycle = prefs.hourCycle;
  const weekStart = weekStartOf(page?.country);
  useBusinessWords(page?.country);
  const slotTime = (s: Slot) => new Intl.DateTimeFormat(format.dateLocale, { timeZone: readableZone(zone), ...clockOptions(hourCycle) }).format(new Date(s.start));
  const onDay = (date: string) => (slots ?? []).filter((s) => s.local.date === date);
  const zones = useMemo(() => zoneOptions(zone, prefs.locale), [zone, prefs.locale]);

  const places = (visiting ? page?.calendars.find((c) => c.id === visit[0]?.calendarId) : calendar)?.locations ?? [];
  const placesShown = [...new Set((visiting ? visit.map((s) => page?.calendars.find((c) => c.id === s.calendarId)) : [calendar]).flatMap((c) => c?.locations ?? []).map((l) => placeName(t, l)))];
  const form = calendar?.form ?? page?.form ?? NO_FORM;
  const rental = visiting ? null : (calendar?.rental ?? null);
  const hours = Math.max(1, Math.round((duration ?? 60) / 60));
  const isClass = calendar?.seatsLeft != null;
  const guestsAllowed = !visiting && !isClass && calendar?.guests !== false;
  const free = !visiting && isClass ? (slot?.seatsLeft ?? 1) : 1;
  const seats = Math.min(wanted, Math.max(1, free));
  const nameOf = (id: string) => page?.calendars.find((c) => c.id === id)?.name ?? '';
  const minutesOf = (id: string) => page?.calendars.find((c) => c.id === id)?.durations[0] ?? 0;
  const visitMinutes = visit.reduce((n, s) => n + minutesOf(s.calendarId) + s.addOns.filter((a) => chosen(s.calendarId, a.id)).reduce((m, a) => m + a.extraMinutes, 0), 0);
  const paying = visiting ? page?.calendars.find((c) => c.id === visit[0]?.calendarId) : calendar;
  const payment = timesPlaces(paymentOf(paying), seats);
  const onDate = slot?.local.date ?? today;
  const usable = (page?.visits ?? []).filter((v) => v.from <= onDate && onDate <= v.until);
  const visits = usable.length ? { left: usable.reduce((n, v) => n + (v.left ?? 0), 0), unlimited: usable.some((v) => v.left === null), until: null } : null;
  const covered = visits !== null && seats <= (visits.unlimited ? 1 : 0) + visits.left;
  const visitsSaid = !visits ? null : !covered ? t('booking.visitsShort', { visits: visitWords.left(visits), count: seats }) : visits.unlimited && seats > 1 ? visitWords.uses({ left: visits.left, until: null }, seats - 1) : visitWords.uses(visits, seats);
  const sellsVisits = client !== null && payment !== null && !visiting && !rental && page?.kind !== 'link';
  useEffect(() => {
    setPacksUrl(null);
    if (!sellsVisits || !client || !calendarId) return;
    let live = true;
    client.call('memberships.visits.packs', { calendarId, class: isClass }).then(
      (found) => (live ? setPacksUrl(found.url) : undefined),
      () => undefined,
    );
    return () => {
      live = false;
    };
  }, [client, calendarId, sellsVisits, isClass]);
  const charged = takesPayment(paying);
  const totalWords = (m: PageMoney) => t(charged ? 'booking.total' : 'booking.totalNotCharged', { amount: format.micros(m.amountMicros, m.currency) });
  const running = ((): PageMoney | null => {
    let amounts: PageMoney[] = [];
    if (visiting) amounts = visit.flatMap((s) => [s.price, ...s.addOns.filter((a) => chosen(s.calendarId, a.id)).map((a) => a.price)]);
    else if (rental) {
      const extras = rental.addOns.filter((a) => ownAddOns.includes(a.id));
      const start = slot ? Date.parse(slot.start) : instantAt((day ?? today) as LocalDate, '09:00', zone);
      const end = start + ((duration ?? 60) + extras.reduce((n, a) => n + a.extraMinutes, 0)) * 60_000;
      const { days, hours: rest } = daysThenHours(start, end, zone, Boolean(rental.perDay));
      amounts = [{ amountMicros: seats * (days * (rental.perDay?.amountMicros ?? 0) + rest * rental.perHour.amountMicros), currency: rental.perHour.currency }, ...extras.map((a) => a.price)];
    }
    const first = amounts[0];
    if (!first || amounts.some((m) => m.currency !== first.currency)) return null;
    return { amountMicros: amounts.reduce((n, m) => n + m.amountMicros, 0), currency: first.currency };
  })();
  const depositWords = (whole: PageMoney | null) => {
    if (!payment?.deposit || !whole || payment.deposit.currency !== whole.currency || payment.deposit.amountMicros >= whole.amountMicros) return null;
    const amounts = {
      deposit: format.micros(payment.deposit.amountMicros, payment.deposit.currency),
      rest: format.micros(whole.amountMicros - payment.deposit.amountMicros, whole.currency),
    };
    return payment.restHoursBefore ? t('booking.depositThenCard', { ...amounts, count: payment.restHoursBefore }) : t('booking.depositThenRest', amounts);
  };
  const known = page?.kind === 'link' ? (page.contact ?? null) : null;
  const asked = useMemo(() => {
    if (!visiting) return form.fields;
    const seen = new Set<string>();
    return visit.flatMap((s) => page?.calendars.find((c) => c.id === s.calendarId)?.form?.fields ?? []).filter((f) => (seen.has(f.key) ? false : (seen.add(f.key), true)));
  }, [visiting, visit, page, form.fields]);
  const askedAs = JSON.stringify(asked);
  const questions = useMemo<SharedField[]>(() => (JSON.parse(askedAs) as typeof asked).map((f) => ({ type: 'text' as const, ...f })), [askedAs]);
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
    setMeet(NO_PLACE);
    setSlot(null);
    go('time');
  };
  const toggleAddOn = (serviceId: string, id: string, on: boolean) => {
    const key = addOnKey(serviceId, id);
    setAddOnKeys((now) => (on ? [...now.filter((x) => x !== key), key] : now.filter((x) => x !== key)));
    setSlot(null);
  };
  const toggleService = (id: string, on: boolean) => {
    setPicked((now) => (on ? [...now.filter((x) => x !== id), id] : now.filter((x) => x !== id)));
    if (!on) setAddOnKeys((now) => now.filter((x) => !x.startsWith(`${id}/`)));
    setSlot(null);
  };
  const toTimes = () => {
    const lead = visit[0];
    if (!lead) return;
    setCalendarId(lead.calendarId);
    setMeet(NO_PLACE);
    setDuration(null);
    setSlot(null);
    setDay(null);
    go('time');
  };

  const readAgain = async () => {
    const { data } = await openPage(slug);
    if (data) setPage(data);
    go('waiting');
  };
  const whoTheyAre = () => ({ firstName: person.firstName.trim(), ...(person.lastName.trim() ? { lastName: person.lastName.trim() } : {}), ...(person.email.trim() ? { email: person.email.trim() } : {}), ...(person.phone.trim() ? { phone: person.phone.trim() } : {}) });
  const join = async () => {
    if (!client || !calendarId || !slot) return;
    setBusy(true);
    setRefusal(null);
    try {
      const made = await client.call('calendars.waitlist.join', { calendarId, start: slot.start, person: whoTheyAre() });
      if (made.link) void navigate({ href: made.link });
      else setJoined(made.number ?? 1);
    } catch (caught) {
      const failure = caught instanceof ToolCallError ? caught : new ToolCallError({ code: 'internal', message: String(caught) });
      setRefusal(failure);
      if (failure.fieldMessage('start') !== null) {
        setSlot(null);
        go('time');
        setReread((n) => n + 1);
      }
    } finally {
      setBusy(false);
    }
  };
  const leave = async () => {
    if (!client) return;
    setBusy(true);
    try {
      await client.call('calendars.waitlist.leave', { linkToken: slug });
      await readAgain();
    } catch (caught) {
      setRefusal(caught instanceof ToolCallError ? caught : new ToolCallError({ code: 'internal', message: String(caught) }));
    } finally {
      setBusy(false);
    }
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
      ...(known ? {} : { person: whoTheyAre() }),
      ...(Object.keys(filled).length ? { answers: filled } : {}),
      ...(invited.length && guestsAllowed ? { guests: invited } : {}),
      ...(seats > 1 ? { seats } : {}),
      ...(form.consent ? { consent } : {}),
      ...(withId ? { userId: withId } : {}),
      ...(linkToken ? { linkToken } : {}),
      ...placeToSend(places, meet, known ? meet.phone : person.phone),
      ...(running && !charged ? { confirmTotal: running } : {}),
      cameFrom: cameTo.current ?? cameFrom(),
      ...(visitorToken.current ? { visitorToken: visitorToken.current } : {}),
    };
    try {
      const made = await client.call('calendars.bookings.create', input);
      await creditReferral(client, input.person?.email);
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
      const own = made.selfService;
      const view = own ? await client.call('calendars.bookings.manage-get', { id: made.id, token: own.token }).then(bookedView, () => null) : null;
      setBooked({
        id: made.id,
        token: own?.token ?? null,
        manage: own?.link ?? null,
        total: rental ? made.total : null,
        visits: made.visits,
        view: view ?? { places: seats, business: page?.business ?? '', calendar: visiting ? t('booking.menu.title') : (calendar?.name ?? ''), start: slot.start, end: slot.end, timeZone: zone, where: made.location.address, who: null, resource: null, rest: null },
      });
      go('done');
    } catch (caught) {
      const failure = errorOf(caught);
      setRefusal(failure);
      if (page?.waiting && (failure.fieldMessage('start') !== null || failure.fieldMessage('seats') !== null)) {
        setRefusal(null);
        await readAgain();
      } else if (failure.fieldMessage('start') !== null || failure.fieldMessage('local') !== null || failure.fieldMessage('seats') !== null) {
        setSlot(null);
        go('time');
        setReread((n) => n + 1);
      } else if (failure.fieldMessage('confirmTotal') !== null) {
        const { data } = await openPage(slug);
        if (data) setPage(data);
      } else if (failure.fieldMessage('person.email') !== null) document.getElementById('b-email')?.focus();
    } finally {
      setBusy(false);
    }
  };

  const whoFields = (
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
        <Input id="b-phone" type="tel" autoComplete="tel" required={!joining && places.length > 1 && places[meet.at]?.kind === 'phone'} value={person.phone} onChange={(e) => setPerson({ ...person, phone: e.target.value })} />
      </Field>
    </div>
  );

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
            {page.kind === 'link' && page.message ? <Notice tone="info" title={page.message} /> : <Notice tone="warning" title={t('booking.unavailable')} description={page.message ?? ''} />}
          </div>
        ) : null}
        {booked && step === 'done' ? <Booked client={client} id={booked.id} token={booked.token} view={booked.view} total={booked.visits ? visitWords.left(booked.visits) : booked.total ? totalWords(booked.total) : null} manage={booked.manage} heading={heading} /> : null}
        {page && page.available && step !== 'done' ? (
          <div className="flex flex-col md:flex-row">
            <aside className="flex flex-col gap-4 border-b border-border p-6 md:w-72 md:shrink-0 md:border-e md:border-b-0" aria-label={t('booking.about')}>
              <div className="flex flex-col gap-1">
                {page.logo ? <img src={page.logo} alt="" className="mb-2 h-10 max-w-40 self-start object-contain" data-testid="booking-logo" /> : null}
                <span className="text-small text-text-muted">{page.business}</span>
                <h1 className="text-title-md text-text" data-testid="booking-calendar-name">
                  {visiting ? t('booking.menu.title') : <bdi>{calendar?.name}</bdi>}
                </h1>
                {!visiting && calendar?.description ? (
                  <p className="whitespace-pre-line pt-1 text-body text-text-secondary" data-testid="booking-calendar-description">
                    {figuresKept(calendar.description)}
                  </p>
                ) : null}
              </div>
              {visiting && visit.length > 0 ? (
                <ul className="flex flex-col gap-2 text-body text-text" aria-label={t('booking.menu.chosen')} data-testid="booking-visit">
                  {visit.map((s) => (
                    <li key={s.calendarId} className="flex flex-col gap-0.5">
                      <span className="flex items-baseline justify-between gap-3">
                        <bdi className="min-w-0">{nameOf(s.calendarId)}</bdi>
                        <span className="shrink-0 tabular-nums">{format.micros(s.price.amountMicros, s.price.currency)}</span>
                      </span>
                      {chosenPerson && peopleOf(s.calendarId).some((p) => p.id === chosenPerson.id) ? <span className="text-small text-text-secondary">{chosenPerson.name}</span> : null}
                      {s.addOns.filter((a) => chosen(s.calendarId, a.id)).map((a) => (
                        <span key={a.id} className="flex items-baseline justify-between gap-3 text-small text-text-secondary">
                          <bdi className="min-w-0">{a.name}</bdi>
                          <span className="shrink-0 tabular-nums">{format.micros(a.price.amountMicros, a.price.currency)}</span>
                        </span>
                      ))}
                    </li>
                  ))}
                  {running ? (
                    <li className="flex flex-col gap-0.5 border-t border-border pt-2 text-body-medium" data-testid="booking-running-total">
                      {totalWords(running)}
                      {depositWords(running) ? <span className="text-body text-text-secondary">{depositWords(running)}</span> : null}
                    </li>
                  ) : null}
                </ul>
              ) : null}
              {page.calendars.length > 1 && !visiting ? (
                <div className="flex flex-col gap-1.5" role="group" aria-label={t('booking.service')}>
                  {page.calendars.map((c) => (
                    <Button key={c.id} size="sm" className="justify-start" variant={c.id === calendarId ? 'primary' : 'secondary'} aria-pressed={c.id === calendarId} onClick={() => pickCalendar(c.id)} data-testid="booking-service">
                      <bdi>{c.name}</bdi>
                    </Button>
                  ))}
                </div>
              ) : null}
              <ul className="flex flex-col gap-2 text-body text-text-secondary">
                {visiting ? (
                  visitMinutes > 0 ? (
                    <li className="flex items-center gap-2">
                      <Icon icon={Clock} size="sm" className="text-text-muted" />
                      {format.length(visitMinutes)}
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
                              <bdi className="min-w-0">{a.name}</bdi>
                              <span className="shrink-0 tabular-nums">{format.micros(a.price.amountMicros, a.price.currency)}</span>
                            </Label>
                          </span>
                        ))}
                      </span>
                    ) : null}
                    {running ? (
                      <span className="flex flex-col gap-0.5 border-t border-border pt-2 text-body-medium text-text" data-testid="booking-running-total">
                        {totalWords(running)}
                        {depositWords(running) ? <span className="text-body text-text-secondary">{depositWords(running)}</span> : null}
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
                          {format.length(d)}
                        </Button>
                      ))}
                    </span>
                  </li>
                ) : duration ? (
                  <li className="flex items-center gap-2">
                    <Icon icon={Clock} size="sm" className="text-text-muted" />
                    {format.length(duration)}
                  </li>
                ) : null}
                {payment && !visiting && !rental ? (
                  <li className="flex items-start gap-2 text-text" data-testid="booking-price">
                    <Icon icon={CreditCard} size="sm" className="mt-0.5 shrink-0 text-text-muted" />
                    <span className="flex flex-col">
                      {visitsSaid ? <span data-testid="booking-visits">{visitsSaid}</span> : null}
                      {visits && covered ? null : priceWords(payment)}
                      {seats > 1 ? <span className="text-text-secondary" data-testid="booking-places-chosen">{t('booking.places', { count: seats })}</span> : null}
                      {packsUrl ? (
                        <a href={packsUrl} target="_top" className="text-text-accent hover:underline" data-testid="booking-packs">
                          {t('booking.packs')}
                        </a>
                      ) : null}
                    </span>
                  </li>
                ) : null}
                {placesShown.map((place) => (
                  <li key={place} className="flex items-start gap-2" data-testid="booking-where">
                    <Icon icon={MapPin} size="sm" className="mt-0.5 shrink-0 text-text-muted" />
                    <span className="min-w-0 break-words">{place}</span>
                  </li>
                ))}
                {chosenPerson && !visiting && step !== 'time' ? (
                  <li className="flex items-start gap-2 text-text" data-testid="booking-with">
                    <Icon icon={UserRound} size="sm" className="mt-0.5 shrink-0 text-text-muted" />
                    <span className="min-w-0 break-words">{chosenPerson.name}</span>
                  </li>
                ) : null}
                {step !== 'time' || fixed ? (
                  <li className="flex items-center gap-2" data-testid="booking-zone-line">
                    <Icon icon={Globe} size="sm" className="text-text-muted" />
                    <span className="min-w-0 truncate">{zoneCity(readableZone(zone))}</span>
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
                  <h2 ref={heading} tabIndex={-1} className="text-heading text-text outline-none">{t('booking.menu.pick')}</h2>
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
                                    <bdi className="min-w-0">{nameOf(service.calendarId)}</bdi>
                                    <span className="shrink-0 tabular-nums" data-testid="booking-menu-price">{format.micros(service.price.amountMicros, service.price.currency)}</span>
                                  </span>
                                  <span className="text-small text-text-muted">{format.length(minutesOf(service.calendarId))}</span>
                                </Label>
                              </div>
                              {on && service.addOns.length > 0 ? (
                                <div className="ms-7 flex flex-col gap-1.5" role="group" aria-label={t('booking.addOns')}>
                                  {service.addOns.map((a) => (
                                    <div key={a.id} className="flex items-start gap-2">
                                      <Checkbox id={`b-addon-${service.calendarId}-${a.id}`} aria-labelledby={`b-addon-${service.calendarId}-${a.id}-label`} checked={chosen(service.calendarId, a.id)} onCheckedChange={(next) => toggleAddOn(service.calendarId, a.id, next === true)} data-testid="booking-addon" />
                                      <Label id={`b-addon-${service.calendarId}-${a.id}-label`} htmlFor={`b-addon-${service.calendarId}-${a.id}`} className="flex min-w-0 flex-1 items-baseline justify-between gap-3 text-body text-text-secondary">
                                        <span className="min-w-0">
                                          <bdi>{a.name}</bdi>
                                          {a.extraMinutes > 0 ? <span className="text-text-muted">{` · ${t('booking.extraLength', { length: format.length(a.extraMinutes) })}`}</span> : null}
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
                      <Button type="button" variant="ghost" size="sm" className="self-start" onClick={() => go('service')} data-testid="booking-menu-back">
                        <Icon icon={ArrowLeft} size="sm" className="rtl:-scale-x-100" />
                        {t('booking.menu.change')}
                      </Button>
                    ) : null}
                    {people.length > 1 ? (
                      <div className="flex flex-col gap-2">
                        <h2 id="booking-with" className="text-heading text-text">{t('booking.with.pick')}</h2>
                        <div className="flex flex-wrap gap-2" role="group" aria-labelledby="booking-with" data-testid="booking-people">
                          {[null, ...people].map((p) => (
                            <Button
                              key={p?.id ?? ''}
                              variant={p?.id === chosenPerson?.id ? 'primary' : 'secondary'}
                              className="min-w-0 max-w-full"
                              aria-pressed={p?.id === chosenPerson?.id}
                              onClick={() => {
                                setAskedFor(p?.id ?? null);
                                setSlot(null);
                              }}
                              data-testid="booking-person"
                            >
                              {p ? <Avatar name={p.name} size={22} aria-hidden /> : <Icon icon={UsersRound} size="sm" />}
                              <span className="truncate py-1">{p?.name ?? t('booking.with.anyone')}</span>
                            </Button>
                          ))}
                        </div>
                      </div>
                    ) : null}
                    <h2 ref={heading} tabIndex={-1} className="text-heading text-text outline-none">{t('booking.pickTime')}</h2>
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
                      locale={format.dateLocale}
                      {...(weekStart === null ? {} : { weekStart })}
                      today={today}
                      min={today}
                      marked={open}
                      loading={slots === null}
                      isDisabled={(d) => slots !== null && !listed.has(d)}
                      labels={{ previous: t('booking.earlierMonth'), next: t('booking.laterMonth'), marked: t('booking.hasTimes') }}
                    />
                    {fixed ? null : (
                      <Field label={t('booking.zone')} htmlFor="booking-zone">
                        <Combobox
                          id="booking-zone"
                          options={zones}
                          value={zone}
                          valueLabel={zoneCity(zone)}
                          text={{ label: t('booking.zone'), placeholder: t('booking.zone'), search: t('booking.zoneSearch'), empty: t('booking.zoneNone') }}
                          onValueChange={(next) => {
                            if (!next) return;
                            setOwnZone(next);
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
                      <div className="flex max-h-96 flex-col gap-2 overflow-y-auto pe-1" role="group" aria-label={t('booking.times')} data-testid="booking-slots">
                        {onDay(day).map((s) => s.seatsLeft === 0 ? (
                          <div key={s.start} className="flex flex-col gap-1.5 rounded-md border border-border p-2" data-testid="booking-full">
                            <span className="flex items-baseline justify-between gap-2 px-1 text-body text-text-muted">
                              <span>{slotTime(s)}</span>
                              <span className="text-caption-medium">{t('booking.full')}</span>
                            </span>
                            <Button
                              size="sm"
                              onClick={() => {
                                setRefusal(null);
                                setJoined(null);
                                setSlot(s);
                                go('details');
                              }}
                              data-testid="booking-join-waiting"
                            >
                              {t('booking.waiting.join')}
                            </Button>
                          </div>
                        ) : (
                          <Button
                            key={s.start}
                            aria-pressed={slot?.start === s.start}
                            variant="secondary"
                            onClick={() => {
                              setSlot(s);
                              go('details');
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

              {step === 'waiting' && page.waiting ? (
                <Waiting
                  waiting={page.waiting}
                  busy={busy}
                  refusal={refusal?.message ?? null}
                  heading={heading}
                  onBook={() => {
                    setRefusal(null);
                    if (questions.length || form.consent || places.length > 1 || places[0]?.kind === 'customer') go('details');
                    else void book();
                  }}
                  onLeave={() => void leave()}
                />
              ) : null}

              {step === 'details' && slot && joining ? (
                <form
                  className="flex max-w-xl flex-col gap-3"
                  aria-label={t('booking.waiting.join')}
                  onSubmit={(e) => {
                    e.preventDefault();
                    void join();
                  }}
                  data-testid="booking-waiting-form"
                >
                  <Button type="button" variant="ghost" size="sm" className="self-start" onClick={() => go('time')}>
                    <Icon icon={ArrowLeft} size="sm" className="rtl:-scale-x-100" />
                    {t('booking.back')}
                  </Button>
                  <h2 ref={heading} tabIndex={-1} className="text-heading text-text outline-none">{t(joined === null ? 'booking.waiting.join' : 'booking.waiting.on')}</h2>
                  {joined === null ? (
                    <>
                      <p className="text-body text-text-secondary">{t('booking.waiting.joinHint')}</p>
                      {refusal && !refusal.body.fields?.some((f) => f.path.startsWith('person')) ? <Notice tone="danger" title={t('booking.waiting.refused')} description={refusal.message} /> : null}
                      {whoFields}
                      <Button type="submit" variant="primary" size="lg" disabled={busy || !person.firstName.trim() || !(person.email.trim() || person.phone.trim())} className="self-start" data-testid="booking-waiting-submit">
                        {t('booking.waiting.join')}
                      </Button>
                    </>
                  ) : (
                    <p className="text-body text-text" role="status">{t('booking.waiting.number', { number: format.number(joined) })}</p>
                  )}
                </form>
              ) : null}

              {step === 'details' && slot && !joining ? (
                <form
                  className="flex max-w-xl flex-col gap-3"
                  aria-label={t('booking.details')}
                  onSubmit={(e) => {
                    e.preventDefault();
                    void book();
                  }}
                >
                  <Button type="button" variant="ghost" size="sm" className="self-start" onClick={() => go(page.waiting ? 'waiting' : 'time')} data-testid="booking-back">
                    <Icon icon={ArrowLeft} size="sm" className="rtl:-scale-x-100" />
                    {t('booking.back')}
                  </Button>
                  <h2 ref={heading} tabIndex={-1} className="text-heading text-text outline-none">{t('booking.details')}</h2>
                  {refusal && !refusal.body.fields?.some((f) => f.path.startsWith('person') || f.path.startsWith('guests') || f.path.startsWith('answers.')) ? <Notice tone="danger" title={t('booking.refused')} description={refusal.fieldMessage('paymentAccountId') === null ? refusal.message : t('booking.noPayment')} /> : null}
                  {known ? (
                    known.firstName ? (
                      <p className="text-body text-text" data-testid="booking-known">
                        {t('booking.bookingAs', { name: known.firstName })}
                      </p>
                    ) : null
                  ) : (
                    whoFields
                  )}
                  {free > 1 ? (
                    <Field label={t('booking.howManyPlaces')} htmlFor="b-places" error={fieldError('seats')}>
                      <Input id="b-places" type="number" min={1} max={free} step={1} className="w-24" value={seats} onChange={(e) => setWanted(Math.min(free, Math.max(1, Math.round(Number(e.target.value) || 1))))} data-testid="booking-places" />
                    </Field>
                  ) : null}
                  <PlaceChoice places={places} value={meet} onChange={setMeet} askPhone={Boolean(known)} askAddress={!questions.some((q) => q.type === 'address')} />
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
                    {(payment && (visiting || !covered)) || (charged && running?.amountMicros) ? t('booking.toPayment') : t('booking.schedule')}
                  </Button>
                </form>
              ) : null}
            </section>
          </div>
        ) : null}
      </main>
    </div>
  );
}
