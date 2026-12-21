// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { cn } from '@mados/ui';
import { useMemo, useState } from 'react';
import { useApp } from '../../app-context.tsx';
import { instantOf, wallClock } from './calendar-layout.ts';
import { LOOK_BLOCK, lookOf, useCalendarWords } from './calendar-words.ts';
import { useBookingDrag, type DragHandlers, type Dragging } from './booking-drag.ts';
import { useBookingNames, type ListedBooking } from './booking-names.ts';
import { appointmentKey } from './occurrence.ts';
import type { CalendarRow } from './types.ts';
import type { BlockShown } from './block-sheet.tsx';

const SHOWN = 3;

export interface MonthGridProps {
  days: readonly string[];
  month: string;
  bookings: readonly ListedBooking[];
  blocks?: readonly BlockShown[];
  onOpenBlock?: (block: BlockShown) => void;
  calendars: readonly CalendarRow[];
  today: string;
  onOpen: (key: string) => void;
  onBook: (date: string) => void;
  onDay: (date: string) => void;
  onMove: (key: string, start: string) => Promise<boolean>;
}

export function MonthGrid({ days, month, bookings, blocks = [], onOpenBlock, calendars, today, onOpen, onBook, onDay, onMove }: MonthGridProps) {
  const { t, prefs, format } = useApp();
  const words = useCalendarWords();
  const zone = prefs.timeZone;
  const [over, setOver] = useState<string | null>(null);
  const byDay = useMemo(() => {
    const map = new Map<string, { booking: ListedBooking; minutes: number }[]>();
    for (const booking of bookings) {
      const at = wallClock(booking.start, zone);
      const entries = map.get(at.date);
      const row = { booking, minutes: at.minutes };
      if (entries) entries.push(row);
      else map.set(at.date, [row]);
    }
    for (const list of map.values()) list.sort((a, b) => a.minutes - b.minutes);
    return map;
  }, [bookings, zone]);
  const blocksByDay = useMemo(() => {
    const map = new Map<string, BlockShown[]>();
    for (const block of blocks) {
      const from = wallClock(block.start, zone);
      const to = wallClock(block.end, zone);
      for (const d of days) {
        if (d < from.date || d > to.date || (d === to.date && to.minutes === 0 && d !== from.date)) continue;
        const entries = map.get(d);
        if (entries) entries.push(block);
        else map.set(d, [block]);
      }
    }
    return map;
  }, [blocks, days, zone]);

  const cells = days.map(date => {
    const list = byDay.get(date) ?? [];
    const blocks = blocksByDay.get(date) ?? [];
    const shown = list.slice(0, Math.max(0, SHOWN - blocks.length));
    return { date, blocks: blocks.slice(0, SHOWN), shown, hidden: list.length - shown.length + Math.max(0, blocks.length - SHOWN) };
  });
  const nameOf = useBookingNames(cells.flatMap(cell => cell.shown.map(row => row.booking)));

  const dayAt = (d: Dragging<{ date: string; minutes: number }>) =>
    document.elementFromPoint(d.x, d.y)?.closest<HTMLElement>('[data-testid="month-day"]')?.dataset['date'] ?? null;
  const [dragging, setDragging] = useState<string | null>(null);
  const { handlers, clickEndsDrag, touching } = useBookingDrag<{ date: string; minutes: number }>({
    onMove: (d) => {
      setDragging(d.key);
      setOver(dayAt(d));
    },
    onCancel: () => {
      setDragging(null);
      setOver(null);
    },
    onDrop: (d) => {
      const date = dayAt(d);
      setDragging(null);
      setOver(null);
      if (!date || date === d.origin.date) return;
      const start = instantOf(date, d.origin.minutes, zone);
      if (start) void onMove(d.key, start);
    },
  });

  return (
    <div className={cn('flex min-h-0 flex-1 flex-col', touching && 'touch-none')} data-testid="month-grid">
      <div className="grid grid-cols-7 border-b border-border">
        {days.slice(0, 7).map((d) => (
          <div key={d} className="px-3 py-2 text-small-medium text-text-secondary">
            {words.weekday(d)}
          </div>
        ))}
      </div>
      <div className="grid min-h-0 flex-1 auto-rows-fr grid-cols-7 overflow-auto">
        {cells.map(({ date, blocks: dayBlocks, shown, hidden }, i) => {
          const inMonth = date.startsWith(month);
          const isToday = date === today;
          return (
            <div
              key={date}
              className={cn(
                'relative flex min-h-28 min-w-0 cursor-cell flex-col gap-1 border-border p-1.5',
                i % 7 ? 'border-s' : '',
                i >= 7 ? 'border-t' : '',
                inMonth ? 'bg-surface' : 'bg-surface-subtle',
                over === date && 'bg-accent-soft',
                isToday && 'before:absolute before:inset-x-3 before:top-0 before:h-0.75 before:rounded-b-full before:bg-accent',
              )}
              onClick={(event) => {
                if ((event.target as HTMLElement).closest('button')) return;
                onBook(date);
              }}
              data-testid="month-day"
              data-date={date}
            >
              <div className="flex items-center justify-between gap-1">
                <button
                  type="button"
                  className={cn(
                    'rounded-sm px-1 text-small-medium tabular-nums hover:bg-hover',
                    isToday ? 'text-text-accent' : inMonth ? 'text-text' : 'text-text-muted',
                  )}
                  aria-label={words.dayLong(date)}
                  aria-current={isToday ? 'date' : undefined}
                  onClick={() => onDay(date)}
                >
                  {words.dayNumber(date)}
                </button>
              </div>
              {dayBlocks.map((block) => (
                <button
                  key={`${block.id}-${block.start}`}
                  type="button"
                  className="flex min-w-0 items-center gap-1.5 rounded-sm border border-border-strong bg-surface-subtle px-1.5 text-start text-caption text-text-secondary hover:bg-hover"
                  title={`${block.title || t('calendars.block.name')}, ${words.timeRange(block.start, block.end)}`}
                  onClick={() => onOpenBlock?.(block)}
                  data-testid="month-block"
                >
                  <span className="shrink-0 tabular-nums">{words.shortTime(block.start)}</span>
                  <span className="truncate text-caption-medium">{block.title || t('calendars.block.name')}</span>
                </button>
              ))}
              {shown.map(({ booking, minutes }) => {
                const key = appointmentKey(booking);
                return (
                  <MonthBooking
                    key={key}
                    booking={booking}
                    name={nameOf(booking)}
                    calendar={calendars.find((c) => c.id === booking.calendarId)?.name ?? ''}
                    dragging={dragging === key}
                    drag={handlers(key, { date, minutes })}
                    onOpen={() => {
                      if (!clickEndsDrag(key)) onOpen(key);
                    }}
                  />
                );
              })}
              {hidden > 0 ? (
                <button type="button" className="self-start rounded-sm px-1 text-caption-medium text-text-accent hover:bg-hover" onClick={() => onDay(date)}>
                  {t('calendars.grid.more', { count: format.number(hidden) })}
                </button>
              ) : null}
            </div>
          );
        })}
      </div>
    </div>
  );
}

