// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { cn } from '@mados/ui';
import { memo, useEffect, useLayoutEffect, useMemo, useRef, useState, type CSSProperties } from 'react';
import { useApp } from '../../app-context.tsx';
import { bookingLines, HOUR, instantOf, place, sideBySide, wallClock, type Placed, type Slotted } from './calendar-layout.ts';
import { LOOK_BLOCK, LOOK_DOT, lookOf, useCalendarWords, type CalendarWords } from './calendar-words.ts';
import { useBookingDrag, type DragHandlers, type Dragging } from './booking-drag.ts';
import { useBookingNames, useStaffLines, type ListedBooking } from './booking-names.ts';
import { appointmentKey } from './occurrence.ts';
import type { CalendarRow } from './types.ts';
import type { BlockShown } from './block-sheet.tsx';

export { HOUR };
const SNAP = 15;
const DAY_MS = 86_400_000;
const HOURS = Array.from({ length: 24 }, (_, h) => h);

export interface Busy {
  userId: string;
  start: string;
  end: string;
  title: string | null;
}

type Item = { kind: 'booking'; booking: ListedBooking } | { kind: 'busy'; busy: Busy } | { kind: 'block'; block: BlockShown };

export interface TimeGridProps {
  days: readonly string[];
  bookings: readonly ListedBooking[];
  busy: readonly Busy[];
  blocks?: readonly BlockShown[];
  onOpenBlock?: (block: BlockShown) => void;
  calendars: readonly CalendarRow[];
  today: string;
  startAt: number;
  scrollKey: string;
  ready: boolean;
  onOpen: (key: string) => void;
  onBook: (date: string, minutes?: number) => void;
  onDay: (date: string) => void;
  onMove: (key: string, start: string) => Promise<boolean>;
  seatsLeft?: ReadonlyMap<string, number>;
}

interface Origin {
  dayIndex: number;
  from: number;
  length: number;
}

