// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, FieldRow, Skeleton } from '@mados/ui';
import { useToolQuery } from '../../api/api-context.tsx';
import { useApp } from '../../app-context.tsx';
import { ReadNotice } from '../../settings/access.tsx';
import { DateInput } from './date-input.tsx';
import type { Slot } from './types.ts';

export { today } from './initial-range.ts';

export function SlotPicker({ calendarId, date, onDate, value, onPick }: { calendarId: string | null; date: string; onDate: (d: string) => void; value: Slot | null; onPick: (s: Slot) => void }) {
  const { t, prefs, format } = useApp();
  const slots = useToolQuery('calendars.slots.list', calendarId ? { calendarId, from: date, to: date, timeZone: prefs.timeZone } : null);
  const list = slots.data?.slots ?? [];
  return (
    <div className="flex flex-col gap-2">
      <FieldRow label={t('calendars.booking.date')} htmlFor="slot-date">
        <DateInput id="slot-date" value={date} onDate={onDate} />
      </FieldRow>
      {slots.error ? <ReadNotice title={t('calendars.slots.error')} error={slots.error} /> : null}
      {slots.loading && calendarId ? <Skeleton className="h-16 w-full" /> : null}
      {slots.data && list.length === 0 ? <p className="text-body text-text-muted">{t('calendars.slots.none')}</p> : null}
      {list.length > 0 ? (
        <div className="grid grid-cols-4 gap-2" role="listbox" aria-label={t('calendars.slots.label')} data-testid="slot-list">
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
              {format.time(new Date(slot.start))}
            </Button>
          ))}
        </div>
      ) : null}
    </div>
  );
}