function MonthBooking({ booking, name, calendar, dragging, drag, onOpen }: { booking: ListedBooking; name: string | null; calendar: string; dragging: boolean; drag: DragHandlers; onOpen: () => void }) {
  const { t } = useApp();
  const words = useCalendarWords();
  const look = lookOf(booking.status);
  const time = words.timeRange(booking.start, booking.end);
  const label = t('calendars.grid.bookingLabel', { name: name ?? '', time, calendar, status: words.status(booking.status) });
  return (
    <button
      type="button"
      onClick={onOpen}
      {...drag}
      className={cn(
        'relative flex h-6 min-w-0 shrink-0 touch-manipulation items-center gap-1.5 overflow-hidden rounded-xs ps-2 pe-1 text-start transition-colors select-none',
        'before:absolute before:inset-y-0 before:start-0 before:w-0.75',
        'focus-visible:outline-2 focus-visible:outline-offset-1 focus-visible:outline-focus',
        LOOK_BLOCK[look],
        dragging && 'opacity-60',
      )}
      title={label}
      aria-label={label}
      data-testid="booking-event"
      data-status={booking.status}
    >
      <span className={cn('min-w-0 flex-1 truncate text-caption-medium text-text', look === 'cancelled' && 'text-text-secondary line-through')}>{name ?? ' '}</span>
      <span className="shrink-0 text-caption text-text-secondary tabular-nums">{words.time(booking.start)}</span>
    </button>
  );
}