export function TimeGrid({ days, bookings, busy, blocks = [], onOpenBlock, calendars, today, startAt, scrollKey, ready, onOpen, onBook, onDay, onMove, seatsLeft }: TimeGridProps) {
  const { t, prefs, dir, format } = useApp();
  const words = useCalendarWords();
  const zone = prefs.timeZone;
  const scroller = useRef<HTMLDivElement>(null);
  const columnsRef = useRef<HTMLDivElement>(null);
  const [columnWidth, setColumnWidth] = useState(160);
  const [now, setNow] = useState(() => new Date().toISOString());
  const [drag, setDrag] = useState<{ key: string; dayIndex: number; from: number } | null>(null);
  const [pending, setPending] = useState<Record<string, { date: string; from: number }>>({});

  useEffect(() => setPending((old) => Object.keys(old).length ? {} : old), [bookings]);

  useEffect(() => {
    const id = window.setInterval(() => setNow(new Date().toISOString()), 60_000);
    return () => window.clearInterval(id);
  }, []);

  useLayoutEffect(() => {
    const el = columnsRef.current;
    if (!el) return;
    const measure = () => setColumnWidth(el.getBoundingClientRect().width / Math.max(1, days.length));
    measure();
    const observer = new ResizeObserver(measure);
    observer.observe(el);
    return () => observer.disconnect();
  }, [days.length]);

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
    ];
    const spanOf = (i: Item) => (i.kind === 'booking' ? i.booking : i.kind === 'busy' ? i.busy : i.block);
    const timed: Item[] = [];
    const covers = new Map<string, Item[]>(days.map((d) => [d, []]));
    for (const item of items) {
      const span = spanOf(item);
      if (Date.parse(span.end) - Date.parse(span.start) < DAY_MS) {
        timed.push(item);
        continue;
      }
      const from = wallClock(span.start, zone);
      const to = wallClock(span.end, zone);
      for (const d of days) if (d >= from.date && (d < to.date || (d === to.date && to.minutes > 0))) covers.get(d)?.push(item);
    }
    return { timed, allDay: covers };
  }, [bookings, busy, blocks, zone, days]);
  const hasAllDay = [...allDay.values()].some((list) => list.length > 0);

  const placed = useMemo(
    () => place(
      timed,
      (i) => (i.kind === 'booking' ? appointmentKey(i.booking) : i.kind === 'busy' ? `busy-${i.busy.userId}-${i.busy.start}` : `block-${i.block.id}-${i.block.start}`),
      (i) => (i.kind === 'booking' ? i.booking : i.kind === 'busy' ? i.busy : i.block),
      zone,
    ),
    [timed, zone],
  );
  const byDay = useMemo(() => {
    const positioned = placed.map((p): Placed<Item> => {
      const moved = pending[p.key];
      return moved ? { ...p, date: moved.date, from: moved.from, to: moved.from + (p.to - p.from) } : p;
    });
    return new Map(days.map((d) => [d, sideBySide(positioned.filter((p) => p.date === d))]));
  }, [placed, days, pending]);

  const visibleBookings = useMemo(() => [
    ...[...byDay.values()].flatMap(slots => slots.flatMap(({ item }) => item.kind === 'booking' ? [item.booking] : [])),
    ...[...allDay.values()].flatMap(items => items.flatMap(item => item.kind === 'booking' ? [item.booking] : [])),
  ], [byDay, allDay]);
  const nameOf = useBookingNames(visibleBookings);
  const staffLine = useStaffLines([...byDay.values()].some((slots) => slots.some((slot) => slot.item.kind === 'booking' && slot.item.booking.userIds.length > 0 && linesOf(slot) > 3)));
  const names = useMemo(() => new Map(calendars.map((c) => [c.id, c.name])), [calendars]);

  const nowAt = wallClock(now, zone);
  const nowIndex = days.indexOf(nowAt.date);

  const landing = (d: Dragging<Origin>) => {
    const minutes = Math.round(((d.dy / HOUR) * 60) / SNAP) * SNAP;
    const dayShift = Math.round(d.dx / columnWidth) * (dir === 'rtl' ? -1 : 1);
    const dayIndex = Math.min(days.length - 1, Math.max(0, d.origin.dayIndex + dayShift));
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
      const date = days[target.dayIndex];
      if (!date || (target.dayIndex === d.origin.dayIndex && target.from === d.origin.from)) return;
      const start = instantOf(date, target.from, zone);
      if (!start) return;
      setPending((was) => ({ ...was, [d.key]: { date, from: target.from } }));
      void onMove(d.key, start).then((ok) => {
        if (!ok) setPending((was) => Object.fromEntries(Object.entries(was).filter(([key]) => key !== d.key)));
      });
    },
  });

  return (
    <div
      ref={scroller}
      className={cn('relative min-h-0 flex-1 overflow-auto', touching && 'touch-none')}
      style={{ '--hour': `${HOUR}px`, '--day': `${HOUR * 24}px` } as CSSProperties}
      data-testid="time-grid"
    >
      <div className="sticky top-0 z-30 flex border-b border-border bg-surface">
        <div className="flex w-14 shrink-0 items-end justify-center pb-2 text-micro text-text-muted">{words.zoneName}</div>
        {days.map((date) => {
          const count = (byDay.get(date) ?? []).filter((s) => s.item.kind === 'booking').length + (allDay.get(date) ?? []).filter((i) => i.kind === 'booking').length;
          const isToday = date === today;
          const countWords = count ? t('calendars.grid.dayCount', { count: format.number(count) }) : t('calendars.grid.dayFree');
          const body = (
            <span className={cn('flex max-w-full overflow-hidden', days.length > 1 ? 'flex-col sm:flex-row sm:items-baseline sm:gap-1.5' : 'items-baseline gap-1.5')}>
              <span className={cn('text-small', isToday ? 'text-text-accent' : 'text-text-muted')}>{words.weekday(date)}</span>
              <span className={cn('text-title-sm', isToday ? 'text-text-accent' : 'text-text')}>{words.dayNumber(date)}</span>
            </span>
          );
          const look = cn(
            'relative flex h-14 min-w-0 flex-1 flex-col items-start justify-center overflow-hidden border-s border-border px-1.5 text-start sm:px-3',
            isToday && 'before:absolute before:inset-x-3 before:top-0 before:h-0.75 before:rounded-b-full before:bg-accent',
          );
          return days.length > 1 ? (
            <button key={date} type="button" className={cn(look, 'transition-colors hover:bg-hover')} onClick={() => onDay(date)} aria-label={`${words.dayLong(date)}, ${countWords}`} aria-current={isToday ? 'date' : undefined} data-testid="day-header">
              {body}
            </button>
          ) : (
            <div key={date} className={look} aria-current={isToday ? 'date' : undefined} data-testid="day-header">
              {body}
            </div>
          );
        })}
      </div>
      {hasAllDay ? (
        <div className="sticky top-14 z-30 flex border-b border-border bg-surface" data-testid="all-day-row">
          <div className="flex w-14 shrink-0 items-center justify-center text-micro text-text-muted">{t('calendars.grid.allDay')}</div>
          {days.map((date) => (
            <div key={date} className="flex min-w-0 flex-1 flex-col gap-0.5 border-s border-border p-0.5">
              {(allDay.get(date) ?? []).map((item) =>
                item.kind === 'block' ? (
                  <button key={`block-${item.block.id}-${item.block.start}`} type="button" className="truncate rounded-sm border border-border-strong bg-surface-subtle px-1.5 text-start text-caption-medium text-text-secondary hover:bg-hover" onClick={() => onOpenBlock?.(item.block)} data-testid="all-day-block">
                    {item.block.title || t('calendars.block.name')}
                  </button>
                ) : item.kind === 'busy' ? (
                  <span key={`busy-${item.busy.userId}-${item.busy.start}`} className="truncate rounded-sm border border-dashed border-border-strong bg-chip px-1.5 text-caption text-text-secondary" data-testid="all-day-busy">
                    {item.busy.title ?? t('calendars.grid.busy')}
                  </span>
                ) : (
                  <AllDayBooking key={appointmentKey(item.booking)} booking={item.booking} name={nameOf(item.booking)} onOpen={() => onOpen(appointmentKey(item.booking))} />
                ),
              )}
            </div>
          ))}
        </div>
      ) : null}

      <div className="relative flex h-(--day)">
        <div aria-hidden className="w-14 shrink-0">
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

          {days.map((date, dayIndex) => (
            <div
              key={date}
              className="relative min-w-0 flex-1 cursor-cell border-s border-border"
              onClick={(event) => {
                if ((event.target as HTMLElement).closest('[data-testid="booking-event"], [data-testid="block-event"]')) return;
                const y = event.clientY - event.currentTarget.getBoundingClientRect().top;
                const minutes = Math.min(24 * 60 - SNAP, Math.max(0, Math.floor(((y / HOUR) * 60) / SNAP) * SNAP));
                onBook(date, minutes);
              }}
              data-testid="day-column"
              data-date={date}
            >
              {(byDay.get(date) ?? []).map((slot) =>
                slot.item.kind === 'busy' ? (
                  <BusyBlock key={slot.key} slot={slot} />
                ) : slot.item.kind === 'block' ? (
                  <BlockedTime key={slot.key} slot={slot} block={slot.item.block} onOpen={onOpenBlock} />
                ) : (
                  <BookingBlock
                    key={slot.key}
                    words={words}
                    slot={slot}
                    booking={slot.item.booking}
                    name={nameOf(slot.item.booking)}
                    calendar={names.get(slot.item.booking.calendarId) ?? ''}
                    staffLine={staffLine}
                    seatsLeft={seatsLeft?.get(`${slot.item.booking.calendarId} ${slot.item.booking.start}`) ?? null}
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
              {drag && days[drag.dayIndex] === date ? <DropShadow drag={drag} byDay={byDay} /> : null}
            </div>
          ))}

          {nowIndex >= 0 ? (
            <div aria-hidden className="pointer-events-none absolute inset-x-0 top-(--now) z-20" style={{ '--now': `${(nowAt.minutes / 60) * HOUR}px` } as CSSProperties} data-testid="now-line">
              <div className="h-px bg-accent/40" />
              <div className="absolute -top-px start-(--start) w-(--width) h-0.5 bg-accent before:absolute before:start-0 before:-top-1.25 before:h-3 before:w-0.75 before:rounded-full before:bg-accent" style={{ '--start': `${(nowIndex / days.length) * 100}%`, '--width': `${100 / days.length}%` } as CSSProperties} />
            </div>
          ) : null}
        </div>
      </div>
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
      title={`${name ?? ''}, ${words.status(booking.status)}`}
      onClick={onOpen}
      data-testid="all-day-booking"
      data-status={booking.status}
    >
      {name ?? ' '}
    </button>
  );
}

function BlockedTime({ slot, block, onOpen }: { slot: Slotted<Item>; block: BlockShown; onOpen: ((block: BlockShown) => void) | undefined }) {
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
      <span className="truncate tabular-nums">{words.timeRange(block.start, block.end)}</span>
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
  seatsLeft?: number | null;
}

const linesOf = ({ from, to, coveredFrom }: Slotted<Item>) => bookingLines((coveredFrom ?? to) - from);

const BookingBlock = memo(function BookingBlock({ words, slot, booking, name, calendar, width, dragging, touching, dayIndex, handlers, clickEndsDrag, onOpen, staffLine, seatsLeft = null }: BookingBlockProps) {
  const { t, format } = useApp();
  const look = lookOf(booking.status);
  const height = ((slot.to - slot.from) / 60) * HOUR - 2;
  const lines = linesOf(slot);
  const staff = lines > 3 ? staffLine(booking.userIds) : '';
  const narrow = width < 120;
  const range = words.timeRange(booking.start, booking.end);
  const room = width - 4 - (narrow ? 10 : 16);
  const fits = (text: string) => text.length * 7 <= room;
  const short = words.shortRange(booking.start, booking.end);
  const time = fits(range) ? range : fits(short) ? short : words.shortTime(booking.start);
  const status = words.status(booking.status);
  const seats = seatsLeft === null || look === 'cancelled' ? null : t('calendars.slots.seatsLeft', { count: format.number(seatsLeft) });
  const label = `${t('calendars.grid.bookingLabel', { name: name ?? '', time: range, calendar, status })}${seats ? `, ${seats}` : ''}`;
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
          <span className={cn(nameLook, 'truncate')}>{name ?? ' '}</span>
          <span className="shrink-0 text-caption text-text-secondary tabular-nums">{narrow ? words.shortTime(booking.start) : words.time(booking.start)}</span>
        </span>
      ) : (
        <>
          <span className={cn(nameLook, 'truncate')}>{name ?? ' '}</span>
          <span className="flex min-w-0 items-center gap-1 truncate text-caption text-text-secondary">
            <span aria-hidden className={cn('size-1.5 shrink-0 rounded-full', LOOK_DOT[look])} data-testid="booking-status-mark" />
            <span className="tabular-nums">{time}</span>
            {seats && lines <= 2 ? <span className="shrink-0 tabular-nums" data-testid="booking-seats-left">{` · ${seats}`}</span> : null}
            {lines === 2 && width >= 220 && calendar ? ` · ${calendar}` : null}
          </span>
          {lines > 2 && (calendar || seats) ? (
            <span className="flex min-w-0 text-caption text-text-secondary">
              <span className="min-w-0 truncate">{calendar}</span>
              {seats ? <span className="shrink-0 whitespace-pre tabular-nums" data-testid="booking-seats-left">{`${calendar ? ' · ' : ''}${seats}`}</span> : null}
            </span>
          ) : null}
          {lines > 3 && staff ? <span className="min-w-0 truncate text-caption text-text-secondary">{staff}</span> : null}
        </>
      )}
    </button>
  );
});
