// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Avatar, cn } from '@mados/ui';
import { memo, useEffect, useLayoutEffect, useMemo, useRef, useState, type CSSProperties, type RefObject } from 'react';
import { useApp } from '../../app-context.tsx';
import { usePhone } from '../../shared/use-phone.ts';
import { useVisitTime, type VisitTimeOf } from '../../shared/visit-time.ts';
import { bookingLines, HOUR, instantOf, place, sideBySide, wallClock, type Placed, type Slotted } from './calendar-layout.ts';
import { LOOK_BLOCK, LOOK_DOT, lookOf, useCalendarWords, type CalendarWords } from './calendar-words.ts';
import { useBookingDrag, type DragHandlers, type Dragging } from './booking-drag.ts';
import { useBookingNames, useStaffLines, type ListedBooking } from './booking-names.ts';
import { appointmentKey } from './occurrence.ts';
import type { CalendarRow } from './types.ts';
import type { BlockShown } from './block-sheet.tsx';
import { classKey, type ClassShown } from './class-sheet.tsx';
import { DueTask, type DueTasks } from './due-tasks.tsx';
import { NO_ONE, type DayLanes, type Lane } from './day-lanes.ts';
import { closedMinutes, type OpenMinutes } from './opening-hours.ts';

export { HOUR };
const SNAP = 15;
const DAY_MS = 86_400_000;
const HOURS = Array.from({ length: 24 }, (_, h) => h);
const NARROWEST = '7rem';

export interface Busy {
  userId: string;
  start: string;
  end: string;
  title: string | null;
}

type Item = { kind: 'booking'; booking: ListedBooking } | { kind: 'busy'; busy: Busy } | { kind: 'block'; block: BlockShown } | { kind: 'class'; class: ClassShown };

const spanOf = (i: Item) => (i.kind === 'booking' ? i.booking : i.kind === 'busy' ? i.busy : i.kind === 'block' ? i.block : i.class);
const peopleOf = (i: Item) => (i.kind === 'booking' ? 1 : i.kind === 'class' ? i.class.people.length : 0);

export interface TimeGridProps {
  days: readonly string[];
  bookings: readonly ListedBooking[];
  busy: readonly Busy[];
  blocks?: readonly BlockShown[];
  tasks: DueTasks;
  onOpenBlock?: (block: BlockShown) => void;
  classes?: readonly ClassShown[];
  onOpenClass?: (c: ClassShown) => void;
  calendars: readonly CalendarRow[];
  today: string;
  startAt: number;
  scrollKey: string;
  ready: boolean;
  onOpen: (key: string) => void;
  onBook: (date: string, minutes?: number, lane?: string) => void;
  onDay: (date: string) => void;
  onMove: (key: string, start: string, lanes?: { from: string; to: string }) => Promise<boolean>;
  lanes?: DayLanes | null;
  openOn?: (date: string) => readonly OpenMinutes[] | null;
  closedOn?: (date: string) => string | null;
}

interface Column {
  key: string;
  date: string;
  lane: Lane | null;
  open: readonly OpenMinutes[] | null;
}

interface Origin {
  dayIndex: number;
  from: number;
  length: number;
}

