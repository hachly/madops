// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { dateOf } from '@mados/shared/local-time';
import { displayPhone } from '@mados/shared/phone';
import { Badge, Button, Dialog, DialogContent, FieldRow, Icon, Input, Mono, Notice, ScopeDialog, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Sheet, SheetContent, Skeleton, Tabs, TabsList, TabsTrigger, Textarea, cn } from '@mados/ui';
import { Link, useParams } from '@tanstack/react-router';
import { addressText } from '@mados/shared';
import { CalendarClock, Mail, MapPin, Maximize2, Phone, Video, X } from 'lucide-react';
import { useState, type ReactNode } from 'react';
import { toZonedInput, today } from '../../i18n/format.ts';
import { useApi, useToolQuery } from '../../api/api-context.tsx';
import { errorOf } from '../../api/tools.ts';
import type { ToolInput, ToolOutput } from '../../api/tools.generated.ts';
import { useApp } from '../../app-context.tsx';
import { useShownContact } from '../../shared/contact-page.ts';
import { useReadsContacts } from '../../records/list/linked-fields.ts';
import { paidBy, PaidBySelect, usePaidByWord, type PaidBy } from '../../shared/paid-by.tsx';
import { WalletSendNotice } from '../../conversations/not-sent.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { contactKind, opportunityKind } from '../../records/kinds.ts';
import { IfMay, mayShow, useMay } from '../../shared/may.tsx';
import { RecordPicker } from '../../shared/record-picker.tsx';
import { RecordAvatar } from '../../shared/contact-avatar.tsx';
import { PersonName, PersonPicker } from '../../shared/people.tsx';
import { ReadNotice } from '../../settings/access.tsx';
import { useToast } from '../../shell/toasts.tsx';
import { actionWords } from '../../shared/actions.ts';
import { AddressField, contactAddress, directionsTo } from './address-field.tsx';
import { useContact, useStaffLine, type ShownContact } from './booking-names.ts';
import { SlotPicker } from './booking-parts.tsx';
import { DateInput, ZoneNote } from '../../shared/date-input.tsx';
import { instantOf, minutesOfTime } from './calendar-layout.ts';
import { useCancelMoney } from './cancel-money.tsx';
import { useTell } from './tell-customer.tsx';
import { LOOK_DOT, lookOf, useCalendarWords } from './calendar-words.ts';
import { useChannelName } from './extras.tsx';
import { CALENDAR_SENDS } from './parts.tsx';
import { CANCEL_SCOPES, MOVE_SCOPES, offeredStatuses, statusScopes, type SeriesScope } from './occurrence.ts';
import { wentBack, type CalendarRow, type Slot } from './types.ts';
import { usePagedList } from '../../shared/pages.tsx';
import { useAct } from '../../shared/act.tsx';
import { useVisitTime } from '../../shared/visit-time.ts';

const SOURCES: ReadonlySet<string> = new Set(['booking-page', 'embed', 'staff', 'ai-agent', 'workflow', 'client-portal', 'app', 'import']);

const OPPORTUNITY = opportunityKind([]);

type ChangeTool = 'calendars.bookings.update' | 'calendars.bookings.mark-paid' | 'calendars.bookings.mark-unpaid' | 'calendars.bookings.reschedule' | 'calendars.bookings.cancel';

export function BookingSheet({ id, occurrenceDate = null, at, calendars, onClose }: { id: string | null; occurrenceDate?: string | null; at?: string; calendars: readonly CalendarRow[] | undefined; onClose: () => void }) {
  const { t } = useApp();
  const { subAccountId } = useParams({ strict: false });
  return (
    <Sheet open={id !== null} onOpenChange={(open) => (open ? null : onClose())}>
      <SheetContent title={t('calendars.booking.details')} closeLabel={t('shell.close')} className="w-120 overflow-y-auto" data-testid="booking-sheet">
        {id && subAccountId ? (
          <Link to="/s/$subAccountId/calendars/appointments/$bookingId" params={{ subAccountId, bookingId: id }} search={occurrenceDate ? { date: occurrenceDate } : at ? { at } : {}} className="inline-flex items-center gap-1.5 self-start text-small text-text-accent hover:underline" data-testid="booking-open-page">
            <Icon icon={Maximize2} size="xs" />
            {t('calendars.drawer.openPage')}
          </Link>
        ) : null}
        {id ? <AppointmentDetails key={`${id}@${occurrenceDate ?? ''}`} id={id} occurrenceDate={occurrenceDate} {...(at ? { at } : {})} calendars={calendars} onGone={onClose} /> : null}
      </SheetContent>
    </Sheet>
  );
}

function pickOccurrence(occurrences: readonly { originalDate: string; state: string; start: string | null; end: string | null }[], at: string | undefined): string | null {
  const now = Date.now();
  const found = (at ? occurrences.find((o) => o.start === at) : undefined) ?? occurrences.find((o) => o.state !== 'cancelled' && o.end !== null && Date.parse(o.end) > now) ?? occurrences.at(-1);
  return found?.originalDate ?? null;
}

const ASKED = ['calendars.bookings.update', 'payments.refunds.create'] as const;

type Asking = { kind: 'status'; status: string } | { kind: 'move' } | { kind: 'cancel' };

