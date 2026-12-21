// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, Checkbox, Combobox, Dialog, DialogContent, FieldRow, Input, Notice, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Skeleton, Tabs, TabsList, TabsTrigger, Textarea, cn } from '@mados/ui';
import { useEffect, useMemo, useRef, useState } from 'react';
import { timeZoneNames } from '@mados/shared/local-time';
import { DateInput } from './date-input.tsx';
import { useApi, useToolQuery } from '../../api/api-context.tsx';
import { ToolCallError } from '../../api/tools.ts';
import type { ToolInput } from '../../api/tools.generated.ts';
import { useApp } from '../../app-context.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { contactKind, opportunityKind } from '../../records/kinds.ts';
import { usePeople } from '../../shared/people.tsx';
import { CalendarPicker } from '../../shared/calendar-picker.tsx';
import { RecordPicker } from '../../shared/record-picker.tsx';
import { RepeatEditor, readRule, type Repeat } from '../../shared/repeat-editor.tsx';
import { useToast } from '../../shell/toasts.tsx';
import { BlockForm } from './block-form.tsx';
import { useContact } from './booking-names.ts';
import { useCalendarWords } from './calendar-words.ts';
import type { CalendarRow, Slot } from './types.ts';

type TimeMode = 'slots' | 'custom';
const OPPORTUNITY = opportunityKind([]);
type LocationKind = 'video' | 'phone' | 'address';

export interface BookDialogProps {
  open: boolean;
  calendars?: readonly CalendarRow[];
  initialCalendarId?: string | null;
  initialDate?: string;
  contactId?: string | null;
  opportunityId?: string | null;
  initialMinutes?: number | null;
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
  if (now === 'MONTHLY') return `FREQ=MONTHLY;BYMONTHDAY=${Number(date.slice(8, 10)) || 1}`;
  return next;
}