export function TimeGrid({ days, bookings, busy, blocks = [], tasks, onOpenBlock, classes = [], onOpenClass, calendars, today, startAt, scrollKey, ready, onOpen, onBook, onDay, onMove, lanes = null, openOn, closedOn }: TimeGridProps) {
  const { t, prefs, dir, format } = useApp();
  const words = useCalendarWords();
  const zone = prefs.timeZone;
  const phone = usePhone();
  const columns = useMemo<readonly Column[]>(
    () => (lanes ? lanes.lanes.map((lane) => ({ key: lane.id, date: days[0] ?? today, lane, open: lane.open })) : days.map((date) => ({ key: date, date, lane: null, open: openOn?.(date) ?? null }))),
    [lanes, days, today, openOn],
  );
  const scroller = useRef<HTMLDivElement>(null);
  const columnsRef = useRef<HTMLDivElement>(null);
  const [columnWidth, setColumnWidth] = useState(160);
  const [now, setNow] = useState(() => new Date().toISOString());
  const [drag, setDrag] = useState<{ key: string; dayIndex: number; from: number } | null>(null);
  const [pending, setPending] = useState<Record<string, { key: string; was: string; from: number }>>({});

  useEffect(() => setPending((old) => Object.keys(old).length ? {} : old), [bookings]);

  useEffect(() => {
    const id = window.setInterval(() => setNow(new Date().toISOString()), 60_000);
    return () => window.clearInterval(id);
  }, []);

  useLayoutEffect(() => {
    const el = columnsRef.current;
    if (!el) return;
    const measure = () => setColumnWidth(el.getBoundingClientRect().width / Math.max(1, columns.length));
    measure();
    const observer = new ResizeObserver(measure);
    observer.observe(el);
    return () => observer.disconnect();
  }, [columns.length]);

  const scrolledFor = useRef<string | null>(null);
  const keyTop = useRef<{ key: string; top: number } | null>(null);
  useLayoutEffect(() => {
    if (scroller.current) keyTop.current = { key: scrollKey, top: scroller.current.scrollTop };
  }, [scrollKey]);
  useLayoutEffect(() => {
    if (!ready || scrolledFor.current === scrollKey || !scroller.current) return;
    scrolledFor.current = scrollKey;
    if (keyTop.current?.key === scrollKey && scroller.current.scrollTop !== keyTop.current.top) return;
    scroller.current.scrollTop = Math.max(0, (startAt / 60) * HOUR - 12);
  }, [ready, scrollKey, startAt]);

  const { timed, allDay } = useMemo(() => {
    const items: Item[] = [
      ...bookings.map((booking) => ({ kind: 'booking' as const, booking })),
      ...busy.map((b) => ({ kind: 'busy' as const, busy: b })),
      ...blocks.map((block) => ({ kind: 'block' as const, block })),
      ...classes.map((c) => ({ kind: 'class' as const, class: c })),
    ];
    const timed: Item[] = [];
    const covers = new Map<string, Item[]>(columns.map((c) => [c.key, []]));
    for (const item of items) {
      const span = spanOf(item);
      if (Date.parse(span.end) - Date.parse(span.start) < DAY_MS) {
        timed.push(item);
        continue;
      }
      const from = wallClock(span.start, zone);
      const to = wallClock(span.end, zone);
      for (const c of columns) if (c.date >= from.date && (c.date < to.date || (c.date === to.date && to.minutes > 0)) && (!c.lane || lanes?.of(item).includes(c.key))) covers.get(c.key)?.push(item);
    }
    return { timed, allDay: covers };
  }, [bookings, busy, blocks, classes, zone, columns, lanes]);
  const partOf = (block: { start: string; end: string }, date: string) => {
    const from = wallClock(block.start, zone);
    const to = wallClock(block.end, zone);
    if (from.date === date && from.minutes > 0) return `${words.shortTime(block.start)}– `;
    return to.date === date ? `–${words.shortTime(block.end)} ` : '';
  };
  const hasAllDay = [...allDay.values()].some((list) => list.length > 0);
  const hasDue = days.some((d) => tasks.get(d)?.length);
  const dueIn = (c: Column) => (tasks.get(c.date) ?? []).filter((task) => !c.lane || (columns.find((x) => task.assigneeIds?.includes(x.key)) ?? columns.at(-1)) === c);

  const placed = useMemo(
    () => place(
      timed,
      (i) => (i.kind === 'booking' ? appointmentKey(i.booking) : i.kind === 'busy' ? `busy-${i.busy.userId}-${i.busy.start}` : i.kind === 'block' ? `block-${i.block.id}-${i.block.start}` : classKey(i.class)),
      spanOf,
      zone,
    ),
    [timed, zone],
  );
  const byDay = useMemo(() => {
    const inColumns = new Map<string, Placed<Item>[]>(columns.map((c) => [c.key, []]));
    for (const p of placed) {
      const moved = pending[p.key];
      const at = lanes ? (p.date === days[0] ? lanes.of(p.item) : []) : [p.date];
      const now = moved ? { ...p, from: moved.from, to: moved.from + (p.to - p.from) } : p;
      for (const key of at) inColumns.get(moved && key === moved.was ? moved.key : key)?.push(now);
    }
    return new Map([...inColumns].map(([key, items]) => [key, sideBySide(items)]));
  }, [placed, columns, lanes, days, pending]);

  const visibleBookings = useMemo(() => [
    ...[...byDay.values()].flatMap(slots => slots.flatMap(({ item }) => item.kind === 'booking' ? [item.booking] : [])),
    ...[...allDay.values()].flatMap(items => items.flatMap(item => item.kind === 'booking' ? [item.booking] : [])),
  ], [byDay, allDay]);
  const nameOf = useBookingNames(visibleBookings);
  const staffLine = useStaffLines([...byDay.values()].some((slots) => slots.some((slot) => slot.item.kind === 'class' ? slot.item.class.userIds.length > 0 : slot.item.kind === 'booking' && slot.item.booking.userIds.length > 0 && linesOf(slot) > 2)));
  const visitTime = useVisitTime();
  const names = useMemo(() => new Map(calendars.map((c) => [c.id, c.name])), [calendars]);

  const nowAt = wallClock(now, zone);
  const nowIndex = columns.findIndex((c) => c.date === nowAt.date);
  const nowWide = lanes ? 1 : 1 / columns.length;

  const landing = (d: Dragging<Origin>) => {
    const minutes = Math.round(((d.dy / HOUR) * 60) / SNAP) * SNAP;
    const dayShift = Math.round(d.dx / columnWidth) * (dir === 'rtl' ? -1 : 1);
    const wanted = Math.min(columns.length - 1, Math.max(0, d.origin.dayIndex + dayShift));
    const dayIndex = columns[wanted]?.key === NO_ONE ? d.origin.dayIndex : wanted;
    const from = Math.min(24 * 60 - d.origin.length, Math.max(0, d.origin.from + minutes));
    return { key: d.key, dayIndex, from };
  };
  const { handlers, clickEndsDrag, touching } = useBookingDrag<Origin>({
    onMove: (d) => {
      const next = landing(d);
      setDrag((old) => old?.key === next.key && old.dayIndex === next.dayIndex && old.from === next.from ? old : next);
    },
    onCancel: () => setDrag(null),
    onDrop: (d) => {
      const target = landing(d);
      setDrag(null);
      const [was, to] = [columns[d.origin.dayIndex], columns[target.dayIndex]];
      if (!was || !to || (was === to && target.from === d.origin.from)) return;
      const start = instantOf(to.date, target.from, zone);
      if (!start) return;
      setPending((others) => ({ ...others, [d.key]: { key: to.key, was: was.key, from: target.from } }));
      void onMove(d.key, start, ...(to.lane ? [{ from: was.key, to: to.key }] : [])).then((ok) => {
        if (!ok) setPending((was) => Object.fromEntries(Object.entries(was).filter(([key]) => key !== d.key)));
      });
    },
  });

  const oneByOne = lanes !== null && phone;
  const gutter = cn('w-14 shrink-0', lanes && 'sticky start-0 z-20 border-e border-border bg-surface');

  return (
    <div
      ref={scroller}
      className={cn('relative min-h-0 flex-1 overflow-auto', lanes && '@container', oneByOne && 'snap-x snap-mandatory scroll-ps-14', touching && 'touch-none')}
      style={{ '--hour': `${HOUR}px`, '--day': `${HOUR * 24}px`, '--screen': '100cqw', '--wide': lanes ? `calc(3.5rem + ${lanes.lanes.length} * ${oneByOne ? '(100cqw - 3.5rem)' : NARROWEST})` : '0px' } as CSSProperties}
      data-testid="time-grid"
    >
      {oneByOne ? <LanePicker lanes={lanes.lanes} scroller={scroller} columnWidth={columnWidth} /> : null}
      <div className={cn('sticky top-0 z-30 flex min-w-(--wide) border-b border-border bg-surface', oneByOne && 'hidden')}>
        <div className={cn(gutter, 'flex items-end justify-center pb-2 text-micro text-text-muted')}>{words.zoneName(days[0] ?? today)}</div>
        {columns.map(({ key, date, lane, open }) => {
          const count = [...(byDay.get(key) ?? []).map((s) => s.item), ...(allDay.get(key) ?? [])].reduce((sum, item) => sum + peopleOf(item), 0);
          const isToday = date === today;
          const closed = closedOn?.(date) ?? null;
          const countWords = count ? t('calendars.grid.dayCount', { count: format.number(count) }) : t('calendars.grid.dayFree');
          const body = (
            <span className={cn('flex max-w-full overflow-hidden', days.length > 1 ? 'flex-col sm:flex-row sm:items-baseline sm:gap-1.5' : 'items-baseline gap-1.5')}>
              <span className={cn('text-small', isToday ? 'text-text-accent' : 'text-text-muted')}>{words.weekday(date)}</span>
              <span className={cn('text-title-sm', isToday ? 'text-text-accent' : 'text-text')}>{words.dayNumber(date)}</span>
            </span>
          );
          if (lane)
            return (
              <div key={key} className="flex h-14 min-w-0 flex-1 items-center gap-2 border-s border-border px-1.5" title={lane.name} aria-label={`${lane.name}, ${countWords}`} data-testid="lane-header">
                {lane.person && columnWidth >= 160 ? <Avatar name={lane.name} size={28} /> : null}
                <span className="flex min-w-0 flex-col">
                  <span className="truncate text-small-medium text-text">{lane.name}</span>
                  <span className="truncate text-caption text-text-muted">{open?.length === 0 && !count ? (closed ?? t('calendars.day.off')) : countWords}</span>
                </span>
              </div>
            );
          const look = cn(
            'relative flex h-14 min-w-0 flex-1 flex-col items-start justify-center overflow-hidden border-s border-border px-1.5 text-start sm:px-3',
            isToday && 'before:absolute before:inset-x-3 before:top-0 before:h-0.75 before:rounded-b-full before:bg-accent',
          );
          return days.length > 1 ? (
            <button key={date} type="button" className={cn(look, 'transition-colors hover:bg-hover')} onClick={() => onDay(date)} aria-label={`${words.dayLong(date)}, ${countWords}`} aria-current={isToday ? 'date' : undefined} data-testid="day-header">
              {body}
              {closed ? <span className="max-w-full truncate text-caption text-text-muted">{closed}</span> : null}
            </button>
          ) : (
            <div key={date} className={look} aria-current={isToday ? 'date' : undefined} data-testid="day-header">
              {body}
              {closed ? <span className="max-w-full truncate text-caption text-text-muted">{closed}</span> : null}
            </div>
          );
        })}
      </div>
      {hasAllDay || hasDue ? (
        <div className="sticky top-14 z-30 flex max-h-28 min-w-(--wide) overflow-y-auto border-b border-border bg-surface" data-testid="all-day-row">
          <div className={cn(gutter, 'flex items-center justify-center text-micro text-text-muted')}>{t(hasAllDay ? 'calendars.grid.allDay' : 'calendars.manage.tasks')}</div>
          {columns.map((column) => (
            <div key={column.key} className="flex min-w-0 flex-1 flex-col gap-0.5 border-s border-border p-0.5">
              {(allDay.get(column.key) ?? []).map((item) =>
                item.kind === 'block' ? (
                  <button key={`block-${item.block.id}-${item.block.start}`} type="button" className="truncate rounded-sm border border-border-strong bg-surface-subtle px-1.5 text-start text-caption-medium text-text-secondary hover:bg-hover" onClick={() => onOpenBlock?.(item.block)} data-testid="all-day-block">
                    {partOf(item.block, column.date)}
                    {item.block.title || t('calendars.block.name')}
                  </button>
                ) : item.kind === 'busy' ? (
                  <span key={`busy-${item.busy.userId}-${item.busy.start}`} className="truncate rounded-sm border border-dashed border-border-strong bg-chip px-1.5 text-caption text-text-secondary" data-testid="all-day-busy">
                    {item.busy.title ?? t('calendars.grid.busy')}
                  </span>
                ) : item.kind === 'class' ? (
                  <button key={classKey(item.class)} type="button" className="truncate rounded-sm bg-accent-soft px-1.5 text-start text-caption-medium text-text hover:bg-hover" onClick={() => onOpenClass?.(item.class)} data-testid="all-day-class">
                    {`${item.class.name} ${format.number(item.class.taken)}/${format.number(item.class.seats)}`}
                  </button>
                ) : (
                  <AllDayBooking key={appointmentKey(item.booking)} booking={item.booking} name={nameOf(item.booking)} onOpen={() => onOpen(appointmentKey(item.booking))} />
                ),
              )}
              {dueIn(column).map((task) => <DueTask key={task.id} task={task} />)}
            </div>
          ))}
        </div>
      ) : null}

      <div className="relative flex h-(--day) min-w-(--wide)">
        <div aria-hidden className={gutter}>
          {lanes && nowIndex >= 0 ? <span className="absolute -end-0.5 top-(--now) h-3 w-1 -translate-y-1/2 rounded-full bg-accent" style={{ '--now': `${(nowAt.minutes / 60) * HOUR}px` } as CSSProperties} /> : null}
          {HOURS.map((h) => (
            <div key={h} className="relative h-(--hour)">
              {h > 0 ? <span className="absolute -top-2.5 end-2 text-caption text-text-muted tabular-nums">{words.hour(h)}</span> : null}
            </div>
          ))}
        </div>

        <div ref={columnsRef} className="relative flex min-w-0 flex-1">
          <div aria-hidden className="pointer-events-none absolute inset-0">
            {HOURS.map((h) => (
              <div key={h} className="relative h-(--hour) border-t border-border first:border-t-0">
                <div className="absolute inset-x-0 top-1/2 border-t border-dashed border-border" />
              </div>
            ))}
          </div>

          {columns.map(({ key, date, lane, open }, dayIndex) => (
            <div
              key={key}
              className={cn('relative min-w-0 flex-1 cursor-cell border-s border-border', oneByOne && 'snap-start')}
              onClick={(event) => {
                if ((event.target as HTMLElement).closest('button')) return;
                const y = event.clientY - event.currentTarget.getBoundingClientRect().top;
                const minutes = Math.min(24 * 60 - SNAP, Math.max(0, Math.floor(((y / HOUR) * 60) / SNAP) * SNAP));
                onBook(date, minutes, lane?.id);
              }}
              data-testid="day-column"
              data-date={date}
              data-lane={lane?.id}
            >
              {open ? closedMinutes(open).map((c) => <div key={c.from} aria-hidden className="pointer-events-none absolute inset-x-0 top-(--top) h-(--h) bg-text/4" style={{ '--top': `${(c.from / 60) * HOUR}px`, '--h': `${((c.to - c.from) / 60) * HOUR}px` } as CSSProperties} data-testid="closed-time" />) : null}
              {(byDay.get(key) ?? []).map((slot) =>
                slot.item.kind === 'busy' ? (
                  <BusyBlock key={slot.key} slot={slot} />
                ) : slot.item.kind === 'block' ? (
                  <BlockedTime key={slot.key} slot={slot} block={slot.item.block} narrow={columnWidth * slot.width < 140} onOpen={onOpenBlock} />
                ) : slot.item.kind === 'class' ? (
                  <ClassBlock key={slot.key} words={words} visitTime={visitTime} slot={slot} shown={slot.item.class} staff={staffLine(slot.item.class.userIds)} width={columnWidth * slot.width} onOpen={onOpenClass} />
                ) : (
                  <BookingBlock
                    key={slot.key}
                    words={words}
                    visitTime={visitTime}
                    slot={slot}
                    booking={slot.item.booking}
                    name={nameOf(slot.item.booking)}
                    calendar={names.get(slot.item.booking.calendarId) ?? ''}
                    staffLine={staffLine}
                    lane={lane}
                    width={columnWidth * slot.width}
                    dragging={drag?.key === slot.key}
                    touching={touching === slot.key}
                    dayIndex={dayIndex}
                    handlers={handlers}
                    clickEndsDrag={clickEndsDrag}
                    onOpen={onOpen}
                  />
                ),
              )}
              {drag && drag.dayIndex === dayIndex ? <DropShadow drag={drag} byDay={byDay} /> : null}
            </div>
          ))}

          {nowIndex >= 0 ? (
            <div aria-hidden className={cn('pointer-events-none absolute inset-x-0 top-(--now)', lanes ? 'z-5' : 'z-20')} style={{ '--now': `${(nowAt.minutes / 60) * HOUR}px` } as CSSProperties} data-testid="now-line">
              <div className="h-px bg-accent/40" />
              <div className="absolute -top-px start-(--start) w-(--width) h-0.5 bg-accent before:absolute before:start-0 before:-top-1.25 before:h-3 before:w-0.75 before:rounded-full before:bg-accent" style={{ '--start': `${(nowIndex / columns.length) * 100}%`, '--width': `${100 * nowWide}%` } as CSSProperties} />
            </div>
          ) : null}
        </div>
      </div>
    </div>
  );
}