export function AppointmentDetails({ id, occurrenceDate = null, at, calendars, onGone }: { id: string; occurrenceDate?: string | null; at?: string; calendars: readonly CalendarRow[] | undefined; onGone?: () => void }) {
  const { t, format, prefs } = useApp();
  const act = useAct();
  const words = useCalendarWords();
  const visitTime = useVisitTime();
  const paidByWord = usePaidByWord();
  const whole = useToolQuery('calendars.bookings.get', occurrenceDate ? null : { id });
  const occurrenceOn = occurrenceDate ?? (whole.data?.series ? pickOccurrence(whole.data.occurrences, at) : null);
  const one = useToolQuery('calendars.bookings.get', occurrenceOn ? { id, occurrenceDate: occurrenceOn } : null);
  const booking = occurrenceOn ? one : whole;
  const [asking, setAsking] = useState<Asking | null>(null);
  const [movingAll, setMovingAll] = useState(false);
  const statuses = useToolQuery('calendars.statuses.list', {});
  const [moving, setMoving] = useState(false);
  const [moveScope, setMoveScope] = useState<'this' | 'following'>('this');
  const [cancelling, setCancelling] = useState(false);
  const [paying, setPaying] = useState(false);
  const [date, setDate] = useState<string>(today(prefs.timeZone));
  const [slot, setSlot] = useState<Slot | null>(null);
  const [moveMode, setMoveMode] = useState<'slots' | 'custom'>('slots');
  const [moveTime, setMoveTime] = useState('09:00');
  const [error, setError] = useState<string | null>(null);
  const { may, probe } = useMay(ASKED);
  const b = booking.data;
  const moveAt = moving ? (moveMode === 'slots' ? slot?.start : instantOf(date, minutesOfTime(moveTime), prefs.timeZone)) : null;
  const moveTo = b && moveAt ? visitTime(b.calendarId, moveAt) : null;
  const asksCancel = cancelling || asking?.kind === 'cancel';
  const tell = useTell(
    !b || b.status === 'held' || b.status === 'cancelled' || !(asksCancel || movingAll || moveAt)
      ? null
      : { calendarId: b.calendarId, change: asksCancel ? 'cancelled' : 'moved', ...(asksCancel ? { start: b.start } : moveAt ? { start: moveAt } : {}), who: { contactId: b.contactId, bookingId: b.id } },
  );
  const money = useCancelMoney(b, may !== undefined && mayShow(may, 'payments.refunds.create'));
  const staff = useStaffLine(b?.userIds ?? []);
  const calendar = calendars?.find((c) => c.id === b?.calendarId);
  const shown = { start: b?.start ?? '', end: b?.end ?? '' };
  const two = b ? visitTime(b.calendarId, b.start, b.end) : null;
  const seatsOf = calendars?.find((c) => c.id === b?.calendarId)?.seats ?? 1;
  const day = shown.start ? dateOf(Date.parse(shown.start), prefs.timeZone) : '';
  const upcoming = shown.start !== '' && Date.parse(shown.start) > Date.now();
  const seatSlots = useToolQuery('calendars.slots.list', b && seatsOf > 1 && upcoming && b.status !== 'cancelled' ? { calendarId: b.calendarId, from: day, to: day, timeZone: prefs.timeZone, durationMinutes: Math.max(1, Math.round((Date.parse(shown.end) - Date.parse(shown.start)) / 60_000)) } : null);
  const seatsLeft = seatSlots.data ? (seatSlots.data.slots.find((s) => s.start === shown.start)?.seatsLeft ?? 0) : null;

  const change = async <N extends ChangeTool>(tool: N, input: ToolInput<N>, done: MessageKey, after?: (data: ToolOutput<N>) => void) => {
    setError(null);
    const data = await act({
      tool,
      input,
      done: () => t(done),
      refresh: ['calendars.bookings.list', 'calendars.classes.list', 'calendars.bookings.get', 'calendars.slots.list', 'activity-log.list', 'payments.payments.list', 'payments.orders.list'],
      onError: (error) => {
        setError(error.message);
        return true;
      },
    });
    if (data === null) return false;
    after?.(data);
    return true;
  };

  const cancelled = b?.status === 'cancelled';
  const mayUpdate = may !== undefined && mayShow(may, 'calendars.bookings.update');
  const mayGive = mayUpdate && !cancelled && calendar !== undefined && (seatsOf === 1 || Boolean(calendar.rental));
  const price = b?.total?.amountMicros ? b.total : null;
  const owed = b && price && !cancelled && (['none', 'pending', 'part-paid'].includes(b.payment.status) || (b.payment.status === 'refunded' && b.payment.due !== null));
  const fields = calendar?.form.fields ?? [];
  const answers = b ? Object.entries(b.answers).map(([k, v]) => [k, answerText(v)] as const).filter(([, v]) => v.trim() !== '') : [];
  const statusNames = offeredStatuses((statuses.data?.statuses ?? []).map((s) => s.name).filter((n) => n !== 'cancelled' && n !== 'held'), { start: shown.start, occurrenceDate: occurrenceOn });
  const onOccurrence = occurrenceOn ? { occurrenceDate: occurrenceOn } : {};
  const setStatus = (status: string, scope?: SeriesScope) => change('calendars.bookings.update', { id: b?.id ?? id, status, ...onOccurrence, ...(scope && scope !== 'this' ? { scope } : {}) }, 'calendars.booking.statusChanged');
  const seriesPlace = b?.series?.index !== undefined && b.series.count !== undefined ? t('calendars.drawer.seriesPlace', { index: format.number(b.series.index), count: format.number(b.series.count) }) : null;
  const openMove = (all: boolean, following = false) => {
    if (!b) return;
    setMoving(!all);
    setMoveScope(following ? 'following' : 'this');
    setMovingAll(all);
    setMoveMode('slots');
    setDate(dateOf(Math.max(Date.parse(b.start), Date.now()), prefs.timeZone));
    setMoveTime(toZonedInput(b.start, all && b.series ? b.series.timeZone : prefs.timeZone).slice(11));
    setSlot(null);
  };
  const look = lookOf(b?.status ?? 'booked');
  const movesFollowing = occurrenceOn && moveScope === 'following' ? { scope: 'following' as const } : {};

  return (
    <>
        {probe}
        {booking.error ? <ReadNotice title={t('calendars.booking.readError')} error={booking.error} /> : null}
        {booking.loading ? <Skeleton className="h-32 w-full" /> : null}
        {b ? (
          <div className="flex flex-col gap-5">
            <TitleLine bookingId={b.id} title={b.title} fallback={calendar?.name ?? t('calendars.booking.details')} onSave={(next) => change('calendars.bookings.update', { id: b.id, title: next }, 'calendars.drawer.titleSaved')} />
            <ContactCard contactId={b.contactId} booked={b.contact ?? null} series={Boolean(b.series)} owesRest={Boolean(b.payment.restHoursBefore && b.payment.due && !wentBack(b.payment) && !b.payment.restInvoiceId)} onGive={cancelled || b.status === 'held' ? null : (contactId) => change('calendars.bookings.update', { id: b.id, contactId }, 'calendars.drawer.given')} />
            {upcoming && !cancelled ? <WalletSendNotice sends={CALENDAR_SENDS} /> : null}

            <div className="flex flex-wrap items-center gap-2">
              <Badge tone={cancelled ? 'danger' : look === 'showed' ? 'success' : look === 'no-show' ? 'warning' : 'accent'} data-testid="booking-status">
                <span aria-hidden className={cn('size-2 shrink-0 rounded-full', LOOK_DOT[look])} />
                {words.status(b.status, b.holdExpiresAt)}
              </Badge>
              {b.series ? <Badge tone="neutral">{t('calendars.drawer.repeats')}</Badge> : null}
            </div>

            <dl className="flex flex-col divide-y divide-border border-y border-border" data-testid="booking-facts">
              <Fact label={t('calendars.list.when')}>
                <span className="flex items-center gap-2">
                  <Icon icon={CalendarClock} size="sm" className="shrink-0 text-text-muted" />
                  <Mono data-testid="booking-time">
                    {format.dateTime(new Date(shown.start))}
                    {' – '}
                    {format.zonedTime(new Date(shown.end))}
                  </Mono>
                </span>
                {two ? <Mono data-testid="booking-time-there">{two.there}</Mono> : null}
                {b.timeZone !== prefs.timeZone && !(two && b.timeZone === calendar?.timeZone) ? <span className="text-small text-text-muted">{t('calendars.drawer.bookedIn', { zone: b.timeZone.replace(/_/g, ' ') })}</span> : null}
              </Fact>
              {seriesPlace ? (
                <Fact label={t('calendars.drawer.series')}>
                  <span data-testid="booking-series">{seriesPlace}</span>
                </Fact>
              ) : null}
              <Fact label={t('calendars.booking.calendar')}>{calendar?.name ?? (calendars ? t('calendars.drawer.calendarGone') : '')}</Fact>
              {mayGive || b.userIds.length ? (
                <Fact label={t('calendars.drawer.team')}>
                  {mayGive ? (
                    <span className="flex flex-col gap-1" data-testid="booking-staff">
                      {(b.userIds.length ? b.userIds : [null]).map((userId) => (
                        <PersonPicker
                          key={userId ?? ''}
                          label={t('calendars.drawer.team')}
                          value={userId}
                          exclude={b.userIds.filter((other) => other !== userId)}
                          {...(calendar ? { onCalendar: calendar.assignment.userIds } : {})}
                          onChange={(next) => {
                            if (next !== null && next !== userId) void change('calendars.bookings.update', { id: b.id, userIds: b.userIds.length ? b.userIds.map((was) => (was === userId ? next : was)) : [next] }, 'calendars.drawer.given');
                          }}
                        />
                      ))}
                    </span>
                  ) : (
                    <span data-testid="booking-staff">{staff || <PersonName userId={b.userIds[0] ?? ''} />}</span>
                  )}
                </Fact>
              ) : null}
              {b.resourceIds.length ? (
                <Fact label={t('calendars.drawer.resource')}>
                  <Resources ids={b.resourceIds} among={calendar?.resources?.pick === 'one-of' ? calendar.resources.resourceIds : null} onMove={cancelled || seatsOf > 1 || !mayUpdate ? null : (resourceIds) => void change('calendars.bookings.update', { id: b.id, resourceIds }, 'calendars.drawer.resourceChanged')} />
                </Fact>
              ) : null}
              <Fact label={t('calendars.dialog.location')}>
                <Place key={b.location.address ?? ''} location={b.location} contactId={b.contactId} onSave={cancelled ? null : (address) => change('calendars.bookings.update', { id: b.id, address }, 'calendars.drawer.addressSaved')} />
              </Fact>
              {seatsOf > 1 ? (
                <Fact label={t('calendars.drawer.seats')}>
                  <span data-testid="booking-seats">
                    {t('calendars.drawer.seatsTaken', { count: format.number(b.seats) })}
                    {seatsLeft !== null ? ` · ${t('calendars.slots.seatsLeft', { count: format.number(seatsLeft) })}` : ''}
                  </span>
                </Fact>
              ) : null}
              {b.bookedFor ? (
                <Fact label={t('calendars.drawer.bookedFor')}>
                  <span data-testid="booking-booked-for">{b.bookedFor}</span>
                </Fact>
              ) : null}
              {b.guests.length ? (
                <Fact label={t('calendars.drawer.guests')}>
                  <ul className="flex flex-col">
                    {b.guests.map((g) => (
                      <li key={g.email}>
                        {g.name} <span className="text-text-muted">{g.email}</span>
                      </li>
                    ))}
                  </ul>
                </Fact>
              ) : null}
              {answers.map(([key, value]) => (
                <Fact key={key} label={fields.find((f) => f.key === key)?.label ?? key}>
                  <span className="whitespace-pre-wrap">{value}</span>
                </Fact>
              ))}
              {b.payment.status !== 'none' || b.total || b.payment.visit ? (
                <Fact label={t('calendars.drawer.payment')}>
                  <span data-testid="booking-payment">
                    {b.payment.visit ? t('calendars.drawer.paid.visit') : b.payment.status === 'none' && owed ? t('calendars.drawer.paid.open', { amount: format.micros(price.amountMicros, price.currency) }) : t(`calendars.drawer.paid.${wentBack(b.payment) ? 'refunded' : b.payment.status}` as MessageKey)}
                    {b.payment.byHand && b.payment.status !== 'refunded' ? ` · ${paidByWord(b.payment.byHand)}` : ''}
                    {b.payment.paid ? ` · ${t('calendars.drawer.paidAmount', { amount: format.micros(b.payment.paid.amountMicros, b.payment.paid.currency) })}` : ''}
                    {b.payment.due && b.payment.status !== 'paid' ? ` · ${t('calendars.drawer.dueAmount', { amount: format.micros(b.payment.due.amountMicros, b.payment.due.currency) })}` : ''}
                    {b.payment.refunded ? ` · ${t('calendars.drawer.refundedAmount', { amount: format.micros(b.payment.refunded.amountMicros, b.payment.refunded.currency) })}` : ''}
                  </span>
                  {b.lines.some((line) => line.each) && !b.payment.visit ? <span className="text-small text-text-muted">{t('calendars.scope.all')}</span> : null}
                  {owed ? (
                    <IfMay tool="payments.orders.mark-paid">
                      <button type="button" className="self-start text-small text-text-accent hover:underline" onClick={() => setPaying(true)} data-testid="booking-mark-paid">
                        {t('calendars.drawer.markPaid')}
                      </button>
                    </IfMay>
                  ) : null}
                  {b.payment.byHand && ['paid', 'part-paid'].includes(b.payment.status) && !b.payment.refunded ? (
                    <IfMay tool="payments.refunds.create">
                      <button type="button" className="self-start text-small text-text-accent hover:underline" onClick={() => void change('calendars.bookings.mark-unpaid', { id: b.id }, 'calendars.drawer.markedUnpaid')} data-testid="booking-mark-unpaid">
                        {t('calendars.drawer.markUnpaid')}
                      </button>
                    </IfMay>
                  ) : null}
                </Fact>
              ) : null}
              <IfMay tool="opportunities.list">
                <Fact label={t('calendars.dialog.opportunity')}>
                  <OpportunityLink
                    id={b.opportunityId}
                    onChange={(opportunityId) => void change('calendars.bookings.update', { id: b.id, opportunityId }, opportunityId ? 'calendars.drawer.linked' : 'calendars.drawer.unlinked')}
                  />
                </Fact>
              </IfMay>
              <Fact label={t('calendars.drawer.source')}>
                <span data-testid="booking-source">{b.source === null ? t('calendars.drawer.from.other') : SOURCES.has(b.source) ? t(`calendars.drawer.from.${b.source}` as MessageKey) : b.source}</span>
              </Fact>
              {b.bookedAs && !b.bookedFor ? (
                <Fact label={t('calendars.drawer.bookedAs')}>
                  <span data-testid="booking-booked-as">{[b.bookedAs.firstName, b.bookedAs.lastName].filter(Boolean).join(' ')}</span>
                </Fact>
              ) : null}
              {b.bookedAs?.phone ? <Fact label={t('calendars.drawer.phoneGiven')}><bdi data-testid="booking-phone-given">{displayPhone(b.bookedAs.phone)}</bdi></Fact> : null}
              {b.reschedules > 0 ? <Fact label={t('calendars.drawer.moved')}>{t('calendars.drawer.movedTimes', { count: format.number(b.reschedules) })}</Fact> : null}
              <Fact label={t('calendars.drawer.added')}>{format.dateTime(new Date(b.createdAt))}</Fact>
            </dl>

            {error ? <Notice tone="danger" title={t('calendars.booking.refused')} description={error} /> : null}
            {!cancelled && !(occurrenceOn && b.status === 'held') ? (
              <FieldRow label={t('calendars.booking.status')} htmlFor="booking-status-select">
                <Select
                  value={b.status}
                  onValueChange={(status) => {
                    if (occurrenceOn && statusScopes(status).length > 1) setAsking({ kind: 'status', status });
                    else void setStatus(status);
                  }}
                >
                  <SelectTrigger id="booking-status-select" data-testid="booking-status-select">
                    <SelectValue />
                  </SelectTrigger>
                  <SelectContent>
                    {(statusNames.includes(b.status) ? statusNames : [b.status, ...statusNames]).map((s) => (
                      <SelectItem key={s} value={s}>
                        {words.status(s)}
                      </SelectItem>
                    ))}
                  </SelectContent>
                </Select>
              </FieldRow>
            ) : null}
            {moving ? (
              <div className="flex flex-col gap-3 border-t border-border pt-3" data-testid="reschedule">
                <Tabs value={moveMode} onValueChange={(v) => setMoveMode(v === 'custom' ? 'custom' : 'slots')}>
                  <TabsList aria-label={t('calendars.dialog.timeKind')}>
                    <TabsTrigger value="slots" data-testid="reschedule-mode-slots">
                      {t('calendars.dialog.defaultSlots')}
                    </TabsTrigger>
                    <TabsTrigger value="custom" data-testid="reschedule-mode-custom">
                      {t('calendars.dialog.customTime')}
                    </TabsTrigger>
                  </TabsList>
                </Tabs>
                {moveMode === 'slots' ? (
                  <SlotPicker calendarId={b.calendarId} booking={{ bookingId: b.id, ...onOccurrence }} date={date} onDate={(d) => { setDate(d); setSlot(null); }} value={slot} onPick={setSlot} />
                ) : (
                  <>
                    <div className="grid gap-x-3 sm:grid-cols-2">
                      <FieldRow label={t('calendars.booking.date')} htmlFor="move-date">
                        <DateInput id="move-date" value={date} onDate={setDate} data-testid="reschedule-date" />
                      </FieldRow>
                      <FieldRow label={t('calendars.dialog.startTime')} htmlFor="move-time">
                        <Input id="move-time" type="time" step={300} value={moveTime} onChange={(e) => setMoveTime(e.target.value)} data-testid="reschedule-time" />
                        <ZoneNote zone={prefs.timeZone} at={b.start} className="block pt-1" />
                      </FieldRow>
                    </div>
                    {moveTo ? <p className="text-body text-text" data-testid="reschedule-both">{moveTo.day}</p> : null}
                  </>
                )}
                {tell.question}
                <div className="flex justify-end gap-2">
                  <Button variant="ghost" onClick={() => setMoving(false)}>
                    {t('records.cancel')}
                  </Button>
                  <Button
                    variant="primary"
                    disabled={moveMode === 'slots' ? !slot : date === '' || !/^\d{2}:\d{2}$/.test(moveTime)}
                    data-testid="reschedule-submit"
                    onClick={() =>
                      void (moveMode === 'slots'
                        ? slot && change('calendars.bookings.reschedule', { id: b.id, start: slot.start, ...onOccurrence, ...movesFollowing, ...tell.answer }, 'calendars.booking.rescheduled').then((ok) => ok && setMoving(false))
                        : change('calendars.bookings.reschedule', { id: b.id, local: { date, time: moveTime }, timeZone: prefs.timeZone, ...onOccurrence, ...movesFollowing, ...tell.answer }, 'calendars.booking.rescheduled').then((ok) => ok && setMoving(false)))
                    }
                  >
                    {t('calendars.booking.moveHere')}
                  </Button>
                </div>
              </div>
            ) : null}
            {movingAll ? (
              <div className="flex flex-col gap-3 border-t border-border pt-3" data-testid="reschedule-series">
                <FieldRow label={t('calendars.drawer.seriesTime')} htmlFor="move-series-time">
                  <Input id="move-series-time" type="time" step={300} value={moveTime} onChange={(e) => setMoveTime(e.target.value)} data-testid="reschedule-series-time" />
                  <ZoneNote zone={b.series?.timeZone ?? b.timeZone} at={b.start} className="block pt-1" />
                </FieldRow>
                {tell.question}
                <div className="flex justify-end gap-2">
                  <Button variant="ghost" onClick={() => setMovingAll(false)}>
                    {t('records.cancel')}
                  </Button>
                  <Button
                    variant="primary"
                    disabled={!/^\d{2}:\d{2}$/.test(moveTime)}
                    data-testid="reschedule-series-submit"
                    onClick={() => void change('calendars.bookings.reschedule', { id: b.id, seriesStartsAt: moveTime, ...tell.answer }, 'calendars.drawer.seriesMoved').then((ok) => ok && setMovingAll(false))}
                  >
                    {t('calendars.drawer.moveSeries')}
                  </Button>
                </div>
              </div>
            ) : null}
            {cancelling ? (
              <div className="flex flex-col gap-2 border-t border-border pt-3" data-testid="cancel-confirm">
                <p className="text-body text-text">{t('calendars.drawer.cancelSure')}</p>
                {money.said()}
                {tell.question}
                <div className="flex flex-wrap justify-end gap-2">
                  <Button variant="ghost" onClick={() => setCancelling(false)}>
                    {t('calendars.drawer.keep')}
                  </Button>
                  {b.seats > 1 && b.series === null ? (
                    <Button data-testid="booking-place-back" onClick={() => void change('calendars.bookings.cancel', { id: b.id, keepSeats: b.seats - 1, ...money.answer(), ...tell.answer }, 'calendars.drawer.placeBack').then((ok) => ok && setCancelling(false))}>
                      {money.ofAPlace ? t('calendars.drawer.givePlaceBack', { amount: money.ofAPlace }) : t('booking.manageGiveBack')}
                    </Button>
                  ) : null}
                  <Button variant="danger" data-testid="booking-cancel-confirm" onClick={() => void change('calendars.bookings.cancel', { id: b.id, ...money.answer(), ...tell.answer }, 'calendars.booking.cancelled').then((ok) => ok && setCancelling(false))}>
                    {t('calendars.booking.cancel')}
                  </Button>
                </div>
              </div>
            ) : null}
            {!cancelled && !moving && !movingAll && !cancelling ? (
              <div className="flex flex-wrap gap-2">
                <Button onClick={() => (occurrenceOn ? setAsking({ kind: 'move' }) : openMove(false))} data-testid="reschedule-open">
                  <Icon icon={CalendarClock} size="sm" />
                  {t('calendars.booking.reschedule')}
                </Button>
                <Button variant="danger" onClick={() => (occurrenceOn ? setAsking({ kind: 'cancel' }) : setCancelling(true))} data-testid="booking-cancel">
                  <Icon icon={X} size="sm" />
                  {t('calendars.booking.cancel')}
                </Button>
              </div>
            ) : null}

            {paying ? <MarkPaid rest={b.payment.status === 'pending' ? (b.rest?.amount ?? null) : null} onClose={() => setPaying(false)} onPaid={(by, paidOn) => change('calendars.bookings.mark-paid', { id: b.id, ...by, ...(paidOn ? { paidOn } : {}) }, 'calendars.drawer.markedPaid')} /> : null}
            <ScopeDialog
              open={asking !== null}
              title={asking?.kind === 'cancel' ? t('calendars.scope.cancelTitle') : asking?.kind === 'move' ? t('calendars.scope.moveTitle') : t('calendars.scope.statusTitle', { status: asking?.kind === 'status' ? words.status(asking.status) : '' })}
              {...(seriesPlace ? { description: seriesPlace } : {})}
              label={t('calendars.scope.label')}
              options={(asking?.kind === 'cancel' ? CANCEL_SCOPES : asking?.kind === 'move' ? MOVE_SCOPES : statusScopes(asking?.kind === 'status' ? asking.status : '')).map((scope) => ({ value: scope, label: t(`calendars.scope.${scope}` as MessageKey) }))}
              confirmLabel={asking?.kind === 'cancel' ? t('calendars.booking.cancel') : asking?.kind === 'move' ? t('calendars.scope.next') : t('records.save')}
              cancelLabel={asking?.kind === 'cancel' ? t('calendars.drawer.keep') : t('records.cancel')}
              closeLabel={t('shell.close')}
              tone={asking?.kind === 'cancel' ? 'danger' : 'primary'}
              onCancel={() => setAsking(null)}
              onConfirm={(value) => {
                const scope: SeriesScope = value === 'all' ? 'all' : value === 'following' ? 'following' : 'this';
                const asked = asking;
                setAsking(null);
                if (asked?.kind === 'status') void setStatus(asked.status, scope);
                else if (asked?.kind === 'move') openMove(scope === 'all', scope === 'following');
                else if (asked?.kind === 'cancel')
                  void change(
                    'calendars.bookings.cancel',
                    { id: b.id, ...(scope === 'all' ? {} : onOccurrence), ...(scope === 'following' ? { scope } : {}), ...money.answer(scope), ...tell.answer },
                    scope === 'this' ? 'calendars.booking.cancelled' : scope === 'following' ? 'calendars.drawer.followingCancelled' : 'calendars.drawer.seriesCancelled',
                    (done) => {
                      if (occurrenceOn && !done.occurrences.some((o) => o.originalDate === occurrenceOn)) onGone?.();
                    },
                  );
              }}
            >
              {asking?.kind === 'cancel'
                ? (scope) => (
                    <>
                      {money.said(scope)}
                      {tell.question}
                    </>
                  )
                : null}
            </ScopeDialog>

            <Notes bookingId={b.id} noteIds={b.noteIds} />
            <History bookingId={b.id} />
          </div>
        ) : null}
    </>
  );
}

