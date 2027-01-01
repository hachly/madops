// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, EmptyState, Icon, Notice, PageHeader, cn } from '@mados/ui';
import { useNavigate, useParams, useSearch } from '@tanstack/react-router';
import { Calendar as CalendarIcon, ChevronLeft, ChevronRight, LoaderCircle, Plus, SlidersHorizontal } from 'lucide-react';
import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { today } from '../../i18n/format.ts';
import { useApi, useOptionalApi, useToolQuery } from '../../api/api-context.tsx';
import { useBootSession } from '../../api/boot.ts';
import { useApp } from '../../app-context.tsx';
import { weekStartHere } from '../../i18n/device-clock.ts';
import type { MessageKey } from '../../i18n/translator.ts';
import { ModulePage } from '../../pages/module-page.tsx';
import { ReadNotice } from '../../settings/access.tsx';
import { usePeople } from '../../shared/people.tsx';
import { IfMay } from '../../shared/may.tsx';
import { AppointmentList } from './appointment-list.tsx';
import { BookDialog } from './book-dialog.tsx';
import { BlockSheet, type BlockShown } from './block-sheet.tsx';
import { ClassSheet, classKey, personKey, type ClassShown } from './class-sheet.tsx';
import { useDueTasks } from './due-tasks.tsx';
import { BookingSheet } from './appointment-drawer.tsx';
import type { ListedBooking } from './booking-names.ts';
import { initialGrid } from './initial-range.ts';
import { daysOf, step, wallClock, type GridView } from './calendar-layout.ts';
import { useCalendarWords } from './calendar-words.ts';
import { NO_ONE, laneChange, useDayLanes, type LaneKind } from './day-lanes.ts';
import { openMinutes, usualWeek, useOpeningHours } from './opening-hours.ts';
import { useRangeBookings } from './range-bookings.ts';
import { appointmentKey, appointmentOf } from './occurrence.ts';
import { ManageView, NO_FILTERS, filterCount, type ViewFilters } from './manage-view.tsx';
import { MonthGrid } from './month-grid.tsx';
import { NewCalendarDialog } from './new-calendar.tsx';
import { MoveDialog, type Move } from './tell-customer.tsx';
import { DidTheyCome } from './did-they-come.tsx';
import { TimeGrid } from './time-grid.tsx';
import type { AppointmentListSearch, CalendarsSearch } from '../search.ts';
import { useAct } from '../../shared/act.tsx';

type View = GridView | 'list';
const VIEWS: { id: GridView; words: MessageKey }[] = [
  { id: 'day', words: 'calendars.view.day' },
  { id: 'week', words: 'calendars.view.week' },
  { id: 'month', words: 'calendars.view.month' },
];

const DAY_BY = 'calendar.day-by';
const NOT_YET: readonly ListedBooking[] = [];
const LANES: { id: LaneKind; words: MessageKey }[] = [
  { id: 'people', words: 'calendars.day.team' },
  { id: 'resources', words: 'calendars.day.resources' },
];

export function CalendarsScreen() {
  const { subAccountId } = useParams({ strict: false });
  const search: CalendarsSearch = useSearch({ strict: false });
  const api = useOptionalApi();
  if (!api || !subAccountId) return <ModulePage module="calendars" />;
  return <CalendarView key={[subAccountId, search.class, search.at].join()} subAccountId={subAccountId} list={false} linkedClass={search.class && search.at ? { calendarId: search.class, start: search.at } : null} />;
}

export function AppointmentListScreen() {
  const { subAccountId } = useParams({ strict: false });
  const api = useOptionalApi();
  if (!api || !subAccountId) return <ModulePage module="calendars" />;
  return <CalendarView key={subAccountId} subAccountId={subAccountId} list />;
}