function LanePicker({ lanes, scroller, columnWidth }: { lanes: readonly Lane[]; scroller: RefObject<HTMLDivElement | null>; columnWidth: number }) {
  const { t, dir } = useApp();
  const [at, setAt] = useState(0);
  const row = useRef<HTMLDivElement>(null);
  useEffect(() => {
    const el = scroller.current;
    if (!el) return;
    const seen = () => setAt(Math.round(Math.abs(el.scrollLeft) / Math.max(1, columnWidth)));
    seen();
    el.addEventListener('scroll', seen, { passive: true });
    return () => el.removeEventListener('scroll', seen);
  }, [scroller, columnWidth]);
  useEffect(() => {
    const chip = row.current?.children[at];
    if (row.current && chip instanceof HTMLElement) row.current.scrollTo({ left: chip.offsetLeft - (row.current.clientWidth - chip.clientWidth) / 2, behavior: 'smooth' });
  }, [at]);
  return (
    <div ref={row} className="sticky start-0 top-0 z-30 flex h-14 w-(--screen) items-center gap-1.5 overflow-x-auto border-b border-border bg-surface px-2" role="group" aria-label={t('calendars.day.columns')} data-testid="lane-picker">
      {lanes.map((lane, i) => (
        <button
          key={lane.id}
          type="button"
          aria-pressed={i === at}
          onClick={() => scroller.current?.scrollTo({ left: i * columnWidth * (dir === 'rtl' ? -1 : 1), behavior: 'smooth' })}
          className={cn('inline-flex h-control shrink-0 items-center gap-2 rounded-full border px-3 text-control-sm', i === at ? 'border-accent-border bg-accent-soft text-text-accent' : 'border-border text-text-secondary')}
        >
          {lane.person ? <Avatar name={lane.name} size={22} /> : null}
          {lane.name}
        </button>
      ))}
    </div>
  );
}

