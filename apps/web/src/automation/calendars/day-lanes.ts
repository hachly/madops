// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { useMemo } from 'react';
import { useApi, useToolQuery } from '../../api/api-context.tsx';
import { useApp } from '../../app-context.tsx';
import { usePeople } from '../../shared/people.tsx';
import type { BlockShown } from './block-sheet.tsx';
import type { ListedBooking } from './booking-names.ts';
import type { ClassShown } from './class-sheet.tsx';
import { datesWithin, openMinutes, type OpeningHours, type OpenMinutes } from './opening-hours.ts';
import type { BusinessHours, CalendarRow } from './types.ts';

export type LaneKind = 'people' | 'resources';

export const NO_ONE = 'none';

export interface Lane {
  id: string;
  name: string;
  person: boolean;
  open: readonly OpenMinutes[] | null;
}

export interface DayLanes {
  kind: LaneKind;
  lanes: readonly Lane[];
  of: (item: { booking?: ListedBooking; block?: BlockShown; busy?: { userId: string }; class?: ClassShown }) => readonly string[];
}

const taking = (calendars: readonly CalendarRow[]) => calendars.filter((c) => c.active).flatMap((c) => c.assignment.userIds.filter((id) => !c.goneUserIds?.includes(id)));

export interface DayLanesInput {
  kind: LaneKind;
  date: string;
  zone: string;
  calendars: readonly CalendarRow[];
  bookings: readonly ListedBooking[];
  classes: readonly ClassShown[];
  blocks: readonly BlockShown[];
  userIds: readonly string[];
  business: OpeningHours;
}

export function useDayLanes(input: DayLanesInput | null): { day: DayLanes | null; loading: boolean; hasResources: boolean } {
  const { t } = useApp();
  const me = useApi().session.userId;
  const { people, loading } = usePeople(input ? 'active' : 'none');
  const resources = useToolQuery('calendars.resources.list', input ? {} : null);
  const schedules = useToolQuery('calendars.schedules.list', input ? {} : null);
  const day = useMemo<DayLanes | null>(() => {
    if (!input) return null;
    const rooms = resources.data?.resources ?? [];
    const kind = rooms.length > 0 ? input.kind : 'people';
    const { date, zone, calendars, bookings, classes, blocks, userIds, business } = input;
    const businessOpen = business.hours ? openMinutes(business.hours, date, zone, business.dates) : null;
    const openOn = (own: BusinessHours | null | undefined): OpenMinutes[] | null => (own ? openMinutes(own, date, zone, business.hours ? datesWithin(own, business.dates) : own.exceptions) : businessOpen);
    const byName = (a: { name: string }, b: { name: string }) => a.name.localeCompare(b.name, undefined, { numeric: true });
    let lanes: Lane[];
    let of: DayLanes['of'];
    if (kind === 'resources') {
      lanes = rooms.map((r) => ({ id: r.id, name: r.name, person: false, open: openOn(r.hours) })).sort(byName);
      const held = (c: ClassShown) => bookings.find((b) => b.calendarId === c.calendarId && b.start === c.start)?.resourceIds ?? calendars.find((x) => x.id === c.calendarId)?.resources?.resourceIds ?? [];
      of = ({ booking, block, class: c }) => (c ? held(c) : booking ? booking.resourceIds : block?.resourceId ? [block.resourceId] : ['']);
    } else {
      const shown = new Set(userIds.length > 0 ? userIds : [...taking(calendars), ...bookings.flatMap((b) => b.userIds), ...classes.flatMap((c) => c.userIds), ...blocks.flatMap((b) => b.userId ?? [])]);
      const hours = new Map((schedules.data?.schedules ?? []).filter((s) => s.ownerKind === 'user').map((s) => [s.ownerId, s.hours]));
      lanes = people.filter((p) => shown.has(p.id)).map((p) => ({ id: p.id, name: p.name, person: true, open: openOn(hours.get(p.id)) })).sort((a, b) => Number(b.id === me) - Number(a.id === me) || byName(a, b));
      const teams = new Map(calendars.map((c) => [c.id, c.assignment.userIds]));
      of = ({ booking, block, busy, class: c }) => (booking ?? c)?.userIds ?? (busy ? [busy.userId] : block?.userId ? [block.userId] : block?.calendarId ? (teams.get(block.calendarId) ?? ['']) : ['']);
    }
    const known = new Set(lanes.map((l) => l.id));
    const laneOf: DayLanes['of'] = (item) => {
      const found = of(item).filter((id) => known.has(id));
      return found.length > 0 || !(item.booking ?? item.class) ? found : [NO_ONE];
    };
    if (bookings.some((booking) => laneOf({ booking }).includes(NO_ONE)) || classes.some((c) => laneOf({ class: c }).includes(NO_ONE))) lanes.push({ id: NO_ONE, name: t(kind === 'resources' ? 'calendars.day.noResource' : 'calendars.day.noOne'), person: false, open: null });
    return lanes.length > 1 ? { kind, lanes, of: laneOf } : null;
  }, [input, people, resources.data, schedules.data, me, t]);
  return { day, loading: input !== null && (loading || schedules.loading || resources.loading), hasResources: (resources.data?.resources.length ?? 0) > 0 };
}

export function laneChange(kind: LaneKind, booking: ListedBooking, from: string, to: string): { userIds: string[] } | { resourceIds: string[] } | null {
  const had = kind === 'people' ? booking.userIds : booking.resourceIds;
  if (from === to || to === NO_ONE || had.includes(to)) return null;
  const next = had.includes(from) ? had.map((id) => (id === from ? to : id)) : [...had, to];
  return kind === 'people' ? { userIds: next } : { resourceIds: next };
}