function answerText(value: unknown): string {
  if (value === null || value === undefined) return '';
  if (typeof value === 'string') return value;
  if (typeof value === 'number' || typeof value === 'boolean') return String(value);
  if (Array.isArray(value)) return value.map(answerText).join(', ');
  return addressText(value) ?? JSON.stringify(value);
}

function TitleLine({ bookingId, title, fallback, onSave }: { bookingId: string; title: string | null; fallback: string; onSave: (title: string | null) => Promise<boolean> }) {
  const { t } = useApp();
  const [editing, setEditing] = useState(false);
  const [text, setText] = useState(title ?? '');
  if (!editing) {
    return (
      <div className="flex min-w-0 items-center gap-2">
        <h3 className="min-w-0 truncate text-title-sm text-text" data-testid="booking-title">
          {title ?? fallback}
        </h3>
        <Button size="sm" variant="ghost" onClick={() => { setText(title ?? ''); setEditing(true); }} data-testid="booking-title-edit">
          {t('calendars.drawer.change')}
        </Button>
      </div>
    );
  }
  return (
    <form
      className="flex items-center gap-2"
      onSubmit={(event) => {
        event.preventDefault();
        void onSave(text.trim() ? text.trim() : null).then((ok) => ok && setEditing(false));
      }}
    >
      <Input id={`title-${bookingId}`} value={text} onChange={(e) => setText(e.target.value)} placeholder={t('calendars.dialog.titleHint')} aria-label={t('calendars.dialog.title')} autoFocus data-testid="booking-title-input" />
      <Button type="submit" size="sm" variant="primary">
        {t('records.save')}
      </Button>
      <Button type="button" size="sm" variant="ghost" onClick={() => setEditing(false)}>
        {t('records.cancel')}
      </Button>
    </form>
  );
}