function DropShadow({ drag, byDay }: { drag: { key: string; from: number }; byDay: Map<string, Slotted<Item>[]> }) {
  const words = useCalendarWords();
  const slot = useMemo(() => [...byDay.values()].flat().find((s) => s.key === drag.key), [byDay, drag.key]);
  if (!slot) return null;
  const length = slot.to - slot.from;
  return (
    <div
      aria-hidden
      className="pointer-events-none absolute inset-x-0.5 top-(--top) z-30 h-(--h) overflow-hidden rounded-sm border-2 border-dashed border-text-accent bg-surface/80 px-2 py-1"
      style={{ '--top': `${(drag.from / 60) * HOUR}px`, '--h': `${(length / 60) * HOUR - 2}px` } as CSSProperties}
      data-testid="drop-target"
    >
      <span className="block truncate text-caption-medium text-text-accent tabular-nums">{words.minutesRange(drag.from, drag.from + length)}</span>
    </div>
  );
}

function AllDayBooking({ booking, name, onOpen }: { booking: ListedBooking; name: string | null; onOpen: () => void }) {
  const words = useCalendarWords();
  const look = lookOf(booking.status);
  return (
    <button
      type="button"
      className={cn('relative min-h-5 min-w-0 truncate rounded-sm ps-2 pe-1 text-start text-caption-medium text-text before:absolute before:inset-y-0 before:start-0 before:w-0.75', LOOK_BLOCK[look])}
      title={`${name ?? ''}, ${words.status(booking.status, booking.holdExpiresAt)}`}
      onClick={onOpen}
      data-testid="all-day-booking"
      data-status={booking.status}
    >
      {name ?? ' '}
    </button>
  );
}