function CalendarView({ subAccountId, list: listTab, linkedClass = null }: { subAccountId: string; list: boolean; linkedClass?: { calendarId: string; start: string } | null }) {
  const { t, prefs, format } = useApp();
  const words = useCalendarWords();
  const act = useAct();
  const zone = prefs.timeZone;
  const [grid, setGrid] = useState<GridView>(linkedClass ? 'day' : initialGrid);
  const view: View = listTab ? 'list' : grid;
  const [anchor, setAnchor] = useState<string>(() => (linkedClass ? wallClock(linkedClass.start, zone).date : today(zone)));
  const [filters, setFilters] = useState<ViewFilters>(NO_FILTERS);
  const [panel, setPanel] = useState(false);
  const { people } = usePeople(panel ? 'active' : 'none');
  const search: AppointmentListSearch = useSearch({ strict: false });
  const linked = listTab && search.booking ? appointmentKey({ id: search.booking, occurrenceDate: search.date ?? null }) : null;
  const [open, setOpen] = useState<string | null>(linked);
  const opened = open === null ? null : appointmentOf(open);
  const [openBlock, setOpenBlock] = useState<BlockShown | null>(null);
  const [openClass, setOpenClass] = useState<ClassShown | null>(null);
  const [booking, setBooking] = useState<{ date: string; minutes: number | null; calendarId?: string; lane?: string | undefined } | null>(null);
  const calendars = useToolQuery('calendars.list', {});
  const list = useMemo(() => calendars.data?.calendars ?? [], [calendars.data]);
  const booked = useToolQuery('calendars.bookings.list', calendars.data && list.length === 0 ? { filter: 'all', limit: 1 } : null);
  const none = Boolean(calendars.data) && list.length === 0 && booked.data?.bookings.length === 0;
  const canBook = list.length > 0 || calendars.loading;
  const waiting = booking !== null && calendars.loading;
  if (booking && (!canBook || open !== null || openBlock !== null || openClass !== null)) setBooking(null);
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
  const seated = useMemo(() => new Set(list.filter((c) => c.seats > 1 && !c.rental).map((c) => c.id)), [list]);
  const classRead = useToolQuery('calendars.classes.list', view === 'list' || (none && !linkedClass) ? null : { from, to, timeZone: zone, ...narrowed });
  const classes = useMemo(() => (filters.show === 'blocks' ? [] : (classRead.data?.classes ?? [])), [classRead.data, filters.show]);
  const alone = useMemo(() => {
    const inClass = new Set(classes.flatMap((c) => c.people.map(personKey)));
    return shown.filter((b) => !inClass.has(appointmentKey(b)) && !(classRead.loading && seated.has(b.calendarId)));
  }, [classes, shown, classRead.loading, seated]);
  const toOpen = useRef(linkedClass);
  useEffect(() => {
    const linkedTo = toOpen.current;
    if (!linkedTo || !classRead.data) return;
    toOpen.current = null;
    setOpenClass(classRead.data.classes.find((c) => c.calendarId === linkedTo.calendarId && Date.parse(c.start) === Date.parse(linkedTo.start)) ?? null);
  }, [classRead.data]);
  const classShown = openClass && (classes.find((c) => classKey(c) === classKey(openClass)) ?? openClass);
  const me = useApi().session.userId;
  const blockRead = useToolQuery('calendars.blocks.list', view === 'list' || none ? null : { from, to, timeZone: zone, ...narrowed });
  const blocks = useMemo<BlockShown[]>(
    () =>
      filters.show === 'appointments'
        ? []
        : (blockRead.data?.blocks ?? []).flatMap((b) => {
            const fixed = Boolean(blockRead.data?.ownOnly) && b.userId !== me;
            const title = fixed && b.userId ? t('calendars.grid.busy') : b.title;
            return (b.occurrences.length ? b.occurrences : [{ start: b.start, end: b.end }]).map((o) => ({ id: b.id, title, userId: b.userId, calendarId: b.calendarId, resourceId: b.resourceId, start: o.start, end: o.end, repeats: b.recurrence !== null, fixed }));
          }),
    [blockRead.data, filters.show, me, t],
  );
  const due = useDueTasks(view === 'list' || none || filters.show !== 'all' || filters.calendarIds.length ? null : { from, to }, filters.userIds);
  const [creating, setCreating] = useState(false);
  const navigate = useNavigate();
  const now = today(zone);

  const business = useOpeningHours();
  const [laneKind, setLaneKind] = useState<LaneKind>(() => (window.localStorage.getItem(DAY_BY) === 'resources' ? 'resources' : 'people'));
  const chosen = filters.calendarIds.length ? list.filter((c) => filters.calendarIds.includes(c.id)) : list;
  const byDay = view === 'day' && !none && Boolean(calendars.data);
  const lanesInput = useMemo(
    () => (byDay ? { kind: laneKind, date: anchor, zone, calendars: chosen, bookings: shown, classes, blocks, userIds: filters.userIds, business } : null),
    [byDay, laneKind, anchor, zone, list, shown, classes, blocks, filters, business],
  );
  const { day: lanes, loading: lanesLoading, hasResources } = useDayLanes(lanesInput);
  const others = useMemo(() => (lanes?.lanes.filter((l) => l.person).map((l) => l.id) ?? []), [lanes]);
  const taken = useToolQuery('calendars.bookings.list', others.length && !filters.userIds.length ? { filter: 'all', view: 'day', from, to, timeZone: zone, expand: 'occurrences', userIds: others, limit: 1 } : null);
  const busy = useMemo(() => (filters.userIds.length ? bookings.data?.busy : taken.data?.busy) ?? [], [bookings.data, taken.data, filters.userIds]);
  const openOn = useCallback((date: string) => (business.hours ? openMinutes(business.hours, date, zone, business.dates) : null), [business, zone]);
  const closedOn = useCallback((date: string) => {
    const closed = business.dates.find((x) => x.date === date && x.windows.length === 0);
    return closed ? closed.name || t('profile.closed.day') : null;
  }, [business, t]);

  const startAt = useMemo(() => {
    const firsts = [...shown, ...classes].filter((b) => Date.parse(b.end) - Date.parse(b.start) < 86_400_000).map((b) => wallClock(b.start, zone)).filter((w) => days.includes(w.date)).map((w) => w.minutes);
    const own = business.hours ?? usualWeek(zone);
    const opens = [
      ...days.flatMap((d) => list.flatMap((c) => (c.hours ? openMinutes(c.hours, d, zone) : openMinutes(own, d, zone, business.dates)))),
      ...(lanes?.lanes.flatMap((l) => l.open ?? []) ?? []),
    ].flatMap((w) => (w.from > 0 ? [w.from] : []));
    const first = [...firsts, ...opens].reduce((least, m) => Math.min(least, m), Infinity);
    return Math.floor((Number.isFinite(first) ? first : (openMinutes(own, days[0] ?? now, zone)[0]?.from ?? 8 * 60)) / 60) * 60;
  }, [shown, classes, list, days, zone, business, lanes, now]);

  const [dropped, setDropped] = useState<(Move & { given: ReturnType<typeof laneChange>; done: (moved: boolean) => void }) | null>(null);
  const move = async ({ booking: moved, start, given }: Move & { given: ReturnType<typeof laneChange> }, answer: { tellContact?: false }): Promise<boolean> => {
    const { id, occurrenceDate } = appointmentOf(appointmentKey(moved));
    const done = await act({
      tool: 'calendars.bookings.reschedule',
      input: { id, start, ...(occurrenceDate ? { occurrenceDate } : {}), ...given, ...answer },
      done: () => t('calendars.booking.rescheduled'),
      refresh: ['calendars.bookings.list', 'calendars.classes.list', 'calendars.bookings.get', 'calendars.slots.list', 'activity-log.list'],
    });
    return done !== null;
  };
  const askMove = async (key: string, start: string, columns?: { from: string; to: string }): Promise<boolean> => {
    const moved = shown.find((b) => appointmentKey(b) === key);
    if (!moved) return false;
    const given = columns && lanes ? laneChange(lanes.kind, moved, columns.from, columns.to) : null;
    if (Date.parse(moved.start) === Date.parse(start)) return given ? move({ booking: moved, start, given }, {}) : false;
    return new Promise((done) => setDropped({ booking: moved, start, given, done }));
  };

  const book = (date: string, minutes?: number, lane?: string) => {
    if (canBook && !waiting) setBooking({ date, minutes: minutes ?? null, lane: lane === NO_ONE ? undefined : (lane ?? (filters.userIds.length === 1 ? filters.userIds[0] : undefined)) });
  };
  const uses = (c: (typeof list)[number]) => Boolean(booking?.lane) && c.active && [...c.assignment.userIds, ...(c.resources?.resourceIds ?? [])].includes(booking?.lane ?? '');
  const bookedOn = chosen.find(uses) ?? (chosen.length === 1 ? chosen[0] : undefined);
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
        {view === 'day' && hasResources ? (
          <div className="max-sm:order-last inline-flex h-control items-center gap-0.5 rounded-md border border-border-strong bg-surface p-0.5 shadow-xs" role="group" aria-label={t('calendars.day.columns')}>
            {LANES.map((l) => (
              <button
                key={l.id}
                type="button"
                aria-pressed={laneKind === l.id}
                onClick={() => {
                  setLaneKind(l.id);
                  window.localStorage.setItem(DAY_BY, l.id);
                }}
                className={cn('inline-flex h-full items-center rounded-sm px-3 text-control-sm transition-colors max-sm:pointer-coarse:h-control', laneKind === l.id ? 'bg-accent-soft text-text-accent' : 'text-text-secondary hover:bg-hover hover:text-text')}
                data-testid={`day-by-${l.id}`}
              >
                {t(l.words)}
              </button>
            ))}
          </div>
        ) : null}
        <div className="ms-auto flex items-center gap-2">
          <Button onClick={() => setPanel(!panel)} aria-expanded={panel} className={cn('max-sm:min-w-control', panel && 'border-accent-border text-text-accent')} data-testid="manage-view-toggle">
            <Icon icon={SlidersHorizontal} size="sm" />
            <span className="max-sm:sr-only">{t('calendars.manage.title')}</span>
            {count ? <span className="rounded-full bg-accent-soft px-1.5 text-caption-medium text-text-accent tabular-nums">{format.number(count)}</span> : null}
          </Button>
          <IfMay tool="calendars.bookings.create">
            <Button variant="primary" className="max-sm:min-w-control" onClick={() => book(view === 'day' ? anchor : days.includes(now) ? now : (days.find((d) => d.startsWith(anchor.slice(0, 7))) ?? from))} disabled={!canBook || waiting} aria-busy={waiting || undefined} data-testid="book-appointment">
              <Icon icon={waiting ? LoaderCircle : Plus} size="sm" className={waiting ? 'animate-spin' : undefined} />
              <span className="max-sm:sr-only">{t('calendars.booking.new')}</span>
            </Button>
          </IfMay>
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
              <IfMay tool="calendars.create">
                <Button variant="primary" onClick={() => setCreating(true)} data-testid="calendars-empty-create">
                  {t('calendars.create')}
                </Button>
              </IfMay>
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
              {gridView === 'day' ? <DidTheyCome bookings={alone} classes={classes} onOpen={setOpen} onOpenClass={setOpenClass} /> : null}
              {view === 'month' ? (
                <MonthGrid days={days} month={anchor.slice(0, 7)} bookings={alone} blocks={blocks} tasks={due.tasks} onOpenBlock={setOpenBlock} classes={classes} onOpenClass={setOpenClass} calendars={list} today={now} onOpen={setOpen} onBook={book} onDay={showDay} onMove={askMove} />
              ) : (
                <TimeGrid
                  days={days}
                  bookings={lanesLoading ? NOT_YET : alone}
                  busy={busy}
                  blocks={blocks}
                  tasks={due.tasks}
                  onOpenBlock={setOpenBlock}
                  classes={classes}
                  onOpenClass={setOpenClass}
                  calendars={list}
                  today={now}
                  startAt={startAt}
                  scrollKey={`${gridView}:${from}`}
                  ready={Boolean(bookings.data) && (business.hours !== undefined || business.error !== null) && !lanesLoading}
                  lanes={lanes}
                  openOn={openOn}
                  closedOn={closedOn}
                  onOpen={setOpen}
                  onBook={book}
                  onDay={showDay}
                  onMove={askMove}
                />
              )}
            </div>
          )}
          {panel ? <ManageView filters={filters} onChange={setFilters} tasks={due.on} onTasks={due.setOn} people={people.filter((p) => p.status !== 'removed')} calendars={list} onClose={() => setPanel(false)} /> : null}
        </div>
      )}
      <p className="sr-only" aria-live="polite">
        {bookings.data ? t('calendars.count', { count: format.number(shown.length) }) : ''}
      </p>
      <BookingSheet id={opened?.id ?? null} occurrenceDate={opened?.occurrenceDate ?? null} calendars={calendars.data?.calendars} onClose={() => setOpen(null)} {...(open === linked && search.at ? { at: search.at } : {})} />
      <MoveDialog
        move={dropped}
        onClose={() => {
          dropped?.done(false);
          setDropped(null);
        }}
        onMove={(answer) => {
          if (!dropped) return;
          setDropped(null);
          void move(dropped, answer).then(dropped.done);
        }}
      />
      <BlockSheet block={openBlock} calendars={list} onClose={() => setOpenBlock(null)} />
      <ClassSheet
        shown={classShown}
        onClose={() => setOpenClass(null)}
        onOpen={(key) => {
          setOpenClass(null);
          setOpen(key);
        }}
        onAdd={(c) => {
          const at = wallClock(c.start, zone);
          setOpenClass(null);
          setBooking({ date: at.date, minutes: at.minutes, calendarId: c.calendarId });
        }}
      />
      <BookDialog open={booking !== null && list.length > 0} calendars={list} initialCalendarId={booking?.calendarId ?? bookedOn?.id ?? null} initialLane={booking?.lane ?? null} initialDate={booking?.date ?? now} initialMinutes={booking?.minutes ?? null} onClose={() => setBooking(null)} />
    </div>
  );
}