function Place({ location, contactId, onSave }: { location: ToolOutput<'calendars.bookings.get'>['location']; contactId: string; onSave: ((address: string) => Promise<boolean>) | null }) {
  const { t } = useApp();
  const theirs = contactAddress(useContact(contactId).row);
  const hidden = location.address === 'hidden';
  const address = hidden ? null : (location.address ?? (location.kind === 'customer' ? theirs : null));
  const [typed, setTyped] = useState<string | null>(null);
  if (typed !== null && onSave) {
    return (
      <form
        className="flex flex-col gap-2"
        onSubmit={(event) => {
          event.preventDefault();
          void onSave(typed.trim()).then((ok) => ok && setTyped(null));
        }}
      >
        <AddressField id="booking-address" value={typed} onChange={setTyped} theirs={theirs} />
        <div className="flex justify-end gap-2">
          <Button type="button" size="sm" variant="ghost" onClick={() => setTyped(null)}>
            {t('records.cancel')}
          </Button>
          <Button type="submit" size="sm" variant="primary" disabled={!typed.trim()} data-testid="booking-address-save">
            {t('records.save')}
          </Button>
        </div>
      </form>
    );
  }
  return (
    <>
      {location.kind !== 'none' || address ? (
        <span className="flex min-w-0 items-start gap-2" data-testid="booking-place">
          <Icon icon={location.kind === 'video' ? Video : MapPin} size="sm" className="mt-0.5 shrink-0 text-text-muted" />
          {location.videoUrl ? (
            <a href={location.videoUrl} target="_blank" rel="noreferrer" className="truncate text-text-accent hover:underline">
              {location.videoUrl}
            </a>
          ) : (
            <span className="min-w-0 break-words"><bdi>{address ?? (hidden ? t('calendars.drawer.addressHidden') : location.phone ? displayPhone(location.phone) : t(`calendars.location.${location.kind}` as MessageKey))}</bdi></span>
          )}
        </span>
      ) : null}
      <span className="flex flex-wrap gap-x-4 text-small">
        {address ? (
          <a href={directionsTo(address)} target="_blank" rel="noreferrer" className="text-text-accent hover:underline" data-testid="booking-directions">
            {t('calendars.drawer.directions')}
          </a>
        ) : null}
        {onSave ? (
          <IfMay tool="calendars.bookings.update">
            <button type="button" className="text-text-accent hover:underline" onClick={() => setTyped(address ?? '')} data-testid="booking-address-edit">
              {t(address || hidden ? 'calendars.drawer.changeAddress' : 'calendars.drawer.addAddress')}
            </button>
          </IfMay>
        ) : null}
      </span>
    </>
  );
}