function BlockedTime({ slot, block, narrow, onOpen }: { slot: Slotted<Item>; block: BlockShown; narrow: boolean; onOpen: ((block: BlockShown) => void) | undefined }) {
  const { t } = useApp();
  const words = useCalendarWords();
  const title = block.title || t('calendars.block.name');
  return (
    <button
      type="button"
      className="absolute start-(--x) top-(--top) z-10 flex h-(--h) w-(--w) flex-col items-stretch overflow-hidden rounded-sm border border-border-strong bg-surface-subtle px-2 py-1 text-start text-caption text-text-secondary transition-colors hover:bg-hover focus-visible:outline-2 focus-visible:outline-offset-1 focus-visible:outline-focus"
      style={{
        '--top': `${(slot.from / 60) * HOUR}px`,
        '--h': `${((slot.to - slot.from) / 60) * HOUR - 2}px`,
        '--x': `calc(${slot.x * 100}% + 2px)`,
        '--w': `calc(${slot.width * 100}% - 4px)`,
      } as CSSProperties}
      title={`${title}, ${words.timeRange(block.start, block.end)}`}
      onClick={(event) => {
        event.stopPropagation();
        onOpen?.(block);
      }}
      data-testid="block-event"
    >
      <span className="truncate text-caption-medium text-text-secondary">{title}</span>
      <span className="truncate tabular-nums">{narrow ? words.shortRange(block.start, block.end) : words.timeRange(block.start, block.end)}</span>
    </button>
  );
}

