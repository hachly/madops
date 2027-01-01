// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { readableZone } from '@mados/shared/local-time';
import { Button, cn, FieldRow, Skeleton } from '@mados/ui';
import { useToolQuery } from '../../api/api-context.tsx';
import type { ToolInput } from '../../api/tools.generated.ts';
import { useApp } from '../../app-context.tsx';
import { clockOptions, today } from '../../i18n/format.ts';
import { ReadNotice } from '../../settings/access.tsx';
import { DateInput, saneDate, useSettledDate, ZoneNote } from '../../shared/date-input.tsx';
import { useVisitTime } from '../../shared/visit-time.ts';
import { addDays } from './calendar-layout.ts';
import type { Slot } from './types.ts';

const DAYS_AHEAD = 60;

export function NextFree({ ask, after, onPick }: { ask: Omit<ToolInput<'calendars.slots.list'>, 'from' | 'to'>; after: string; onPick: (slot: Slot) => void }) {
  const { t, prefs } = useApp();
  const zone = ask.timeZone ?? prefs.timeZone;
  const now = today(zone);
  const visitTime = useVisitTime(zone);
  const from = after < now ? now : addDays(after, 1);
  const found = useToolQuery('calendars.slots.list', { ...ask, from, to: addDays(from, DAYS_AHEAD) });
  const next = found.data?.slots[0];
  if (found.loading) return <Skeleton className="h-8 w-48" />;
  if (!next) return null;
  const when = visitTime(ask.calendarId, next.start)?.day ?? new Intl.DateTimeFormat(prefs.dateLocale, { timeZone: readableZone(zone), weekday: 'short', day: 'numeric', month: 'short', ...clockOptions(prefs.hourCycle) }).format(new Date(next.start));
  return (
    <Button type="button" className="h-auto min-h-control self-start whitespace-normal py-1 text-start" onClick={() => onPick(next)} data-testid="next-free">
      {t('calendars.slots.nextFree', { when })}
    </Button>
  );
}

export function SlotPicker({ calendarId, booking, date, onDate, value, onPick }: { calendarId: string | null; booking?: { bookingId: string; occurrenceDate?: string }; date: string; onDate: (d: string) => void; value: Slot | null; onPick: (s: Slot) => void }) {
  const { t, prefs, format } = useApp();
  const day = useSettledDate(date);
  const slots = useToolQuery('calendars.slots.list', calendarId && day ? { calendarId, ...booking, from: day, to: day, timeZone: prefs.timeZone } : null);
  const list = slots.data?.slots ?? [];
  const visitTime = useVisitTime();
  return (
    <div className="flex flex-col gap-2">
      <FieldRow label={t('calendars.booking.date')} htmlFor="slot-date">
        <DateInput id="slot-date" value={date} onDate={onDate} />
        <ZoneNote zone={prefs.timeZone} className="block pt-1" />
      </FieldRow>
      {slots.error ? <ReadNotice title={t('calendars.slots.error')} error={slots.error} /> : null}
      {(slots.loading || (saneDate(date) && !day)) && calendarId ? <Skeleton className="h-16 w-full" /> : null}
      {slots.data && list.length === 0 ? (
        <>
          <p className="text-body text-text-muted">{t('calendars.slots.none')}</p>
          {calendarId && day ? (
            <NextFree
              ask={{ calendarId, ...booking, timeZone: prefs.timeZone }}
              after={day}
              onPick={(slot) => {
                onDate(slot.local.date);
                onPick(slot);
              }}
            />
          ) : null}
        </>
      ) : null}
      {list.length > 0 ? (
        <div className={cn('grid gap-2', list.some((slot) => visitTime(calendarId, slot.start)) ? 'grid-cols-1 sm:grid-cols-2' : 'grid-cols-4')} role="listbox" aria-label={t('calendars.slots.label')} data-testid="slot-list">
          {list.map((slot) => (
            <Button
              key={slot.start}
              size="sm"
              role="option"
              aria-selected={value?.start === slot.start}
              variant={value?.start === slot.start ? 'primary' : 'secondary'}
              onClick={() => onPick(slot)}
              data-testid="slot"
            >
              {visitTime(calendarId, slot.start)?.chosen ?? format.time(new Date(slot.start))}
            </Button>
          ))}
        </div>
      ) : null}
    </div>
  );
}
