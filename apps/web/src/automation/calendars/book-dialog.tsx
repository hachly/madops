// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { dateOf, readableZone } from '@mados/shared/local-time';
import { Badge, Button, Checkbox, Combobox, Dialog, DialogContent, FieldRow, Input, Notice, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Skeleton, Tabs, TabsList, TabsTrigger, Textarea, cn } from '@mados/ui';
import { useParams } from '@tanstack/react-router';
import { useEffect, useMemo, useRef, useState } from 'react';
import { DateInput, saneDate, useSettledDate } from '../../shared/date-input.tsx';
import { useApi, useToolQuery } from '../../api/api-context.tsx';
import { type ToolCallError, errorOf } from '../../api/tools.ts';
import type { ToolInput } from '../../api/tools.generated.ts';
import { useApp } from '../../app-context.tsx';
import { clockOptions, createFormatters, today } from '../../i18n/format.ts';
import type { MessageKey } from '../../i18n/translator.ts';
import { contactKind, opportunityKind } from '../../records/kinds.ts';
import { usePeople } from '../../shared/people.tsx';
import { useVisitWords } from '../../shared/visits.tsx';
import { CalendarPicker } from '../../shared/calendar-picker.tsx';
import { IfMay } from '../../shared/may.tsx';
import { RecordPicker } from '../../shared/record-picker.tsx';
import { LAST_DAY, RepeatEditor, readRule, type Repeat } from '../../shared/repeat-editor.tsx';
import { zoneCity, zoneOptions } from '../../shared/zone-picker.tsx';
import { useToast } from '../../shell/toasts.tsx';
import { useVisitTime } from '../../shared/visit-time.ts';
import { AddressField, contactAddress } from './address-field.tsx';
import { BlockForm } from './block-form.tsx';
import { NextFree } from './booking-parts.tsx';
import { useContact } from './booking-names.ts';
import { instantOf } from './calendar-layout.ts';
import { useCalendarWords } from './calendar-words.ts';
import { useTell } from './tell-customer.tsx';
import type { CalendarRow, Slot } from './types.ts';

type TimeMode = 'slots' | 'custom';
const OPPORTUNITY = opportunityKind([]);
const ELSEWHERE = 'elsewhere';
const LAST_USED = 'mados.calendars.last-booked';

function lastUsed(subAccountId: string | undefined): string | null {
  try {
    return window.localStorage.getItem(`${LAST_USED}.${subAccountId ?? ''}`);
  } catch {
    return null;
  }
}

function keepLastUsed(subAccountId: string | undefined, calendarId: string) {
  try {
    window.localStorage.setItem(`${LAST_USED}.${subAccountId ?? ''}`, calendarId);
  } catch {}
}

export interface BookDialogProps {
  open: boolean;
  calendars?: readonly CalendarRow[];
  initialCalendarId?: string | null;
  initialDate?: string;
  contactId?: string | null;
  opportunityId?: string | null;
  initialMinutes?: number | null;
  initialLane?: string | null;
  onClose: () => void;
}

const hhmm = (minutes: number) => `${String(Math.floor(minutes / 60)).padStart(2, '0')}:${String(minutes % 60).padStart(2, '0')}`;

const RULE_DAYS = ['SU', 'MO', 'TU', 'WE', 'TH', 'FR', 'SA'] as const;
const ruleDay = (date: string) => RULE_DAYS[new Date(`${date}T12:00:00Z`).getUTCDay()] ?? 'MO';
const MOST_REPEATS = 200;

function onTheDay(next: string, before: string | null, date: string): string {
  const now = readRule(next).frequency;
  const was = before === null ? null : readRule(before).frequency;
  if (now === was) return next;
  if (now === 'WEEKLY') return `FREQ=WEEKLY;BYDAY=${ruleDay(date)}`;
  const day = Number(date.slice(8, 10)) || 1;
  if (now === 'MONTHLY') return `FREQ=MONTHLY;BYMONTHDAY=${day === 31 ? LAST_DAY : day}`;
  return next;
}

const filledIn = (person: { lastName: string; email: string; phone: string }) => ({
  ...(person.lastName.trim() ? { lastName: person.lastName.trim() } : {}),
  ...(person.email.trim() ? { email: person.email.trim() } : {}),
  ...(person.phone.trim() ? { phone: person.phone.trim() } : {}),
});

