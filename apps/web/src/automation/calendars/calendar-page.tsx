// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, EmptyState, Icon, Notice, PageHeader, cn } from '@mados/ui';
import { useNavigate, useParams, useSearch } from '@tanstack/react-router';
import { Calendar as CalendarIcon, ChevronLeft, ChevronRight, LoaderCircle, Plus, SlidersHorizontal } from 'lucide-react';
import { useMemo, useState } from 'react';
import { useApi, useOptionalApi, useToolQuery } from '../../api/api-context.tsx';
import { useBootSession } from '../../api/boot.ts';
import { ToolCallError } from '../../api/tools.ts';
import { useApp } from '../../app-context.tsx';
import { weekStartHere } from '../../i18n/device-clock.ts';
import type { MessageKey } from '../../i18n/translator.ts';
import { ModulePage } from '../../pages/module-page.tsx';
import { ReadNotice } from '../../settings/access.tsx';
import { usePeople } from '../../shared/people.tsx';
import { useToast } from '../../shell/toasts.tsx';
import { AppointmentList } from './appointment-list.tsx';
import { BookDialog } from './book-dialog.tsx';
import { BlockSheet, type BlockShown } from './block-sheet.tsx';
import { BookingSheet } from './appointment-drawer.tsx';
import { initialGrid, today } from './initial-range.ts';
import { daysOf, opening, step, wallClock, type GridView } from './calendar-layout.ts';
import { useCalendarWords } from './calendar-words.ts';
import { useRangeBookings } from './range-bookings.ts';
import { appointmentKey, appointmentOf } from './occurrence.ts';
import { ManageView, NO_FILTERS, filterCount, type ViewFilters } from './manage-view.tsx';
import { MonthGrid } from './month-grid.tsx';
import { NewCalendarDialog } from './new-calendar.tsx';
import { TimeGrid } from './time-grid.tsx';
import type { AppointmentListSearch } from '../search.ts';

type View = GridView | 'list';
const VIEWS: { id: GridView; words: MessageKey }[] = [
  { id: 'day', words: 'calendars.view.day' },
  { id: 'week', words: 'calendars.view.week' },
  { id: 'month', words: 'calendars.view.month' },
];

const DEFAULT_START = 8 * 60;

export function CalendarsScreen() {
  const { subAccountId } = useParams({ strict: false });
  const api = useOptionalApi();
  if (!api || !subAccountId) return <ModulePage module="calendars" />;
  return <CalendarView key={subAccountId} subAccountId={subAccountId} list={false} />;
}

export function AppointmentListScreen() {
  const { subAccountId } = useParams({ strict: false });
  const api = useOptionalApi();
  if (!api || !subAccountId) return <ModulePage module="calendars" />;
  return <CalendarView key={subAccountId} subAccountId={subAccountId} list />;
}