function ClassBlock({ words, visitTime, slot, shown, staff, width, onOpen }: { words: CalendarWords; visitTime: VisitTimeOf; slot: Slotted<Item>; shown: ClassShown; staff: string; width: number; onOpen: ((c: ClassShown) => void) | undefined }) {
  const { t, format } = useApp();
  const lines = linesOf(slot);
  const taken = `${format.number(shown.taken)}/${format.number(shown.seats)}`;
  const starts = visitTime(shown.calendarId, shown.start);
  const there = starts && (starts.both.length * 7 <= width - 20 ? starts.both : wholeOrNone(starts.there, width - 4));
  const range = visitTime(shown.calendarId, shown.start, shown.end)?.both ?? words.timeRange(shown.start, shown.end);
  const time = there ?? (width < 170 ? words.shortTime(shown.start) : range);
  const under = width < 120 && lines > 1;
  const count = <span className="shrink-0 text-caption-medium text-text tabular-nums" data-testid="class-taken">{taken}</span>;
  const label = [shown.name, range, staff, t('calendars.class.taken', { taken: format.number(shown.taken), seats: format.number(shown.seats) })].filter(Boolean).join(', ');
  return (
    <button
      type="button"
      className={cn(
        'absolute start-(--x) top-(--top) z-10 flex h-(--h) w-(--w) flex-col items-stretch overflow-hidden rounded-sm py-1 text-start transition-colors before:absolute before:inset-y-0 before:start-0 before:w-0.75 focus-visible:outline-2 focus-visible:outline-offset-1 focus-visible:outline-focus',
        width < 120 ? 'ps-1.5 pe-1' : 'ps-2.5 pe-1.5',
        LOOK_BLOCK[shown.taken ? 'confirmed' : 'booked'],
      )}
      style={{
        '--top': `${(slot.from / 60) * HOUR}px`,
        '--h': `${((slot.to - slot.from) / 60) * HOUR - 2}px`,
        '--x': `calc(${slot.x * 100}% + 2px)`,
        '--w': `calc(${slot.width * 100}% - 4px)`,
      } as CSSProperties}
      title={label}
      aria-label={label}
      onClick={() => onOpen?.(shown)}
      data-testid="class-event"
      data-taken={shown.taken}
    >
      <span className="flex min-w-0 items-baseline gap-1.5">
        <span className="min-w-0 flex-1 truncate text-small-medium text-text">{shown.name}</span>
        {under ? null : count}
      </span>
      {under ? count : null}
      {(under ? there && lines > 2 : lines > 1) ? <span className="truncate text-caption text-text-secondary tabular-nums">{lines === 2 && staff ? [time, staff].filter(Boolean).join(' · ') : time}</span> : null}
      {lines > (under && there ? 3 : 2) && staff ? <span className="truncate text-caption text-text-secondary">{staff}</span> : null}
    </button>
  );
}