function Fact({ label, children }: { label: string; children: ReactNode }) {
  return (
    <div className="grid grid-cols-3 gap-3 py-2">
      <dt className="text-small text-text-muted">{label}</dt>
      <dd className="col-span-2 flex min-w-0 flex-col gap-0.5 text-body text-text">{children}</dd>
    </div>
  );
}

function MarkPaid({ rest, onPaid, onClose }: { rest: { amountMicros: number; currency: string } | null; onPaid: (by: PaidBy, paidOn: string) => Promise<boolean>; onClose: () => void }) {
  const { t, prefs, format } = useApp();
  const now = today(prefs.timeZone);
  const [method, setMethod] = useState('cash');
  const [paidOn, setPaidOn] = useState<string>(now);
  const [busy, setBusy] = useState(false);
  return (
    <Dialog open onOpenChange={(open) => (open ? null : onClose())}>
      <DialogContent title={t('calendars.drawer.markPaid')} closeLabel={t('shell.close')} data-testid="booking-paid-dialog">
        <form
          className="flex flex-col gap-4"
          onSubmit={(event) => {
            event.preventDefault();
            setBusy(true);
            void onPaid(paidBy(method), paidOn === now ? '' : paidOn).then(onClose);
          }}
        >
          <FieldRow label={t('calendars.drawer.paidBy')} htmlFor="booking-paid-by">
            <PaidBySelect id="booking-paid-by" value={method} onChange={setMethod} />
          </FieldRow>
          <FieldRow label={t('calendars.drawer.paidOn')} htmlFor="booking-paid-on">
            <DateInput id="booking-paid-on" value={paidOn} max={now} onDate={setPaidOn} />
          </FieldRow>
          {rest ? (
            <p className="text-small text-text-muted" data-testid="booking-paid-rest">
              {t('calendars.drawer.depositRest', { rest: format.micros(rest.amountMicros, rest.currency) })}
            </p>
          ) : null}
          <div className="flex justify-end gap-2">
            <Button type="button" variant="ghost" onClick={onClose}>
              {t('records.cancel')}
            </Button>
            <Button type="submit" variant="primary" disabled={busy || !paidOn} data-testid="booking-paid-save">
              {t('calendars.drawer.markPaid')}
            </Button>
          </div>
        </form>
      </DialogContent>
    </Dialog>
  );
}

