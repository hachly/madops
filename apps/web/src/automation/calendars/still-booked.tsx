// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Link, useParams } from '@tanstack/react-router';
import { useMemo } from 'react';
import { useApp } from '../../app-context.tsx';
import { createFormatters } from '../../i18n/format.ts';
import { useVisitTime } from '../../shared/visit-time.ts';
import { useContacts } from './booking-names.ts';
import { appointmentKey } from './occurrence.ts';
import { useRangeBookings } from './range-bookings.ts';

interface StillBookedProps {
  from: string;
  to: string;
  zone: string;
  block?: { userId?: string | null; calendarId?: string | null; resourceId?: string | null; start: string; end: string };
  ownOnly?: boolean;
  links?: boolean;
  'data-testid': string;
}

export function StillBooked({ from, to, zone, block, ownOnly = false, links = true, 'data-testid': testId }: StillBookedProps) {
  const { t, prefs } = useApp();
  const shownZone = block ? zone : prefs.timeZone;
  const format = useMemo(() => createFormatters({ ...prefs, timeZone: shownZone }), [prefs, shownZone]);
  const { subAccountId } = useParams({ strict: false });
  const read = useRangeBookings({
    filter: 'all',
    view: 'day',
    from,
    to,
    timeZone: zone,
    expand: 'occurrences',
    ...(block?.userId ? { userIds: [block.userId] } : {}),
    ...(block?.calendarId ? { calendarIds: [block.calendarId] } : {}),
  });
  const visitTime = useVisitTime(shownZone);
  const booked = (read.data?.bookings ?? []).filter(
    (b) =>
      b.status !== 'cancelled' &&
      (!block || (Date.parse(b.start) < Date.parse(block.end) && Date.parse(block.start) < Date.parse(b.end) && (!block.resourceId || b.resourceIds.includes(block.resourceId)))),
  );
  const contactOf = useContacts(booked);
  if (booked.length === 0 || !subAccountId) return null;
  return (
    <div className="flex flex-col gap-1 rounded-md bg-warning-soft px-3 py-2 text-small text-text" data-testid={testId}>
      <span className="text-small-medium">
        {ownOnly ? t('calendars.block.ownBooked') : t(read.data?.cursor ? 'profile.closed.bookedMore' : 'profile.closed.booked', { count: format.number(booked.length) })}
      </span>
      <div className="flex max-h-38 flex-col gap-1 overflow-y-auto">
        {booked.map((b) => {
          const when = visitTime(b.calendarId, b.start)?.[from === to ? 'both' : 'dated'] ?? (from === to ? format.time(new Date(b.start)) : format.when(new Date(b.start)));
          const line = `${when} · ${contactOf(b).name ?? ''}`;
          return links ? (
            <Link key={appointmentKey(b)} to="/s/$subAccountId/calendars/list" params={{ subAccountId }} search={b.occurrenceDate ? { booking: b.id, date: b.occurrenceDate } : { booking: b.id }} className="shrink-0 truncate hover:underline">
              {line}
            </Link>
          ) : (
            <span key={appointmentKey(b)} className="shrink-0 truncate">
              {line}
            </span>
          );
        })}
      </div>
    </div>
  );
}
