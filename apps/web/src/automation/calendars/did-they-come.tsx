// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button } from '@mados/ui';
import { useEffect, useState } from 'react';
import { useApp } from '../../app-context.tsx';
import { useAct } from '../../shared/act.tsx';
import { IfMay } from '../../shared/may.tsx';
import { useVisitTime } from '../../shared/visit-time.ts';
import { useContacts, type ListedBooking } from './booking-names.ts';
import { useCalendarWords } from './calendar-words.ts';
import { classKey, type ClassShown } from './class-sheet.tsx';
import { appointmentKey } from './occurrence.ts';

const REFRESH = ['calendars.bookings.list', 'calendars.bookings.get', 'calendars.classes.list', 'activity-log.list'];
const UNMARKED: ReadonlySet<string> = new Set(['booked', 'confirmed']);
const OUTCOMES = ['showed', 'no-show'] as const;

export function DidTheyCome({ bookings, classes, onOpen, onOpenClass }: { bookings: readonly ListedBooking[]; classes: readonly ClassShown[]; onOpen: (key: string) => void; onOpenClass: (c: ClassShown) => void }) {
  const { t, format } = useApp();
  const act = useAct();
  const words = useCalendarWords();
  const visitTime = useVisitTime();
  const [now, setNow] = useState(() => Date.now());
  useEffect(() => {
    const id = window.setInterval(() => setNow(Date.now()), 60_000);
    return () => window.clearInterval(id);
  }, []);
  const over = (one: { end: string }) => Date.parse(one.end) <= now;
  const left = bookings.filter((b) => over(b) && UNMARKED.has(b.status) && !b.imported);
  const taught = classes.map((c) => ({ c, count: over(c) ? c.people.filter((p) => UNMARKED.has(p.status)).length : 0 })).filter((one) => one.count > 0);
  const contact = useContacts(left);
  if (left.length + taught.length === 0) return null;
  const items = [...left.map((b) => ({ start: b.start, b })), ...taught.map((one) => ({ start: one.c.start, ...one }))].sort((a, b) => a.start.localeCompare(b.start));
  const mark = (b: ListedBooking, status: string) =>
    act({
      tool: 'calendars.bookings.update',
      input: { id: b.id, status, ...(b.occurrenceDate ? { occurrenceDate: b.occurrenceDate } : {}) },
      done: () => t('calendars.booking.statusChanged'),
      refresh: REFRESH,
    });
  return (
    <IfMay tool="calendars.bookings.update">
      <section className="flex shrink-0 items-center gap-3 border-b border-border px-3 py-2 max-sm:flex-col max-sm:items-stretch max-sm:gap-1" aria-labelledby="came-title" data-testid="did-they-come">
        <h2 id="came-title" className="shrink-0 text-body-medium text-text">
          {t('calendars.came.title')}
        </h2>
        <ul className="flex min-w-0 snap-x items-center gap-4 overflow-x-auto">
          {items.map((item) =>
            'b' in item ? (
              <li key={appointmentKey(item.b)} className="flex shrink-0 snap-start items-center gap-2 max-sm:max-w-full max-sm:flex-wrap" data-testid="came">
                <button type="button" className="flex items-center gap-1.5 text-body text-text hover:underline" onClick={() => onOpen(appointmentKey(item.b))}>
                  <span className="text-text-secondary tabular-nums">{visitTime(item.b.calendarId, item.start)?.both ?? words.shortTime(item.start)}</span>
                  <span className="max-w-36 truncate max-sm:max-w-28">{contact(item.b).name ?? ' '}</span>
                </button>
                <span className="flex gap-1">
                  {OUTCOMES.map((status) => (
                    <Button key={status} size="sm" onClick={() => void mark(item.b, status)} data-testid={`came-${status}`}>
                      {words.status(status)}
                    </Button>
                  ))}
                </span>
              </li>
            ) : (
              <li key={classKey(item.c)} className="flex shrink-0 snap-start items-center gap-1.5 text-body" data-testid="came-class">
                <span className="text-text-secondary tabular-nums">{visitTime(item.c.calendarId, item.start)?.both ?? words.shortTime(item.start)}</span>
                <Button size="sm" onClick={() => onOpenClass(item.c)}>
                  {t('calendars.came.class', { name: item.c.name, count: format.number(item.count) })}
                </Button>
              </li>
            ),
          )}
        </ul>
      </section>
    </IfMay>
  );
}