function Resources({ ids, among, onMove }: { ids: readonly string[]; among: readonly string[] | null; onMove: ((ids: string[]) => void) | null }) {
  const { t } = useApp();
  const { data } = useToolQuery('calendars.resources.list', {});
  const all = data?.resources ?? [];
  const nameOf = (id: string) => all.find((r) => r.id === id)?.name ?? '';
  if (!data) return <Skeleton className="h-8 w-full" />;
  if (!onMove) return <span data-testid="booking-resource">{ids.map(nameOf).filter(Boolean).join(', ')}</span>;
  return (
    <span className="flex flex-col gap-1">
      {ids.map((id) => (
        <Select key={id} value={id} onValueChange={(next) => (next === id ? null : onMove(ids.map((was) => (was === id ? next : was))))}>
          <SelectTrigger aria-label={t('calendars.drawer.resource')} data-testid="booking-resource">
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            {all
              .filter((r) => r.id === id || (!ids.includes(r.id) && (among === null || among.includes(r.id))))
              .map((r) => (
                <SelectItem key={r.id} value={r.id}>
                  {r.name}
                </SelectItem>
              ))}
          </SelectContent>
        </Select>
      ))}
    </span>
  );
}

function ContactCard({ contactId, booked, series, owesRest, onGive }: { contactId: string; booked: ShownContact['row']; series: boolean; owesRest: boolean; onGive: ((contactId: string) => Promise<boolean>) | null }) {
  const { t } = useApp();
  const { subAccountId } = useParams({ strict: false });
  const contact = useShownContact(contactId);
  const opens = useReadsContacts();
  const [giving, setGiving] = useState(false);
  const [next, setNext] = useState<string | null>(null);
  const row = contact.data ?? booked;
  if (contact.loading) return <Skeleton className="h-12 w-full" />;
  const name = row ? contactKind.name(row) || t('shared.record.unnamed') : t('automation.history.someone');
  const email = row && typeof row['email'] === 'string' ? row['email'] : '';
  const phone = row && typeof row['phone'] === 'string' ? row['phone'] : '';
  if (giving && onGive) {
    return (
      <form
        className="flex flex-col gap-2"
        onSubmit={(event) => {
          event.preventDefault();
          if (next) void onGive(next).then((ok) => ok && setGiving(false));
        }}
        data-testid="booking-give"
      >
        <RecordPicker kind={contactKind} value={next} onChange={setNext} label={t('calendars.drawer.giveTo')} placeholder={t('calendars.drawer.giveTo')} hint={(r) => (typeof r['email'] === 'string' ? r['email'] : undefined)} />
        <p className="text-small text-text-muted">
          {t(series ? 'calendars.drawer.giveSeriesHint' : 'calendars.drawer.giveHint')}
          {owesRest ? ` ${t('calendars.drawer.giveRestByInvoice')}` : ''}
        </p>
        <div className="flex justify-end gap-2">
          <Button type="button" size="sm" variant="ghost" onClick={() => setGiving(false)}>
            {t('records.cancel')}
          </Button>
          <Button type="submit" size="sm" variant="primary" disabled={!next || next === contactId} data-testid="booking-give-save">
            {t('calendars.drawer.give')}
          </Button>
        </div>
      </form>
    );
  }
  return (
    <div className="flex items-start gap-3" data-testid="booking-contact">
      <RecordAvatar row={row} name={name} size={44} />
      <div className="flex min-w-0 flex-1 flex-col gap-0.5">
        {contact.data && opens && subAccountId ? (
          <Link to="/s/$subAccountId/contacts/$recordId" params={{ subAccountId, recordId: contactId }} className="truncate text-heading text-text hover:underline" data-testid="booking-contact-link">
            {name}
          </Link>
        ) : (
          <span className="truncate text-heading text-text">{name}</span>
        )}
        {email ? (
          <a href={`mailto:${email}`} className="flex min-w-0 items-center gap-1.5 text-small text-text-secondary hover:text-text">
            <Icon icon={Mail} size="xs" className="shrink-0 text-text-muted" />
            <span className="truncate">{email}</span>
          </a>
        ) : null}
        {phone ? (
          <a href={`tel:${phone}`} className="flex min-w-0 items-center gap-1.5 text-small text-text-secondary hover:text-text">
            <Icon icon={Phone} size="xs" className="shrink-0 text-text-muted" />
            <span className="truncate"><bdi>{displayPhone(phone)}</bdi></span>
          </a>
        ) : null}
      </div>
      {onGive ? (
        <IfMay tool="calendars.bookings.update">
          <Button size="sm" variant="ghost" aria-label={t('calendars.drawer.giveTo')} onClick={() => { setNext(null); setGiving(true); }} data-testid="booking-give-open">
            {t('calendars.drawer.change')}
          </Button>
        </IfMay>
      ) : null}
    </div>
  );
}