export function BookDialog({ open, calendars: given, initialCalendarId = null, initialDate, initialMinutes = null, contactId: initialContactId = null, opportunityId: initialOpportunityId = null, onClose }: BookDialogProps) {
  const { t, prefs, format } = useApp();
  const read = useToolQuery('calendars.list', open && !given ? {} : null);
  const calendars = useMemo(() => given ?? (read.data?.calendars ?? []).filter((c) => c.deletedAt === null), [given, read.data]);
  const startDay = initialDate ?? new Intl.DateTimeFormat('en-CA', { timeZone: prefs.timeZone, year: 'numeric', month: '2-digit', day: '2-digit' }).format(new Date());
  const api = useApi();
  const toast = useToast();
  const words = useCalendarWords();
  const [calendarId, setCalendarId] = useState<string | null>(initialCalendarId);
  const [contactId, setContactId] = useState<string | null>(null);
  const [opportunityId, setOpportunityId] = useState<string | null>(null);
  const [newContact, setNewContact] = useState(false);
  const [person, setPerson] = useState({ firstName: '', lastName: '', email: '', phone: '' });
  const [zone, setZone] = useState(prefs.timeZone);
  const [mode, setMode] = useState<TimeMode>('slots');
  const [date, setDate] = useState(startDay);
  const [slot, setSlot] = useState<Slot | null>(null);
  const [time, setTime] = useState('09:00');
  const [duration, setDuration] = useState<number | null>(null);
  const [userId, setUserId] = useState<string>('');
  const [location, setLocation] = useState<LocationKind | ''>('');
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
  const wanted = useRef<number | null>(null);
  const [seenCalendars, setSeenCalendars] = useState(0);
  if (open !== seen || (open && calendarId === null && calendars.length > 0 && seenCalendars === 0)) {
    setSeen(open);
    setSeenCalendars(calendars.length);
    if (open) {
      const first = calendars.find((c) => c.id === initialCalendarId) ?? calendars[0];
      setCalendarId(first?.id ?? null);
      setDuration(first?.durationMinutes ?? null);
      setContactId(initialContactId);
      setOpportunityId(initialOpportunityId);
      setNewContact(false);
      setPerson({ firstName: '', lastName: '', email: '', phone: '' });
      setZone(prefs.timeZone);
      setMode('slots');
      setDate(startDay);
      setSlot(null);
      setTime(initialMinutes === null ? '09:00' : hhmm(initialMinutes));
      setUserId('');
      setLocation(first?.locations[0]?.kind ?? '');
      setPhone('');
      setStatus('booked');
      setNote('');
      setTitle('');
      setSeats(1);
      setUntilDate(startDay);
      setUntilTime(hhmm(Math.min(23 * 60 + 59, (initialMinutes ?? 9 * 60) + (first?.durationMinutes ?? 60))));
      setError(null);
      wanted.current = initialMinutes;
      setTab('appointment');
      setRepeat(null);
      setEnds('count');
      setCount(10);
      setUntil('');
      setSkipClashes(false);
    }
  }
  const calendar = calendars.find((c) => c.id === calendarId);
  const slots = useToolQuery('calendars.slots.list', open && calendarId && mode === 'slots' ? { calendarId, from: date, to: date, timeZone: zone, ...(duration ? { durationMinutes: duration } : {}), ...(userId ? { userId } : {}) } : null);
  const statuses = useToolQuery('calendars.statuses.list', open ? {} : null);
  const list = useMemo(() => slots.data?.slots ?? [], [slots.data]);
  const chosenContact = useContact(contactId ?? '', contactId !== null);
  const chosenDeal = useToolQuery('opportunities.get', open && opportunityId ? { id: opportunityId } : null);

  useEffect(() => {
    if (wanted.current === null || !slots.data) return;
    const at = hhmm(wanted.current);
    wanted.current = null;
    const match = slots.data.slots.find((s) => s.local.time === at);
    if (match) setSlot(match);
    else setMode('custom');
  }, [slots.data]);

  const zones = useMemo(() => timeZoneNames(zone).map((z) => ({ id: z, label: z.replace(/_/g, ' ') })), [zone]);
  const team = calendar && calendar.assignment.mode !== 'collective' && calendar.assignment.userIds.length > 1 ? calendar.assignment.userIds : [];
  const { byId } = usePeople(open && tab === 'appointment' && team.length > 0 ? 'all' : 'none');
  const durations = calendar ? [...new Set([calendar.durationMinutes, ...calendar.durations])].sort((a, b) => a - b) : [];
  const places = calendar?.locations ?? [];
  const statusNames = (statuses.data?.statuses ?? []).map((s) => s.name).filter((n) => n !== 'cancelled' && n !== 'held');
  const who = newContact ? person.firstName.trim() !== '' : contactId !== null;
  const isClass = (calendar?.seats ?? 1) > 1;
  const rental = calendar?.rental ?? null;
  const untilSet = rental !== null && mode === 'custom';
  const when = mode === 'slots' ? slot !== null : /^\d{2}:\d{2}$/.test(time) && date !== '' && (!untilSet || (/^\d{2}:\d{2}$/.test(untilTime) && untilDate !== ''));
  const startTime = mode === 'slots' ? (slot?.local.time ?? null) : /^\d{2}:\d{2}$/.test(time) ? time : null;
  const repeats = repeat !== null && rental === null;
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
          recurrence,
        }
      : null,
  );
  const dates = preview.data?.occurrences ?? [];
  const clashing = dates.filter((o) => o.clash).map((o) => o.originalDate);
  const seriesReady = !repeats || (recurrence !== null && preview.data !== undefined && dates.length > clashing.length && (clashing.length === 0 || skipClashes));
  const ready = calendarId !== null && who && when && seriesReady && !busy;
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
      setSlot(null);
    }
    if (next.startsAt !== undefined && next.startsAt !== (startTime ?? time)) {
      setMode('custom');
      setTime(next.startsAt);
    }
    if (next.timeZone !== zone) {
      setZone(next.timeZone);
      setSlot(null);
    }
  };

  const changeCalendar = (id: string) => {
    const next = calendars.find((c) => c.id === id);
    setCalendarId(id);
    setDuration(next?.durationMinutes ?? null);
    setUserId('');
    setLocation(next?.locations[0]?.kind ?? '');
    setSlot(null);
    setSeats(1);
  };

  const book = async () => {
    if (!calendarId || !ready) return;
    setBusy(true);
    setError(null);
    const trimmed = { firstName: person.firstName.trim(), lastName: person.lastName.trim(), email: person.email.trim(), phone: person.phone.trim() };
    const input: ToolInput<'calendars.bookings.create'> = {
      calendarId,
      timeZone: zone,
      ...(newContact
        ? { person: { firstName: trimmed.firstName, ...(trimmed.lastName ? { lastName: trimmed.lastName } : {}), ...(trimmed.email ? { email: trimmed.email } : {}), ...(trimmed.phone ? { phone: trimmed.phone } : {}) } }
        : contactId
          ? { contactId }
          : {}),
      ...(mode === 'slots' && slot ? { start: slot.start } : { local: { date, time } }),
      ...(untilSet ? { endLocal: { date: untilDate, time: untilTime } } : duration ? { durationMinutes: duration } : {}),
      ...(isClass && seats > 1 ? { seats } : {}),
      ...(userId ? { userId } : mode === 'slots' && slot && team.length && slot.userIds[0] ? { userId: slot.userIds[0] } : {}),
      ...(opportunityId ? { opportunityId } : {}),
      ...(title.trim() ? { title: title.trim() } : {}),
      ...(location ? { location: { kind: location, ...(location === 'phone' && phone.trim() ? { phone: phone.trim() } : {}) } } : {}),
      ...(repeats && recurrence ? { recurrence, ...(skipClashes && clashing.length ? { exceptDates: clashing } : {}) } : {}),
    };
    try {
      const { data, entryId } = await api.change('calendars.bookings.create', input);
      const after: string[] = [];
      if (status !== data.status && status !== 'booked') {
        await api.change('calendars.bookings.update', { id: data.id, status }).catch((caught: unknown) => after.push(caught instanceof ToolCallError ? caught.message : String(caught)));
      }
      if (note.trim()) {
        await api.change('records.notes.create', { recordIds: [data.id], body: note.trim() }).catch((caught: unknown) => after.push(caught instanceof ToolCallError ? caught.message : String(caught)));
      }
      api.cache.invalidate('calendars.bookings.list', 'calendars.bookings.get', 'calendars.slots.list');
      toast({
        message: repeats ? t('calendars.dialog.seriesBooked', { count: format.number(data.occurrences.filter((o) => o.state !== 'cancelled').length) }) : t('calendars.booking.booked'),
        ...(entryId ? { actionLabel: t('records.undo'), onAction: () => void api.call('activity-log.undo', { entryId }).then(() => api.cache.invalidate('calendars.bookings.list', 'calendars.slots.list')) } : {}),
      });
      for (const message of after) toast({ message, tone: 'danger' });
      onClose();
    } catch (caught) {
      setError(caught instanceof ToolCallError ? caught : new ToolCallError({ code: 'internal', message: String(caught) }));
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
      ...(places.length && location === 'phone' ? ['location.phone'] : []),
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

          {team.length ? (
            <FieldRow label={t('calendars.dialog.teamMember')} htmlFor="book-user">
              <Select value={userId || 'any'} onValueChange={(v) => { setUserId(v === 'any' ? '' : v); setSlot(null); }}>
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
              valueLabel={zone.replace(/_/g, ' ')}
              text={{ label: t('calendars.dialog.zone'), placeholder: t('calendars.dialog.zone'), search: t('calendars.dialog.zoneSearch'), empty: t('calendars.dialog.zoneNone') }}
              onValueChange={(next) => {
                if (!next) return;
                setZone(next);
                setSlot(null);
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
                <DateInput id="book-date" value={date} onDate={(d) => { setDate(d); setSlot(null); }} data-testid="book-date" />
              </FieldRow>
              {rental && !untilSet ? (
                <FieldRow label={t('calendars.dialog.hours')} htmlFor="book-hours" error={fieldError('durationMinutes')}>
                  <Input id="book-hours" type="number" min={1} max={168} step={1} value={Math.max(1, Math.round((duration ?? 60) / 60))} onChange={(e) => { setDuration(Math.min(168, Math.max(1, Math.round(Number(e.target.value) || 1))) * 60); setSlot(null); }} data-testid="book-hours" />
                </FieldRow>
              ) : null}
              {!rental && durations.length > 1 ? (
                <FieldRow label={t('calendars.dialog.length')} htmlFor="book-length">
                  <Select value={String(duration ?? durations[0] ?? '')} onValueChange={(v) => { setDuration(Number(v)); setSlot(null); }}>
                    <SelectTrigger id="book-length">
                      <SelectValue />
                    </SelectTrigger>
                    <SelectContent>
                      {durations.map((d) => (
                        <SelectItem key={d} value={String(d)}>
                          {t('booking.minutes', { count: d })}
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
                {slots.loading && calendarId ? <Skeleton className="h-16 w-full" /> : null}
                {slots.data && list.length === 0 ? <p className="text-body text-text-muted">{t('calendars.dialog.noSlots')}</p> : null}
                {list.length > 0 ? (
                  <div className="grid grid-cols-3 gap-2 sm:grid-cols-4" role="listbox" aria-label={t('calendars.slots.label')} data-testid="slot-list">
                    {list.map((s) => (
                      <Button key={s.start} type="button" size="sm" role="option" aria-selected={slot?.start === s.start} variant={slot?.start === s.start ? 'primary' : 'secondary'} onClick={() => setSlot(s)} data-testid="slot">
                        {words.time(s.start)}
                        {s.seatsLeft !== null ? <span className={cn('text-caption tabular-nums', slot?.start === s.start ? '' : 'text-text-muted')}>{t('calendars.slots.seatsLeft', { count: format.number(s.seatsLeft) })}</span> : null}
                      </Button>
                    ))}
                  </div>
                ) : null}
                {fieldError('start') ? <p role="alert" className="text-small text-danger">{fieldError('start')}</p> : null}
              </>
            ) : null}
          </div>

          {rental === null ? (
            <div className="flex flex-col gap-3" data-testid="book-repeat">
              <RepeatEditor value={editorValue} onChange={changeRepeat} fallback={{ rule: `FREQ=WEEKLY;BYDAY=${ruleDay(date)}`, timeZone: zone, startsOn: date, startsAt: startTime ?? time }} optional idPrefix="book-repeat" error={fieldError('recurrence.rule') ?? fieldError('recurrence')} />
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
                            <span className={cn('tabular-nums', o.clash ? 'text-text-secondary' : 'text-text', o.clash && skipClashes && 'line-through')}>
                              {format.dateTime(new Date(o.start))}
                            </span>
                            {o.clash ? <Badge tone="danger">{t('calendars.dialog.repeatClash')}</Badge> : null}
                          </li>
                        ))}
                      </ul>
                      {clashing.length ? (
                        <label className="flex items-center gap-2 text-body text-text">
                          <Checkbox checked={skipClashes} onCheckedChange={(on) => setSkipClashes(on === true)} disabled={clashing.length === dates.length} data-testid="book-repeat-skip" />
                          {t('calendars.dialog.repeatSkip', { count: format.number(clashing.length) })}
                        </label>
                      ) : null}
                    </div>
                  ) : null}
                </>
              ) : null}
            </div>
          ) : null}

          {places.length ? (
            <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
              <FieldRow label={t('calendars.dialog.location')} htmlFor="book-location">
                <Select value={location} onValueChange={(v) => setLocation(v as LocationKind)}>
                  <SelectTrigger id="book-location" data-testid="book-location">
                    <SelectValue />
                  </SelectTrigger>
                  <SelectContent>
                    {places.map((p) => (
                      <SelectItem key={`${p.kind}-${p.address ?? ''}`} value={p.kind}>
                        {p.kind === 'address' && p.address ? p.address : t(`calendars.location.${p.kind}` as MessageKey)}
                      </SelectItem>
                    ))}
                  </SelectContent>
                </Select>
              </FieldRow>
              {location === 'phone' ? (
                <FieldRow label={t('calendars.dialog.callOn')} htmlFor="book-call-phone" error={fieldError('location.phone')}>
                  <Input id="book-call-phone" type="tel" value={phone} onChange={(e) => setPhone(e.target.value)} placeholder={t('calendars.dialog.callOnHint')} />
                </FieldRow>
              ) : null}
            </div>
          ) : null}

          <FieldRow label={t('calendars.dialog.opportunity')} htmlFor="book-opportunity" error={fieldError('opportunityId')}>
            <RecordPicker id="book-opportunity" kind={OPPORTUNITY} value={opportunityId} {...(chosenDeal.data ? { valueLabel: OPPORTUNITY.name(chosenDeal.data) } : {})} onChange={(id) => setOpportunityId(id)} label={t('calendars.dialog.opportunity')} clearable />
          </FieldRow>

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

          <div className="flex justify-end gap-2 pt-1">
            <Button type="button" variant="ghost" onClick={onClose}>
              {t('records.cancel')}
            </Button>
            <Button type="submit" variant="primary" disabled={!ready} data-testid="book-submit">
              {t('calendars.booking.book')}
            </Button>
          </div>
        </form>
      </DialogContent>
    </Dialog>
  );
}