function CalendarView({ subAccountId, list: listTab }: { subAccountId: string; list: boolean }) {
  const { t, prefs, format } = useApp();
  const words = useCalendarWords();
  const api = useApi();
  const toast = useToast();
  const zone = prefs.timeZone;
  const [grid, setGrid] = useState<GridView>(initialGrid);
  const view: View = listTab ? 'list' : grid;
  const [anchor, setAnchor] = useState(() => today(zone));
  const [filters, setFilters] = useState<ViewFilters>(NO_FILTERS);
  const [panel, setPanel] = useState(false);
  const { people } = usePeople(panel ? 'active' : 'none');
  const search: AppointmentListSearch = useSearch({ strict: false });
  const linked = listTab && search.booking ? appointmentKey({ id: search.booking, occurrenceDate: search.date ?? null }) : null;
  const [open, setOpen] = useState<string | null>(linked);
  const opened = open === null ? null : appointmentOf(open);
  const [openBlock, setOpenBlock] = useState<BlockShown | null>(null);
  const [booking, setBooking] = useState<{ date: string; minutes: number | null } | null>(null);
  const calendars = useToolQuery('calendars.list', {});
  const list = useMemo(() => calendars.data?.calendars ?? [], [calendars.data]);
  const none = Boolean(calendars.data) && list.length === 0;
  const canBook = list.length > 0 || calendars.loading;
  const waiting = booking !== null && calendars.loading;
  if (booking && (!canBook || open !== null || openBlock !== null)) setBooking(null);
  const gridView: GridView = view === 'list' ? 'week' : view;
  const firstDay = weekStartHere(useBootSession().data?.country);
  const days = useMemo(() => daysOf(gridView, anchor, firstDay), [gridView, anchor, firstDay]);
  const from = days[0] ?? anchor;
  const to = days.at(-1) ?? anchor;
  const narrowed = {
    ...(filters.calendarIds.length ? { calendarIds: [...filters.calendarIds] } : {}),
    ...(filters.userIds.length ? { userIds: [...filters.userIds] } : {}),
  };
  const bookings = useRangeBookings(view === 'list' || none ? null : { filter: 'all', view: gridView, from, to, timeZone: zone, expand: 'occurrences', ...narrowed });
  const shown = useMemo(() => (filters.show === 'blocks' ? [] : (bookings.data?.bookings ?? []).filter((b) => filters.showCancelled || b.status !== 'cancelled')), [bookings.data, filters.showCancelled, filters.show]);
  const classes = useMemo(() => list.filter((c) => c.seats > 1 && shown.some((b) => b.calendarId === c.id)).slice(0, 3), [list, shown]);
  const wide = view !== 'list' && gridView !== 'month';
  const seatsA = useToolQuery('calendars.slots.list', wide && classes[0] ? { calendarId: classes[0].id, from, to, timeZone: zone } : null);
  const seatsB = useToolQuery('calendars.slots.list', wide && classes[1] ? { calendarId: classes[1].id, from, to, timeZone: zone } : null);
  const seatsC = useToolQuery('calendars.slots.list', wide && classes[2] ? { calendarId: classes[2].id, from, to, timeZone: zone } : null);
  const seatsLeft = useMemo(() => {
    const left = new Map<string, number>();
    const nowAt = Date.now();
    [seatsA.data, seatsB.data, seatsC.data].forEach((read, i) => {
      const calendar = classes[i];
      if (!read || !calendar) return;
      for (const b of shown) if (b.calendarId === calendar.id && b.status !== 'cancelled' && Date.parse(b.start) > nowAt) left.set(`${calendar.id} ${b.start}`, 0);
      for (const slot of read.slots) if (slot.seatsLeft !== null) left.set(`${calendar.id} ${slot.start}`, slot.seatsLeft);
    });
    return left;
  }, [seatsA.data, seatsB.data, seatsC.data, classes, shown]);
  const blockRead = useToolQuery('calendars.blocks.list', view === 'list' || none ? null : { from, to, timeZone: zone, ...narrowed });
  const blocks = useMemo<BlockShown[]>(
    () =>
      filters.show === 'appointments'
        ? []
        : (blockRead.data?.blocks ?? []).flatMap((b) =>
            (b.occurrences.length ? b.occurrences : [{ start: b.start, end: b.end }]).map((o) => ({ id: b.id, title: b.title, userId: b.userId, calendarId: b.calendarId, start: o.start, end: o.end, repeats: b.recurrence !== null })),
          ),
    [blockRead.data, filters.show],
  );
  const [creating, setCreating] = useState(false);
  const navigate = useNavigate();
  const busy = useMemo(() => bookings.data?.busy ?? [], [bookings.data]);
  const now = today(zone);

  const startAt = useMemo(() => {
    const firsts = shown.filter((b) => Date.parse(b.end) - Date.parse(b.start) < 86_400_000).map((b) => wallClock(b.start, zone)).filter((w) => days.includes(w.date)).map((w) => w.minutes);
    const opens = days.map((d) => opening(list.map((c) => c.hours), d, zone)).filter((m): m is number => m !== null && m > 0);
    const first = [...firsts, ...opens].reduce((least, m) => Math.min(least, m), Infinity);
    return Math.floor((Number.isFinite(first) ? first : DEFAULT_START) / 60) * 60;
  }, [shown, list, days, zone]);

  const move = async (key: string, start: string): Promise<boolean> => {
    const { id, occurrenceDate } = appointmentOf(key);
    try {
      const { entryId } = await api.change('calendars.bookings.reschedule', { id, start, ...(occurrenceDate ? { occurrenceDate } : {}) });
      api.cache.invalidate('calendars.bookings.list', 'calendars.bookings.get');
      toast({
        message: t('calendars.booking.rescheduled'),
        ...(entryId
          ? {
              actionLabel: t('records.undo'),
              onAction: () =>
                void api.call('activity-log.undo', { entryId }).then(
                  (result) => {
                    api.cache.invalidate('calendars.bookings.list', 'calendars.bookings.get', 'calendars.slots.list', 'activity-log.list');
                    toast({ message: result.conflicts.length ? t('records.undoConflict', { reason: result.conflicts.map((c) => c.reason).join(' ') }) : t('records.undone') });
                  },
                  (caught: unknown) => toast({ message: caught instanceof ToolCallError ? caught.message : String(caught), tone: 'danger' }),
                ),
            }
          : {}),
      });
      return true;
    } catch (caught) {
      toast({ message: caught instanceof ToolCallError ? caught.message : String(caught), tone: 'danger' });
      return false;
    }
  };

  const book = (date: string, minutes?: number) => {
    if (canBook && !waiting) setBooking({ date, minutes: minutes ?? null });
  };
  const showDay = (date: string) => {
    setAnchor(date);
    setGrid('day');
  };
  const count = filterCount(filters);

  return (
    <div className="flex h-full min-h-0 flex-col gap-3 px-4 pt-3 pb-4 md:px-6" data-testid="calendar-view">
      <PageHeader title={t('calendars.title')} />
      <div className={cn('flex flex-wrap items-center gap-2', none && 'hidden')} role="toolbar" aria-label={t('calendars.toolbar')}>
        {view !== 'list' ? (
          <div className="flex w-full min-w-0 items-center gap-2 sm:contents">
            <Button onClick={() => setAnchor(today(zone))} data-testid="calendar-today">
              {t('calendars.today')}
            </Button>
            <div className="inline-flex h-control min-w-0 items-center rounded-md max-sm:flex-1 border border-border-strong bg-surface shadow-xs">
              <Button size="icon-sm" variant="ghost" className="ms-0.5 max-sm:pointer-coarse:size-control" aria-label={t('calendars.previous')} onClick={() => setAnchor(step(gridView, anchor, -1))}>
                <Icon icon={ChevronLeft} size="sm" className="rtl:-scale-x-100" />
              </Button>
              <span className="min-w-0 flex-1 px-1 sm:min-w-40 sm:px-2 text-center text-body-medium text-text tabular-nums" data-testid="calendar-range">
                {words.rangeTitle(gridView, days, anchor)}
              </span>
              <Button size="icon-sm" variant="ghost" className="me-0.5 max-sm:pointer-coarse:size-control" aria-label={t('calendars.next')} onClick={() => setAnchor(step(gridView, anchor, 1))}>
                <Icon icon={ChevronRight} size="sm" className="rtl:-scale-x-100" />
              </Button>
            </div>
          </div>
        ) : null}
        {listTab ? null : (
          <div className="inline-flex h-control items-center gap-0.5 rounded-md border border-border-strong bg-surface p-0.5 shadow-xs" role="group" aria-label={t('calendars.views')}>
            {VIEWS.map((v) => (
              <button
                key={v.id}
                type="button"
                aria-pressed={view === v.id}
                onClick={() => setGrid(v.id)}
                className={cn(
                  'inline-flex h-full items-center rounded-sm px-3 text-control-sm transition-colors max-sm:pointer-coarse:h-control max-sm:pointer-coarse:min-w-control',
                  view === v.id ? 'bg-accent-soft text-text-accent' : 'text-text-secondary hover:bg-hover hover:text-text',
                )}
                data-testid={`view-${v.id}`}
              >
                {t(v.words)}
              </button>
            ))}
          </div>
        )}
        <div className="ms-auto flex items-center gap-2">
          <Button onClick={() => setPanel(!panel)} aria-expanded={panel} className={cn('max-sm:min-w-control', panel && 'border-accent-border text-text-accent')} data-testid="manage-view-toggle">
            <Icon icon={SlidersHorizontal} size="sm" />
            <span className="max-sm:sr-only">{t('calendars.manage.title')}</span>
            {count ? <span className="rounded-full bg-accent-soft px-1.5 text-caption-medium text-text-accent tabular-nums">{format.number(count)}</span> : null}
          </Button>
          <Button variant="primary" className="max-sm:min-w-control" onClick={() => book(view === 'day' ? anchor : days.includes(now) ? now : (days.find((d) => d.startsWith(anchor.slice(0, 7))) ?? from))} disabled={!canBook || waiting} aria-busy={waiting || undefined} data-testid="book-appointment">
            <Icon icon={waiting ? LoaderCircle : Plus} size="sm" className={waiting ? 'animate-spin' : undefined} />
            <span className="max-sm:sr-only">{t('calendars.booking.new')}</span>
          </Button>
        </div>
      </div>

      {calendars.error ? <ReadNotice title={t('calendars.readError')} error={calendars.error} /> : null}
      {bookings.error ? <Notice tone="danger" title={t('calendars.bookingsError')} description={bookings.error.message} action={<Button size="sm" onClick={() => void bookings.refresh()}>{t('records.retry')}</Button>} /> : null}
      {none ? (
        <div>
          <EmptyState
            size="page"
            icon={CalendarIcon}
            title={t('calendars.empty')}
            action={
              <Button variant="primary" onClick={() => setCreating(true)} data-testid="calendars-empty-create">
                {t('calendars.create')}
              </Button>
            }
          />
          <NewCalendarDialog
            open={creating}
            onClose={() => setCreating(false)}
            onCreated={(calendarId) => void navigate({ to: '/s/$subAccountId/calendars/settings/$calendarId', params: { subAccountId, calendarId } })}
            onMenu={() => void navigate({ to: '/s/$subAccountId/calendars/settings', params: { subAccountId }, search: { show: 'menu' } })}
          />
        </div>
      ) : (
        <div className="flex min-h-0 flex-1 flex-col gap-3 md:flex-row">
          {view === 'list' ? (
            <AppointmentList key={`${filters.userIds.join()}|${filters.calendarIds.join()}`} calendars={list} calendarIds={filters.calendarIds} userIds={filters.userIds} onOpen={setOpen} />
          ) : (
            <div
              className="flex min-h-0 min-w-0 flex-1 flex-col overflow-hidden rounded-lg border border-border bg-surface"
              aria-busy={bookings.loading || bookings.refreshing}
              data-testid="calendar-grid"
              data-count={shown.length}
            >
              {view === 'month' ? (
                <MonthGrid days={days} month={anchor.slice(0, 7)} bookings={shown} blocks={blocks} onOpenBlock={setOpenBlock} calendars={list} today={now} onOpen={setOpen} onBook={book} onDay={showDay} onMove={move} />
              ) : (
                <TimeGrid
                  days={days}
                  bookings={shown}
                  busy={busy}
                  blocks={blocks}
                  onOpenBlock={setOpenBlock}
                  calendars={list}
                  today={now}
                  startAt={startAt}
                  scrollKey={`${gridView}:${from}`}
                  ready={Boolean(bookings.data)}
                  onOpen={setOpen}
                  onBook={book}
                  onDay={showDay}
                  onMove={move}
                  seatsLeft={seatsLeft}
                />
              )}
            </div>
          )}
          {panel ? <ManageView filters={filters} onChange={setFilters} people={people.filter((p) => p.status !== 'removed')} calendars={list} onClose={() => setPanel(false)} /> : null}
        </div>
      )}
      <p className="sr-only" aria-live="polite">
        {bookings.data ? t('calendars.count', { count: format.number(shown.length) }) : ''}
      </p>
      <BookingSheet id={opened?.id ?? null} occurrenceDate={opened?.occurrenceDate ?? null} calendars={list} onClose={() => setOpen(null)} {...(open === linked && search.at ? { at: search.at } : {})} />
      <BlockSheet block={openBlock} calendars={list} onClose={() => setOpenBlock(null)} />
      <BookDialog open={booking !== null && list.length > 0} calendars={list} initialCalendarId={filters.calendarIds.length === 1 ? (filters.calendarIds[0] ?? null) : null} initialDate={booking?.date ?? now} initialMinutes={booking?.minutes ?? null} onClose={() => setBooking(null)} />
    </div>
  );
}