function BusyBlock({ slot }: { slot: Slotted<Item> }) {
  const { t } = useApp();
  return (
    <div
      className="pointer-events-none absolute start-(--x) top-(--top) h-(--h) w-(--w) overflow-hidden rounded-sm border border-dashed border-border-strong bg-chip px-2 py-1 text-caption text-text-secondary"
      style={{
        '--top': `${(slot.from / 60) * HOUR}px`,
        '--h': `${((slot.to - slot.from) / 60) * HOUR - 2}px`,
        '--x': `calc(${slot.x * 100}% + 2px)`,
        '--w': `calc(${slot.width * 100}% - 4px)`,
      } as CSSProperties}
      data-testid="busy-block"
    >
      {t('calendars.grid.busy')}
    </div>
  );
}

interface BookingBlockProps {
  words: CalendarWords;
  visitTime: VisitTimeOf;
  name: string | null;
  slot: Slotted<Item>;
  booking: ListedBooking;
  calendar: string;
  width: number;
  dragging: boolean;
  touching: boolean;
  dayIndex: number;
  handlers: (key: string, origin: Origin) => DragHandlers;
  clickEndsDrag: (key: string) => boolean;
  onOpen: (key: string) => void;
  staffLine: (ids: readonly string[]) => string;
  lane: Lane | null;
}

const wholeOrNone = (hour: string, room: number) => (hour.length * 6.3 <= room - 10 ? hour : '');

const linesOf = ({ from, to, coveredFrom }: Slotted<Item>) => bookingLines((coveredFrom ?? to) - from);