function OpportunityLink({ id, onChange }: { id: string | null; onChange: (id: string | null) => void }) {
  const { t } = useApp();
  const { subAccountId } = useParams({ strict: false });
  const [editing, setEditing] = useState(false);
  const deal = useToolQuery('opportunities.get', id ? { id } : null);
  const name = deal.data ? OPPORTUNITY.name(deal.data) || t('shared.record.unnamed') : null;
  if (editing || !id) {
    return (
      <span className="flex min-w-0 items-center gap-1" data-testid="booking-opportunity-pick">
        <span className="min-w-0 flex-1">
          <RecordPicker
            kind={OPPORTUNITY}
            value={id}
            onChange={(next) => {
              setEditing(false);
              if (next !== id) onChange(next);
            }}
            label={t('calendars.dialog.opportunity')}
            clearable
          />
        </span>
        {editing ? (
          <Button size="icon-sm" variant="ghost" aria-label={t('records.cancel')} onClick={() => setEditing(false)}>
            <Icon icon={X} size="sm" />
          </Button>
        ) : null}
      </span>
    );
  }
  return (
    <span className="flex min-w-0 items-center gap-2" data-testid="booking-opportunity">
      {subAccountId && deal.data ? (
        <Link to="/s/$subAccountId/opportunities/$recordId" params={{ subAccountId, recordId: id }} className="min-w-0 truncate text-text-accent hover:underline">
          {name}
        </Link>
      ) : (
        <span className="min-w-0 truncate text-text-muted">{deal.loading ? '' : t('calendars.drawer.opportunityHidden')}</span>
      )}
      <Button size="sm" variant="ghost" onClick={() => setEditing(true)} data-testid="booking-opportunity-change">
        {t('calendars.drawer.change')}
      </Button>
    </span>
  );
}

function Notes({ bookingId, noteIds }: { bookingId: string; noteIds: readonly string[] }) {
  const { t } = useApp();
  const api = useApi();
  const toast = useToast();
  const [body, setBody] = useState('');
  const [busy, setBusy] = useState(false);
  const add = async () => {
    if (!body.trim()) return;
    setBusy(true);
    try {
      await api.change('records.notes.create', { recordIds: [bookingId], body: body.trim() });
      setBody('');
      api.cache.invalidate('calendars.bookings.get', 'activity-log.list');
    } catch (caught) {
      toast({ message: errorOf(caught).message, tone: 'danger' });
    } finally {
      setBusy(false);
    }
  };
  return (
    <section className="flex flex-col gap-2 border-t border-border pt-4" aria-label={t('calendars.drawer.notes')} data-testid="booking-notes">
      <h3 className="text-body-medium text-text">{t('calendars.drawer.notes')}</h3>
      {[...noteIds].reverse().map((id) => (
        <NoteItem key={id} id={id} />
      ))}
      <Textarea value={body} onChange={(e) => setBody(e.target.value)} aria-label={t('calendars.drawer.addNote')} data-testid="booking-note-input" />
      <Button size="sm" className="self-end" disabled={busy || !body.trim()} onClick={() => void add()} data-testid="booking-note-add">
        {t('calendars.drawer.addNote')}
      </Button>
    </section>
  );
}