export function BookDialog({ open, calendars: given, initialCalendarId = null, initialDate, initialMinutes = null, initialLane = null, contactId: initialContactId = null, opportunityId: initialOpportunityId = null, onClose }: BookDialogProps) {
  const { t, prefs, format } = useApp();
  const visitWords = useVisitWords();
  const read = useToolQuery('calendars.list', open && !given ? {} : null);
  const calendars = useMemo(() => given ?? (read.data?.calendars ?? []).filter((c) => c.deletedAt === null), [given, read.data]);
  const picked = (c: CalendarRow | undefined) => (initialLane && c && c.assignment.mode !== 'collective' && c.assignment.userIds.includes(initialLane) ? initialLane : '');
  const startDay = initialDate ?? today(prefs.timeZone);
  const api = useApi();
  const { subAccountId } = useParams({ strict: false });
  const toast = useToast();
  const words = useCalendarWords();
  const [calendarId, setCalendarId] = useState<string | null>(initialCalendarId);
  const [contactId, setContactId] = useState<string | null>(null);
  const [opportunityId, setOpportunityId] = useState<string | null>(null);
  const [newContact, setNewContact] = useState(false);
  const [bookedFor, setBookedFor] = useState('');
  const [person, setPerson] = useState({ firstName: '', lastName: '', email: '', phone: '' });
  const [zone, setZone] = useState(prefs.timeZone);
  const [mode, setMode] = useState<TimeMode>('slots');
  const [date, setDate] = useState(startDay);
  const [slot, setSlot] = useState<Slot | null>(null);
  const [time, setTime] = useState('09:00');
  const [duration, setDuration] = useState<number | null>(null);
  const [userId, setUserId] = useState<string>('');
  const [location, setLocation] = useState('0');
  const [address, setAddress] = useState('');
  const [phone, setPhone] = useState('');
  const [status, setStatus] = useState('booked');
  const [note, setNote] = useState('');
  const [title, setTitle] = useState('');
  const [seats, setSeats] = useState(1);
  const [untilDate, setUntilDate] = useState(startDay);
  const [untilTime, setUntilTime] = useState('10:00');
  const [error, setError] = useState<ToolCallError | null>(null);
  const [busy, setBusy] = useState(false);
  const [seen, setSeen] = useState(false);
  const [tab, setTab] = useState<'appointment' | 'block'>('appointment');
  const [repeat, setRepeat] = useState<string | null>(null);
  const [ends, setEnds] = useState<'count' | 'until'>('count');
  const [count, setCount] = useState(10);
  const [until, setUntil] = useState('');
  const [skipClashes, setSkipClashes] = useState(false);
  const [skipClosed, setSkipClosed] = useState(true);
  const [askDeposit, setAskDeposit] = useState(true);
  const wanted = useRef<number | string | null>(null);
  const [gone, setGone] = useState<string | null>(null);
  const [seenCalendars, setSeenCalendars] = useState(0);
  if (open !== seen || (open && calendarId === null && calendars.length > 0 && seenCalendars === 0)) {
    setSeen(open);
    setSeenCalendars(calendars.length);
    if (open) {
      const first = calendars.find((c) => c.id === initialCalendarId) ?? calendars.find((c) => c.active && c.id === lastUsed(subAccountId)) ?? calendars.find((c) => c.active) ?? calendars[0];
      setCalendarId(first?.id ?? null);
      setDuration(first?.durationMinutes ?? null);
      setContactId(initialContactId);
      setOpportunityId(initialOpportunityId);
      setNewContact(false);
      setBookedFor('');
      setPerson({ firstName: '', lastName: '', email: '', phone: '' });
      setZone(prefs.timeZone);
      setMode('slots');
      setDate(startDay);
      setSlot(null);
      setTime(initialMinutes === null ? '09:00' : hhmm(initialMinutes));
      setUserId(picked(first));
      setLocation('0');
      setAddress('');
      setPhone('');
      setStatus('booked');
      setNote('');
      setTitle('');
      setSeats(1);
      setUntilDate(startDay);
      setUntilTime(hhmm(Math.min(23 * 60 + 59, (initialMinutes ?? 9 * 60) + (first?.durationMinutes ?? 60))));
      setError(null);
      wanted.current = initialMinutes;
      setGone(null);
      setTab('appointment');
      setRepeat(null);
      setEnds('count');
      setCount(10);
      setUntil('');
      setSkipClashes(false);
      setAskDeposit(true);
    }
  }
  const calendar = calendars.find((c) => c.id === calendarId);
  const day = useSettledDate(date);
  const slots = useToolQuery('calendars.slots.list', open && calendarId && mode === 'slots' && day ? { calendarId, from: day, to: day, timeZone: zone, ...(duration ? { durationMinutes: duration } : {}), ...(userId ? { userId } : {}) } : null);
  const statuses = useToolQuery('calendars.statuses.list', open ? {} : null);
  const chosenContact = useContact(contactId ?? '', contactId !== null);
  const chosenDeal = useToolQuery('opportunities.get', open && opportunityId ? { id: opportunityId } : null);

  useEffect(() => {
    const keep = wanted.current;
    if (keep === null || !slots.data) return;
    wanted.current = null;
    const match = [...slots.data.slots, ...(slots.data.full ?? [])].find((s) => (typeof keep === 'number' ? s.local.time === hhmm(keep) : s.start === keep));
    if (match) setSlot(match);
    else if (typeof keep === 'number') setMode('custom');
    else setGone(keep);
  }, [slots.data]);
  const pick = (next: Slot | null) => {
    wanted.current = null;
    setGone(null);
    setSlot(next);
  };
  const keepTime = () => {
    if (slot) wanted.current = slot.start;
    setGone(null);
    setSlot(null);
  };

  const inZone = useMemo(() => createFormatters({ ...prefs, timeZone: zone }), [prefs, zone]);
  const visitTime = useVisitTime(zone);
  const zones = useMemo(() => zoneOptions(zone, prefs.locale), [zone, prefs.locale]);
  const bookable = calendar?.assignment.userIds.filter((id) => !calendar.goneUserIds?.includes(id)) ?? [];
  const team = calendar?.assignment.mode !== 'collective' && bookable.length > 1 ? bookable : [];
  const { byId } = usePeople(open && tab === 'appointment' && bookable.length > 0 ? 'all' : 'none');
  const durations = calendar ? [...new Set([calendar.durationMinutes, ...calendar.durations])].sort((a, b) => a - b) : [];
  const places = calendar?.locations ?? [];
  const meets = location === ELSEWHERE ? 'address' : places[Number(location)]?.kind;
  const theirs = contactAddress(chosenContact.row);
  const statusNames = (statuses.data?.statuses ?? []).map((s) => s.name).filter((n) => n !== 'cancelled' && n !== 'held');
  const who = newContact ? person.firstName.trim() !== '' : contactId !== null;
  const isClass = (calendar?.seats ?? 1) > 1;
  const rental = calendar?.rental ?? null;
  const untilSet = rental !== null && mode === 'custom';
  const when = mode === 'slots' ? slot !== null : /^\d{2}:\d{2}$/.test(time) && saneDate(date) !== null && (!untilSet || (/^\d{2}:\d{2}$/.test(untilTime) && untilDate !== ''));
  const startTime = mode === 'slots' ? (slot?.local.time ?? null) : /^\d{2}:\d{2}$/.test(time) ? time : null;
  const repeats = repeat !== null && rental === null;
  const list = [...(slots.data?.slots ?? []), ...(repeats ? [] : (slots.data?.full ?? []))].sort((a, b) => Date.parse(a.start) - Date.parse(b.start));
  const joining = mode === 'slots' && slot?.seatsLeft === 0;
  const recurrence =
    repeats && startTime !== null && (ends === 'count' || until !== '')
      ? { rule: repeat, timeZone: zone, startsOn: date, startsAt: startTime, ...(ends === 'count' ? { count: Math.min(MOST_REPEATS, Math.max(1, count)) } : { until }) }
      : null;
  const preview = useToolQuery(
    'calendars.bookings.preview',
    open && calendarId && recurrence && when
      ? {
          calendarId,
          timeZone: zone,
          ...(mode === 'slots' && slot ? { start: slot.start } : { local: { date, time } }),
          ...(duration ? { durationMinutes: duration } : {}),
          ...(isClass && seats > 1 ? { seats } : {}),
          ...(userId ? { userId } : mode === 'slots' && slot && team.length && slot.userIds[0] ? { userId: slot.userIds[0] } : {}),
          ...(!newContact && contactId ? { contactId } : {}),
          recurrence,
          ...(skipClosed ? {} : { onClosedDays: true }),
        }
      : null,
  );
  const dates = preview.data?.occurrences ?? [];
  const clashing = dates.filter((o) => o.clash).map((o) => o.originalDate);
  const closed = dates.filter((o) => o.closed && !o.clash).map((o) => o.originalDate);
  const canSkipClosed = dates.length > clashing.length + closed.length;
  const skipped = [...(skipClashes ? clashing : []), ...(skipClosed && canSkipClosed ? closed : [])];
  const seriesReady = !repeats || (recurrence !== null && preview.data !== undefined && dates.length > clashing.length && (clashing.length === 0 || skipClashes));
  const ready = calendarId !== null && who && when && !busy && (joining ? !repeats : seriesReady && (location !== ELSEWHERE || address.trim() !== ''));
  const contactName = newContact ? [person.firstName, person.lastName].map((x) => x.trim()).filter(Boolean).join(' ') : (chosenContact.name ?? '');
  const theirName = bookedFor.trim() && contactName ? `${contactName} (${bookedFor.trim()})` : contactName;
  const readBack = (() => {
    const [hour = 0, minute = 0] = time.split(':').map(Number);
    const start = mode === 'slots' ? slot?.start : when ? instantOf(date, hour * 60 + minute, zone) : null;
    if (!start || !who || !theirName || !calendar) return null;
    const [untilHour = 0, untilMinute = 0] = untilTime.split(':').map(Number);
    const end = mode === 'slots' ? slot?.end : untilSet ? instantOf(untilDate, untilHour * 60 + untilMinute, zone) : new Date(Date.parse(start) + (duration ?? calendar.durationMinutes) * 60_000).toISOString();
    if (!end) return null;
    const staff = userId ? [userId] : slot?.userIds.length && mode === 'slots' ? slot.userIds : bookable.length === 1 ? bookable : [];
    const names = format.list(staff.map((id) => byId(id)?.name).filter((n): n is string => Boolean(n)));
    const at = new Intl.DateTimeFormat(prefs.dateLocale, { timeZone: readableZone(zone), weekday: 'long', day: 'numeric', month: 'long', ...clockOptions(prefs.hourCycle) }).formatRange(new Date(start), new Date(end));
    return {
      what: names ? t('calendars.dialog.readBackWith', { who: theirName, calendar: calendar.name, staff: names }) : t('calendars.dialog.readBack', { who: theirName, calendar: calendar.name }),
      when: visitTime(calendar.id, start, end)?.day ?? (zone === prefs.timeZone ? at : `${at} (${zoneCity(zone)})`),
      start,
      hours: (Date.parse(end) - Date.parse(start)) / 3_600_000,
    };
  })();
  const visits = useToolQuery('memberships.visits.list', readBack && calendar?.payment && !newContact && contactId && !joining && !repeats ? { contactIds: [contactId], class: { calendarId: calendar.id, start: readBack.start } } : null).data?.balances[0];
  const tell = useTell(readBack && calendarId && !joining ? { calendarId, change: 'booked', start: readBack.start, who: newContact ? person : { contactId: contactId ?? '' } } : null);
  const paysWithVisits = visits !== undefined && visits.left + (visits.unlimited ? 1 : 0) >= seats;
  type Price = { amountMicros: number; currency: string } | null;
  const deposit = ((): Price => {
    const each = calendar?.payment?.deposit;
    if (!each || !tell.links) return null;
    if (repeats) return preview.data?.due && preview.data.total && preview.data.due.amountMicros < preview.data.total.amountMicros ? preview.data.due : null;
    const price = rental ? rental.perHour.amountMicros * Math.ceil(readBack?.hours ?? 0) : ((calendar.product?.price ?? calendar.payment?.price)?.amountMicros ?? 0);
    if (paysWithVisits || each.amountMicros >= price) return null;
    return { ...each, amountMicros: each.amountMicros * seats };
  })();
  const said = (price: NonNullable<Price>) => format.micros(price.amountMicros, price.currency);
  const seriesPays = (covered: number, all: number, due: Price, each: Price = null, total: Price = null) =>
    [
      covered ? t('visits.covers', { covered: format.number(covered), count: all }) : null,
      each && total ? `${format.number(all - covered)} × ${said(each)} = ${said(total)}` : null,
      due && due.amountMicros !== (each && total?.amountMicros) ? t('calendars.drawer.paid.open', { amount: said(due) }) : null,
    ]
      .filter(Boolean)
      .join(' · ');
  const editorValue: Repeat | null = repeat === null ? null : { rule: repeat, timeZone: zone, startsOn: date, startsAt: startTime ?? time };
  const changeRepeat = (next: Repeat | null) => {
    setSkipClashes(false);
    if (next === null) {
      setRepeat(null);
      return;
    }
    if (status !== 'booked' && status !== 'confirmed') setStatus('booked');
    setRepeat(onTheDay(next.rule, repeat, next.startsOn));
    if (next.startsOn !== date) {
      setDate(next.startsOn);
      pick(null);
    }
    if (next.startsAt !== undefined && next.startsAt !== (startTime ?? time)) {
      setMode('custom');
      setTime(next.startsAt);
    }
    if (next.timeZone !== zone) changeZone(next.timeZone);
  };
  const changeZone = (next: string) => {
    keepTime();
    setZone(next);
    if (slot) setDate(dateOf(Date.parse(slot.start), next));
  };

  const changeCalendar = (id: string) => {
    const next = calendars.find((c) => c.id === id);
    setCalendarId(id);
    setDuration(next?.durationMinutes ?? null);
    setUserId(picked(next));
    setLocation('0');
    setAddress('');
    keepTime();
    setSeats(1);
    setAskDeposit(true);
  };

  const book = async () => {
    if (!calendarId || !ready) return;
    setBusy(true);
    setError(null);
    const booked: Pick<ToolInput<'calendars.bookings.create'>, 'person' | 'contactId'> = newContact ? { person: { firstName: person.firstName.trim(), ...filledIn(person) } } : contactId ? { contactId } : {};
    if (joining && slot) {
      try {
        const { data } = await api.change('calendars.waitlist.join', { calendarId, start: slot.start, ...booked });
        api.cache.invalidate('calendars.waitlist.list');
        toast({ message: t('calendars.waiting.added', { name: contactName, number: format.number(data.number ?? 1) }) });
        onClose();
      } catch (caught) {
        setError(errorOf(caught));
      } finally {
        setBusy(false);
      }
      return;
    }
    const place = (location === ELSEWHERE || meets === 'customer' ? address : (places[Number(location)]?.address ?? '')).trim();
    const input: ToolInput<'calendars.bookings.create'> = {
      calendarId,
      timeZone: zone,
      ...booked,
      ...(mode === 'slots' && slot ? { start: slot.start } : { local: { date, time } }),
      ...(untilSet ? { endLocal: { date: untilDate, time: untilTime } } : duration ? { durationMinutes: duration } : {}),
      ...(isClass && seats > 1 ? { seats } : {}),
      ...(userId ? { userId } : mode === 'slots' && slot && team.length && slot.userIds[0] ? { userId: slot.userIds[0] } : {}),
      ...(initialLane && calendar?.resources?.resourceIds.includes(initialLane) ? { resourceId: initialLane } : {}),
      ...(opportunityId ? { opportunityId } : {}),
      ...(title.trim() ? { title: title.trim() } : {}),
      ...(bookedFor.trim() ? { bookedFor: bookedFor.trim() } : {}),
      ...(meets ? { location: { kind: meets, ...(meets === 'phone' && phone.trim() ? { phone: phone.trim() } : {}), ...(place ? { address: place } : {}) } } : {}),
      ...(repeats && recurrence ? { recurrence, ...(skipped.length ? { exceptDates: skipped } : {}), ...(closed.length ? { onClosedDays: true } : {}) } : {}),
      ...tell.answer,
      ...(deposit && askDeposit ? { askDeposit: true } : {}),
    };
    try {
      const { data } = await api.change('calendars.bookings.create', input);
      const after: string[] = [];
      if (status !== data.status && status !== 'booked') {
        await api.change('calendars.bookings.update', { id: data.id, status }).catch((caught: unknown) => after.push(errorOf(caught).message));
      }
      if (note.trim()) {
        await api.change('records.notes.create', { recordIds: [data.id], body: note.trim() }).catch((caught: unknown) => after.push(errorOf(caught).message));
      }
      keepLastUsed(subAccountId, calendarId);
      api.cache.invalidate('calendars.bookings.list', 'calendars.classes.list', 'calendars.bookings.get', 'calendars.slots.list', 'memberships.visits.list');
      toast({
        message: repeats
          ? [t('calendars.dialog.seriesBooked', { count: format.number(data.occurrences.filter((o) => o.state !== 'cancelled').length) }), seriesPays(data.visits?.dates?.length ?? 0, data.occurrences.length, data.payment.due)].filter(Boolean).join('. ')
          : data.visits ? `${t('calendars.booking.booked')}. ${visitWords.left(data.visits)}` : t('calendars.booking.booked'),
      });
      for (const message of after) toast({ message, tone: 'danger' });
      onClose();
    } catch (caught) {
      setError(errorOf(caught));
    } finally {
      setBusy(false);
    }
  };
  const fieldError = (path: string) => error?.fieldMessage(path) ?? null;
  const refusedBeyond =
    error?.beyond(
      'title',
      'calendarId',
      'person.firstName',
      'person.lastName',
      'person.email',
      'person.phone',
      'contactId',
      'opportunityId',
      ...(mode === 'slots' ? ['start'] : ['local']),
      ...(meets === 'phone' ? ['location.phone'] : meets === 'customer' || location === ELSEWHERE ? ['location.address'] : []),
      ...(isClass ? ['seats'] : []),
      ...(untilSet ? ['endLocal', 'end'] : rental ? ['durationMinutes'] : []),
      ...(repeats ? ['recurrence', 'recurrence.rule'] : []),
    ) ?? null;
  const offered = repeats ? statusNames.filter((s) => s === 'booked' || s === 'confirmed') : statusNames;

  return (
    <Dialog open={open} onOpenChange={(next) => (next ? null : onClose())}>
      <DialogContent title={t('calendars.booking.new')} closeLabel={t('shell.close')} data-testid="book-dialog">
        <Tabs value={tab} onValueChange={(v) => setTab(v === 'block' ? 'block' : 'appointment')}>
          <TabsList aria-label={t('calendars.dialog.kind')}>
            <TabsTrigger value="appointment" data-testid="book-tab-appointment">
              {t('calendars.dialog.appointment')}
            </TabsTrigger>
            <TabsTrigger value="block" data-testid="book-tab-block">
              {t('calendars.block.name')}
            </TabsTrigger>
          </TabsList>
        </Tabs>
        {tab === 'block' ? <BlockForm calendars={calendars} date={date} startTime={time} zone={zone} onDone={onClose} /> : null}
        <form
          className={cn('flex flex-col gap-4', tab === 'block' && 'hidden')}
          onSubmit={(event) => {
            event.preventDefault();
            void book();
          }}
        >
          {refusedBeyond ? <Notice tone="danger" title={t('calendars.booking.refused')} description={refusedBeyond} /> : null}
          <FieldRow label={t('calendars.dialog.title')} htmlFor="book-title" error={fieldError('title')}>
            <Input id="book-title" value={title} onChange={(e) => setTitle(e.target.value)} placeholder={(newContact ? [person.firstName, person.lastName].filter((x) => x.trim()).join(' ') : chosenContact.name) || t('calendars.dialog.titleHint')} data-testid="book-title" />
          </FieldRow>
          <FieldRow label={t('calendars.booking.calendar')} htmlFor="book-calendar" error={fieldError('calendarId')}>
            <CalendarPicker id="book-calendar" value={calendarId} onChange={(id) => id && changeCalendar(id)} label={t('calendars.booking.calendar')} placeholder={t('calendars.booking.pickCalendar')} />
          </FieldRow>

          <div className="flex flex-col gap-1.5">
            <div className="flex items-center justify-between gap-2">
              <span className="text-body-medium text-text">{t('calendars.booking.contact')}</span>
              <Button type="button" size="sm" variant="ghost" onClick={() => setNewContact(!newContact)} data-testid="book-new-contact">
                {newContact ? t('calendars.dialog.findContact') : t('calendars.dialog.newContact')}
              </Button>
            </div>
            {newContact ? (
              <div className="grid grid-cols-1 gap-3 sm:grid-cols-2" data-testid="book-person">
                <FieldRow label={t('booking.firstName')} htmlFor="book-first" error={fieldError('person.firstName')}>
                  <Input id="book-first" autoComplete="off" value={person.firstName} onChange={(e) => setPerson({ ...person, firstName: e.target.value })} />
                </FieldRow>
                <FieldRow label={t('booking.lastName')} htmlFor="book-last" error={fieldError('person.lastName')}>
                  <Input id="book-last" autoComplete="off" value={person.lastName} onChange={(e) => setPerson({ ...person, lastName: e.target.value })} />
                </FieldRow>
                <FieldRow label={t('booking.email')} htmlFor="book-email" error={fieldError('person.email')}>
                  <Input id="book-email" type="email" autoComplete="off" value={person.email} onChange={(e) => setPerson({ ...person, email: e.target.value })} />
                </FieldRow>
                <FieldRow label={t('booking.phone')} htmlFor="book-phone" error={fieldError('person.phone')}>
                  <Input id="book-phone" type="tel" autoComplete="off" value={person.phone} onChange={(e) => setPerson({ ...person, phone: e.target.value })} />
                </FieldRow>
              </div>
            ) : (
              <RecordPicker kind={contactKind} value={contactId} {...(chosenContact.name ? { valueLabel: chosenContact.name } : {})} onChange={(id) => setContactId(id)} label={t('calendars.booking.contact')} hint={(row) => (typeof row['email'] === 'string' ? row['email'] : undefined)} />
            )}
            {fieldError('contactId') ? <p role="alert" className="text-small text-danger">{fieldError('contactId')}</p> : null}
          </div>
          {who && !joining ? (
            <FieldRow label={t('calendars.dialog.bookedFor')} htmlFor="book-booked-for">
              <Input id="book-booked-for" autoComplete="off" value={bookedFor} onChange={(e) => setBookedFor(e.target.value)} placeholder={contactName} data-testid="book-booked-for" />
            </FieldRow>
          ) : null}

          {team.length ? (
            <FieldRow label={t('calendars.dialog.teamMember')} htmlFor="book-user">
              <Select value={userId || 'any'} onValueChange={(v) => { setUserId(v === 'any' ? '' : v); keepTime(); }}>
                <SelectTrigger id="book-user" data-testid="book-user">
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  <SelectItem value="any">{t('calendars.dialog.anyone')}</SelectItem>
                  {team.map((id) => (
                    <SelectItem key={id} value={id}>
                      {byId(id)?.name ?? id}
                    </SelectItem>
                  ))}
                </SelectContent>
              </Select>
            </FieldRow>
          ) : null}

          <FieldRow label={t('calendars.dialog.zone')} htmlFor="book-zone">
            <Combobox
              id="book-zone"
              options={zones}
              value={zone}
              valueLabel={zoneCity(zone)}
              text={{ label: t('calendars.dialog.zone'), placeholder: t('calendars.dialog.zone'), search: t('calendars.dialog.zoneSearch'), empty: t('calendars.dialog.zoneNone') }}
              onValueChange={(next) => {
                if (next) changeZone(next);
              }}
            />
          </FieldRow>

          <div className="flex flex-col gap-3">
            <Tabs value={mode} onValueChange={(v) => setMode(v === 'custom' ? 'custom' : 'slots')}>
              <TabsList aria-label={t('calendars.dialog.timeKind')}>
                <TabsTrigger value="slots" data-testid="book-mode-slots">
                  {t('calendars.dialog.defaultSlots')}
                </TabsTrigger>
                <TabsTrigger value="custom" data-testid="book-mode-custom">
                  {t('calendars.dialog.customTime')}
                </TabsTrigger>
              </TabsList>
            </Tabs>
            <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
              <FieldRow label={t('calendars.booking.date')} htmlFor="book-date">
                <DateInput id="book-date" value={date} onDate={(d) => { setDate(d); pick(null); }} data-testid="book-date" />
              </FieldRow>
              {rental && !untilSet ? (
                <FieldRow label={t('calendars.dialog.hours')} htmlFor="book-hours" error={fieldError('durationMinutes')}>
                  <Input id="book-hours" type="number" min={1} max={168} step={1} value={Math.max(1, Math.round((duration ?? 60) / 60))} onChange={(e) => { setDuration(Math.min(168, Math.max(1, Math.round(Number(e.target.value) || 1))) * 60); keepTime(); }} data-testid="book-hours" />
                </FieldRow>
              ) : null}
              {!rental && durations.length > 1 ? (
                <FieldRow label={t('calendars.dialog.length')} htmlFor="book-length">
                  <Select value={String(duration ?? durations[0] ?? '')} onValueChange={(v) => { setDuration(Number(v)); keepTime(); }}>
                    <SelectTrigger id="book-length">
                      <SelectValue />
                    </SelectTrigger>
                    <SelectContent>
                      {durations.map((d) => (
                        <SelectItem key={d} value={String(d)}>
                          {format.length(d)}
                        </SelectItem>
                      ))}
                    </SelectContent>
                  </Select>
                </FieldRow>
              ) : null}
              {mode === 'custom' ? (
                <FieldRow label={t('calendars.dialog.startTime')} htmlFor="book-time" error={fieldError('local')}>
                  <Input id="book-time" type="time" step={300} value={time} onChange={(e) => setTime(e.target.value)} data-testid="book-time" />
                </FieldRow>
              ) : null}
              {untilSet ? (
                <>
                  <FieldRow label={t('calendars.dialog.untilDate')} htmlFor="book-until-date" error={fieldError('endLocal') ?? fieldError('end')}>
                    <DateInput id="book-until-date" value={untilDate} onDate={setUntilDate} data-testid="book-until-date" />
                  </FieldRow>
                  <FieldRow label={t('calendars.dialog.untilTime')} htmlFor="book-until-time">
                    <Input id="book-until-time" type="time" step={300} value={untilTime} onChange={(e) => setUntilTime(e.target.value)} data-testid="book-until-time" />
                  </FieldRow>
                </>
              ) : null}
              {isClass ? (
                <FieldRow label={t('calendars.dialog.seats')} htmlFor="book-seats" error={fieldError('seats')}>
                  <Input id="book-seats" type="number" min={1} max={calendar?.seats ?? 1} step={1} value={seats} onChange={(e) => setSeats(Math.max(1, Math.round(Number(e.target.value) || 1)))} data-testid="book-seats" />
                </FieldRow>
              ) : null}
            </div>
            {rental ? (
              <p className="text-small text-text-muted" data-testid="book-rental-rates">
                {rental.perDay
                  ? t('calendars.dialog.rentalRates', { hour: format.micros(rental.perHour.amountMicros, rental.perHour.currency), day: format.micros(rental.perDay.amountMicros, rental.perDay.currency) })
                  : t('calendars.dialog.rentalRate', { hour: format.micros(rental.perHour.amountMicros, rental.perHour.currency) })}
              </p>
            ) : null}
            {mode === 'slots' ? (
              <>
                {slots.error ? <Notice tone="danger" title={t('calendars.slots.error')} description={slots.error.message} /> : null}
                {(slots.loading || (saneDate(date) && !day)) && calendarId ? <Skeleton className="h-16 w-full" /> : null}
                {gone ? (
                  <p role="status" className="text-body text-text" data-testid="book-time-gone">
                    {t('calendars.dialog.timeGone', { time: visitTime(calendarId, gone)?.chosen ?? inZone.time(new Date(gone)) })}
                  </p>
                ) : null}
                {slots.data && list.length === 0 ? <p className="text-body text-text-muted">{t('calendars.dialog.noSlots')}</p> : null}
                {list.length > 0 ? (
                  <div className={cn('grid gap-2', list.some((s) => visitTime(calendarId, s.start)) ? 'grid-cols-1 sm:grid-cols-2' : 'grid-cols-3 sm:grid-cols-4')} role="listbox" aria-label={t('calendars.slots.label')} data-testid="slot-list">
                    {list.map((s) => (
                      <Button key={s.start} type="button" size="sm" role="option" aria-selected={slot?.start === s.start} variant={slot?.start === s.start ? 'primary' : 'secondary'} onClick={() => pick(s)} data-testid="slot">
                        {visitTime(calendarId, s.start)?.chosen ?? inZone.time(new Date(s.start))}
                        {s.seatsLeft !== null ? <span className={cn('text-caption tabular-nums', slot?.start === s.start ? '' : 'text-text-muted')}>{s.seatsLeft === 0 ? t('calendars.slots.full') : t('calendars.slots.seatsLeft', { count: format.number(s.seatsLeft) })}</span> : null}
                      </Button>
                    ))}
                  </div>
                ) : null}
                {slots.data?.slots.length === 0 && calendarId && day ? (
                  <NextFree
                    ask={{ calendarId, timeZone: zone, ...(duration ? { durationMinutes: duration } : {}), ...(userId ? { userId } : {}) }}
                    after={day}
                    onPick={(s) => {
                      setDate(s.local.date);
                      pick(s);
                    }}
                  />
                ) : null}
                {fieldError('start') ? <p role="alert" className="text-small text-danger">{fieldError('start')}</p> : null}
              </>
            ) : null}
          </div>

          {rental === null ? (
            <div className="flex flex-col gap-3" data-testid="book-repeat">
              <RepeatEditor skipsShortMonths value={editorValue} onChange={changeRepeat} fallback={{ rule: `FREQ=WEEKLY;BYDAY=${ruleDay(date)}`, timeZone: zone, startsOn: date, startsAt: startTime ?? time }} optional idPrefix="book-repeat" error={fieldError('recurrence.rule') ?? fieldError('recurrence')} />
              {repeats ? (
                <>
                  <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
                    <FieldRow label={t('calendars.dialog.repeatEnds')} htmlFor="book-repeat-ends">
                      <Select value={ends} onValueChange={(v) => { setEnds(v === 'until' ? 'until' : 'count'); setSkipClashes(false); }}>
                        <SelectTrigger id="book-repeat-ends" data-testid="book-repeat-ends">
                          <SelectValue />
                        </SelectTrigger>
                        <SelectContent>
                          <SelectItem value="count">{t('calendars.dialog.repeatAfter')}</SelectItem>
                          <SelectItem value="until">{t('calendars.dialog.repeatOn')}</SelectItem>
                        </SelectContent>
                      </Select>
                    </FieldRow>
                    {ends === 'count' ? (
                      <FieldRow label={t('calendars.dialog.repeatTimes')} htmlFor="book-repeat-count">
                        <Input id="book-repeat-count" type="number" min={1} max={MOST_REPEATS} step={1} value={count} onChange={(e) => { setCount(Math.min(MOST_REPEATS, Math.max(1, Math.round(Number(e.target.value) || 1)))); setSkipClashes(false); }} data-testid="book-repeat-count" />
                      </FieldRow>
                    ) : (
                      <FieldRow label={t('calendars.dialog.repeatUntil')} htmlFor="book-repeat-until">
                        <DateInput id="book-repeat-until" value={until} onDate={(d) => { setUntil(d); setSkipClashes(false); }} data-testid="book-repeat-until" />
                      </FieldRow>
                    )}
                  </div>
                  {preview.error ? <Notice tone="danger" title={t('calendars.dialog.repeatError')} description={preview.error.message} /> : null}
                  {preview.loading && recurrence ? <Skeleton className="h-16 w-full" /> : null}
                  {preview.data ? (
                    <div className="flex flex-col gap-2" data-testid="book-repeat-dates">
                      <p className="text-small text-text-secondary">
                        {clashing.length
                          ? t('calendars.dialog.repeatDatesClash', { count: format.number(dates.length), clashes: format.number(clashing.length) })
                          : t('calendars.dialog.repeatDates', { count: format.number(dates.length) })}
                      </p>
                      <ul className="flex max-h-48 flex-col divide-y divide-border overflow-y-auto rounded-md border border-border" aria-label={t('calendars.dialog.repeatDatesLabel')}>
                        {dates.map((o) => (
                          <li key={o.originalDate} className="flex items-center justify-between gap-2 px-3 py-1.5 text-body" data-testid="book-repeat-date" data-clash={o.clash}>
                            <span className={cn('tabular-nums', o.clash ? 'text-text-secondary' : 'text-text', skipped.includes(o.originalDate) && 'text-text-secondary line-through')}>
                              {visitTime(calendarId, o.start)?.day ?? inZone.dateTime(new Date(o.start))}
                            </span>
                            {o.clash ? <Badge tone="danger">{t('calendars.dialog.repeatClash')}</Badge> : o.closed ? <Badge tone="warning">{t('calendars.dialog.repeatClosed')}</Badge> : o.visit ? <Badge>{t('calendars.drawer.paid.visit')}</Badge> : null}
                          </li>
                        ))}
                      </ul>
                      {clashing.length ? (
                        <label className="flex items-center gap-2 text-body text-text">
                          <Checkbox checked={skipClashes} onCheckedChange={(on) => setSkipClashes(on === true)} disabled={clashing.length === dates.length} data-testid="book-repeat-skip" />
                          {t('calendars.dialog.repeatSkip', { count: format.number(clashing.length) })}
                        </label>
                      ) : null}
                      {closed.length ? (
                        <label className="flex items-center gap-2 text-body text-text">
                          <Checkbox checked={skipClosed && canSkipClosed} onCheckedChange={(on) => setSkipClosed(on === true)} disabled={!canSkipClosed} data-testid="book-repeat-skip-closed" />
                          {t('calendars.dialog.repeatSkipClosed', { count: format.number(closed.length) })}
                        </label>
                      ) : null}
                    </div>
                  ) : null}
                </>
              ) : null}
            </div>
          ) : null}

          <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
            <FieldRow label={t('calendars.dialog.location')} htmlFor="book-location">
              <Select value={places.length || location === ELSEWHERE ? location : ''} onValueChange={setLocation}>
                <SelectTrigger id="book-location" data-testid="book-location">
                  <SelectValue placeholder={t('calendars.dialog.noLocation')} />
                </SelectTrigger>
                <SelectContent>
                  {places.map((p, i) => (
                    <SelectItem key={i} value={String(i)}>
                      {p.kind === 'address' && p.address ? p.address : t(`calendars.location.${p.kind}` as MessageKey)}
                    </SelectItem>
                  ))}
                  <SelectItem value={ELSEWHERE}>{t('calendars.dialog.elsewhere')}</SelectItem>
                </SelectContent>
              </Select>
            </FieldRow>
            {meets === 'phone' ? (
              <FieldRow label={t('calendars.dialog.callOn')} htmlFor="book-call-phone" error={fieldError('location.phone')}>
                <Input id="book-call-phone" type="tel" value={phone} onChange={(e) => setPhone(e.target.value)} placeholder={t('calendars.dialog.callOnHint')} />
              </FieldRow>
            ) : null}
            {meets === 'customer' || location === ELSEWHERE ? <AddressField id="book-address" value={address} onChange={setAddress} theirs={theirs} error={fieldError('location.address')} /> : null}
          </div>

          <IfMay tool="opportunities.list">
            <FieldRow label={t('calendars.dialog.opportunity')} htmlFor="book-opportunity" error={fieldError('opportunityId')}>
              <RecordPicker id="book-opportunity" kind={OPPORTUNITY} value={opportunityId} {...(chosenDeal.data ? { valueLabel: OPPORTUNITY.name(chosenDeal.data) } : {})} onChange={(id) => setOpportunityId(id)} label={t('calendars.dialog.opportunity')} clearable />
            </FieldRow>
          </IfMay>

          <FieldRow label={t('calendars.booking.status')} htmlFor="book-status">
            <Select value={status} onValueChange={setStatus}>
              <SelectTrigger id="book-status" data-testid="book-status">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                {(offered.includes('booked') ? offered : ['booked', ...offered]).map((s) => (
                  <SelectItem key={s} value={s}>
                    {words.status(s)}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
          </FieldRow>

          <FieldRow label={t('calendars.dialog.note')} htmlFor="book-note">
            <Textarea id="book-note" value={note} onChange={(e) => setNote(e.target.value)} data-testid="book-note" />
          </FieldRow>

          {readBack ? (
            <p className="flex flex-col border-t border-border pt-3 text-body text-text" data-testid="book-read-back">
              <span className="text-body-medium">{readBack.what}</span>
              <span>{readBack.when}</span>
              {paysWithVisits ? <span data-testid="book-visits">{visitWords.uses(visits, seats)}</span> : null}
              {repeats && preview.data ? <span data-testid="book-series-price">{seriesPays(dates.filter((o) => o.visit).length, dates.length - clashing.length, preview.data.due, preview.data.each, preview.data.total)}</span> : null}
            </p>
          ) : null}
          {tell.question}
          {deposit ? (
            <label className="flex items-center gap-2 text-body text-text">
              <Checkbox checked={askDeposit} onCheckedChange={(on) => setAskDeposit(on === true)} data-testid="book-ask-deposit" />
              {t('calendars.dialog.askDeposit', { amount: said(deposit) })}
            </label>
          ) : null}
          <div className="flex justify-end gap-2 pt-1">
            <Button type="button" variant="ghost" onClick={onClose}>
              {t('records.cancel')}
            </Button>
            <Button type="submit" variant="primary" disabled={!ready} data-testid="book-submit">
              {t(joining ? 'calendars.waiting.add' : 'calendars.booking.book')}
            </Button>
          </div>
        </form>
      </DialogContent>
    </Dialog>
  );
}