const BookingBlock = memo(function BookingBlock({ words, visitTime, slot, booking, name, calendar, width, dragging, touching, dayIndex, handlers, clickEndsDrag, onOpen, staffLine, lane }: BookingBlockProps) {
  const { t } = useApp();
  const look = lookOf(booking.status);
  const height = ((slot.to - slot.from) / 60) * HOUR - 2;
  const lines = linesOf(slot);
  const staff = lines > 2 ? staffLine(booking.userIds.filter((id) => id !== lane?.id)) : '';
  const narrow = width < 120;
  const starts = visitTime(booking.calendarId, booking.start);
  const range = visitTime(booking.calendarId, booking.start, booking.end)?.both ?? words.timeRange(booking.start, booking.end);
  const room = width - 4 - (narrow ? 10 : 16);
  const fits = (text: string) => text.length * 7 <= room;
  const short = words.shortRange(booking.start, booking.end);
  const start = starts ? wholeOrNone(starts.there, room) : words.shortTime(booking.start);
  const time = fits(range) ? range : starts && fits(starts.both) ? starts.both : !starts && fits(short) ? short : start;
  const status = words.status(booking.status, booking.holdExpiresAt);
  const label = t('calendars.grid.bookingLabel', { name: name ?? '', time: range, calendar, status });
  const nameLook = cn('min-w-0 text-small-medium text-text', look === 'cancelled' && 'text-text-secondary line-through');
  return (
    <button
      type="button"
      className={cn(
        'group/booking absolute start-(--x) top-(--top) flex h-(--h) w-(--w) cursor-pointer touch-manipulation flex-col items-stretch overflow-hidden rounded-sm py-1 text-start transition-colors select-none',
        narrow ? 'ps-1.5 pe-1' : 'ps-2.5 pe-1.5',
        'before:absolute before:inset-y-0 before:start-0 before:w-0.75',
        'focus-visible:outline-2 focus-visible:outline-offset-1 focus-visible:outline-focus',
        slot.layer === 0 ? 'z-10' : slot.layer === 1 ? 'z-11 shadow-dot-cutout' : 'z-12 shadow-dot-cutout',
        LOOK_BLOCK[look],
        dragging && 'cursor-grabbing opacity-60',
        touching && 'touch-none',
      )}
      style={{
        '--top': `${(slot.from / 60) * HOUR}px`,
        '--h': `${height}px`,
        '--x': `calc(${slot.x * 100}% + 2px)`,
        '--w': `calc(${slot.width * 100}% - 4px)`,
      } as CSSProperties}
      title={label}
      aria-label={label}
      onClick={(event) => {
        event.stopPropagation();
        if (!clickEndsDrag(slot.key)) onOpen(slot.key);
      }}
      {...handlers(slot.key, { dayIndex, from: slot.from, length: slot.to - slot.from })}
      data-testid="booking-event"
      data-status={booking.status}
    >
      {lines === 1 ? (
        <span className="flex min-w-0 items-baseline gap-1.5">
          <span className={cn(nameLook, 'truncate', lane && 'max-w-full shrink-0')}>{name ?? ' '}</span>
          <span className={cn('text-caption text-text-secondary tabular-nums', lane ? 'min-w-0 truncate' : 'shrink-0')}>{starts ? (fits(`${name ?? ''} ${starts.both}`) ? starts.both : lane && !fits(`${name ?? ''} ${start}`) ? '' : start) : (lane ? calendar : narrow ? start : words.time(booking.start))}</span>
        </span>
      ) : (
        <>
          <span className={cn(nameLook, 'truncate')}>{name ?? ' '}</span>
          <span className="flex min-w-0 items-center gap-1 truncate text-caption text-text-secondary">
            <span aria-hidden className={cn('size-1.5 shrink-0 rounded-full', LOOK_DOT[look])} data-testid="booking-status-mark" />
            <span className="shrink-0 tabular-nums">{lines === 2 && lane && !fits(`${time} · ${calendar}`) ? start : time}</span>
            {lines === 2 && (lane || width >= 220) && calendar ? <span className="min-w-0 truncate">{narrow ? calendar : `· ${calendar}`}</span> : null}
          </span>
          {lines > 2 && calendar ? <span className="min-w-0 truncate text-caption text-text-secondary">{lines === 3 && staff ? `${calendar} · ${staff}` : calendar}</span> : null}
          {lines > 3 && staff ? <span className="min-w-0 truncate text-caption text-text-secondary">{staff}</span> : null}
        </>
      )}
    </button>
  );
});