function NoteItem({ id }: { id: string }) {
  const note = useToolQuery('records.notes.get', { id });
  if (note.loading) return <Skeleton className="h-10 w-full" />;
  if (!note.data || note.data.deletedAt) return null;
  return (
    <div className="flex flex-col gap-1 rounded-md bg-surface-subtle px-3 py-2" data-testid="booking-note">
      <p className="text-body whitespace-pre-wrap text-text">{note.data.body}</p>
      {note.data.createdBy.kind === 'user' ? (
        <span className="text-caption text-text-muted">
          <PersonName userId={note.data.createdBy.id} />
        </span>
      ) : null}
    </div>
  );
}

function textOf(state: unknown, key: string): string | null {
  if (!state || typeof state !== 'object' || !(key in state)) return null;
  const value: unknown = (state as Record<string, unknown>)[key];
  return typeof value === 'string' ? value : null;
}

function occurrencesIn(state: unknown): { originalDate: string; start: string | null; status: string }[] {
  const list: unknown = state && typeof state === 'object' && 'occurrences' in state ? state.occurrences : null;
  if (!Array.isArray(list)) return [];
  return list.flatMap((o: unknown) => {
    const originalDate = textOf(o, 'originalDate');
    const status = textOf(o, 'status');
    return originalDate !== null && status !== null ? [{ originalDate, start: textOf(o, 'start'), status }] : [];
  });
}

function remindersIn(state: unknown) {
  const list = state && typeof state === 'object' && 'reminders' in state ? state.reminders : null;
  if (!Array.isArray(list)) return [];
  return list.flatMap((r: unknown) => {
    const id = textOf(r, 'id');
    const channel = textOf(r, 'channel');
    return id && channel ? [{ id, channel, status: textOf(r, 'status'), detail: textOf(r, 'detail'), runsAt: textOf(r, 'runsAt') }] : [];
  });
}

function History({ bookingId }: { bookingId: string }) {
  const { t, format } = useApp();
  const words = useCalendarWords();
  const channelName = useChannelName();
  const log = usePagedList('activity-log.list', { recordId: bookingId, limit: 20 });
  const entries = log.data?.entries ?? [];
  if (log.error) return null;
  const said = (action: string, line: { before: unknown; after: unknown } | undefined): string => {
    if (action === 'calendars.reminders.send') {
      const before = new Map(remindersIn(line?.before).map((r) => [r.id, r]));
      const changes = remindersIn(line?.after).flatMap((r) => {
        const was = before.get(r.id);
        if (!was || (was.status === r.status && was.runsAt === r.runsAt)) return [];
        const channel = channelName(r.channel);
        if (r.status === 'sent') return [t('calendars.drawer.did.reminderSent', { channel })];
        if (r.status === 'blocked') return [t('calendars.drawer.did.reminderBlocked', { channel, reason: r.detail || t('calendars.drawer.did.noReason') })];
        if (r.status === 'dropped') return [t('calendars.drawer.did.reminderDropped', { channel, reason: r.detail || t('calendars.drawer.did.noReason') })];
        if (r.status === 'queued' && r.runsAt) return [t('calendars.drawer.did.reminderMoved', { channel, time: format.dateTime(new Date(r.runsAt)) })];
        return [];
      });
      return changes.join('\n') || t('calendars.drawer.did.reminders');
    }
    const tail = action.split('.').at(-1) ?? action;
    if (tail === 'update') {
      const status = textOf(line?.after, 'status');
      if (status !== null && status !== textOf(line?.before, 'status')) return t('calendars.drawer.did.status', { status: words.status(status) });
      const was = new Map(occurrencesIn(line?.before).map((o) => [o.originalDate, o.status]));
      const set = occurrencesIn(line?.after).filter((o) => was.has(o.originalDate) && was.get(o.originalDate) !== o.status);
      const first = set[0];
      if (first) {
        const date = first.start ? format.date(new Date(first.start)) : format.calendarDate(new Date(`${first.originalDate}T12:00:00Z`));
        return t(set.length === 1 ? 'calendars.drawer.did.statusOn' : 'calendars.drawer.did.statusFrom', { status: words.status(first.status), date });
      }
      if (textOf(line?.before, 'contactId') !== textOf(line?.after, 'contactId')) return t('calendars.drawer.did.person');
      return t('calendars.drawer.did.update');
    }
    const known = ['create', 'reschedule', 'cancel', 'undo', 'add', 'hand-over', 'complete', 'mark-paid', 'mark-unpaid'];
    return known.includes(tail) ? t(`calendars.drawer.did.${tail}` as MessageKey) : actionWords(action, t);
  };
  return (
    <section className="flex flex-col gap-2 border-t border-border pt-4" aria-label={t('calendars.drawer.history')} data-testid="booking-history">
      <h3 className="text-body-medium text-text">{t('calendars.drawer.history')}</h3>
      {log.loading ? <Skeleton className="h-10 w-full" /> : null}
      {log.data && entries.length === 0 ? <p className="text-small text-text-muted">{t('calendars.drawer.noHistory')}</p> : null}
      <ol className="flex flex-col gap-2">
        {entries.map((e) => (
          <li key={e.id} className="flex flex-col text-small" data-testid="booking-history-entry">
            <span className="whitespace-pre-line text-text">{said(e.action, e.lines.find((l) => l.recordId === bookingId))}</span>
            <span className="text-text-muted">
              {format.dateTime(new Date(e.at))}
              {' · '}
              {e.principal.kind === 'user' ? <PersonName userId={e.principal.id} /> : t(`calendars.drawer.by.${e.principal.kind === 'visitor' || e.principal.kind === 'system' || e.principal.kind === 'live-ai-agent' || e.principal.kind === 'member' ? e.principal.kind : 'other'}` as MessageKey)}
            </span>
          </li>
        ))}
      </ol>
      {log.pager}
    </section>
  );
}
