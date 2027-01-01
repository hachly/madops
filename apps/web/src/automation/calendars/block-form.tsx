// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, FieldRow, Input, Notice, Select, SelectContent, SelectGroup, SelectItem, SelectTrigger, SelectValue } from '@mados/ui';
import { useState } from 'react';
import { DateInput, ZoneNote } from '../../shared/date-input.tsx';
import { useApi, useToolQuery } from '../../api/api-context.tsx';
import type { ToolCallError } from '../../api/tools.ts';
import type { ToolInput } from '../../api/tools.generated.ts';
import { useApp } from '../../app-context.tsx';
import { fromZonedInput } from '../../i18n/format.ts';
import { useAct } from '../../shared/act.tsx';
import { usePeople } from '../../shared/people.tsx';
import { useVisitTime } from '../../shared/visit-time.ts';
import { StillBooked } from './still-booked.tsx';
import type { CalendarRow } from './types.ts';

export interface BlockFormProps {
  calendars: readonly CalendarRow[];
  date: string;
  startTime: string;
  zone: string;
  onDone: () => void;
}

const plusHour = (time: string) => {
  const [h = 0, m = 0] = time.split(':').map(Number);
  const next = Math.min(23 * 60 + 59, h * 60 + m + 60);
  return `${String(Math.floor(next / 60)).padStart(2, '0')}:${String(next % 60).padStart(2, '0')}`;
};

export function BlockForm({ calendars, date: initialDate, startTime, zone, onDone }: BlockFormProps) {
  const { t } = useApp();
  const api = useApi();
  const act = useAct();
  const { people } = usePeople();
  const today = useToolQuery('calendars.blocks.list', { from: initialDate, to: initialDate, userIds: [api.session.userId] });
  const ownOnly = today.data?.ownOnly ?? false;
  const team = people.filter((p) => p.status !== 'removed' && (!ownOnly || p.id === api.session.userId));
  const resources = useToolQuery('calendars.resources.list', ownOnly ? null : {}).data?.resources ?? [];
  const [title, setTitle] = useState('');
  const [owner, setOwner] = useState(`user:${api.session.userId}`);
  const [date, setDate] = useState(initialDate);
  const [endDate, setEndDate] = useState(initialDate);
  const [from, setFrom] = useState(startTime);
  const [until, setUntil] = useState(plusHour(startTime));
  const [error, setError] = useState<ToolCallError | null>(null);
  const [busy, setBusy] = useState(false);
  const schedules = useToolQuery('calendars.schedules.list', {}).data?.schedules ?? [];
  const visitTime = useVisitTime(zone);
  const [kind, ownerId = ''] = owner.split(':');
  const zones = [
    ...calendars.filter((c) => (kind === 'calendar' ? c.id === ownerId : kind === 'user' && c.assignment.userIds.includes(ownerId))).map((c) => c.timeZone),
    ...resources.filter((r) => r.id === ownerId).map((r) => r.timeZone),
    ...schedules.filter((s) => s.ownerId === ownerId).map((s) => s.hours.timeZone),
  ];
  const [starts, stops] = [fromZonedInput(`${date}T${from}`, zone), fromZonedInput(`${endDate}T${until}`, zone)];
  const two = starts && stops && starts < stops ? zones.map((z) => visitTime({ zone: z }, starts, stops)).find(Boolean) : null;
  const whose = kind === 'calendar' ? { calendarId: ownerId } : kind === 'resource' ? { resourceId: ownerId } : { userId: ownerId };
  const fieldError = (path: string) => error?.fieldMessage(path) ?? null;

  const save = async () => {
    setBusy(true);
    setError(null);
    const input: ToolInput<'calendars.blocks.create'> = {
      ...(title.trim() ? { title: title.trim() } : {}),
      ...whose,
      local: { date, time: from },
      endLocal: { date: endDate, time: until },
      timeZone: zone,
    };
    const made = await act({
      tool: 'calendars.blocks.create',
      input,
      done: ({ covers }) => {
        const covered = covers.bookings.length + covers.hidden;
        return covered ? t('calendars.block.madeOver', { count: covered }) : t('calendars.block.made');
      },
      refresh: ['calendars.blocks.list', 'calendars.slots.list'],
      onError: (refused) => (setError(refused), true),
    });
    setBusy(false);
    if (made) onDone();
  };

  return (
    <form
      className="flex flex-col gap-4"
      onSubmit={(event) => {
        event.preventDefault();
        void save();
      }}
      data-testid="block-form"
    >
      {error && !error.body.fields?.length ? <Notice tone="danger" title={t('calendars.booking.refused')} description={error.message} /> : null}
      <FieldRow label={t('calendars.block.title')} htmlFor="block-title" error={fieldError('title')}>
        <Input id="block-title" value={title} onChange={(e) => setTitle(e.target.value)} placeholder={t('calendars.block.name')} data-testid="block-title" />
      </FieldRow>
      <FieldRow label={t('calendars.block.whose')} htmlFor="block-owner" error={fieldError('userId') ?? fieldError('calendarId') ?? fieldError('resourceId')}>
        <Select value={owner} onValueChange={setOwner}>
          <SelectTrigger id="block-owner" data-testid="block-owner">
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            <SelectGroup>
              {team.map((p) => (
                <SelectItem key={p.id} value={`user:${p.id}`}>
                  {p.name}
                </SelectItem>
              ))}
            </SelectGroup>
            {resources.length ? (
              <SelectGroup>
                {resources.map((r) => (
                  <SelectItem key={r.id} value={`resource:${r.id}`}>
                    {r.name}
                  </SelectItem>
                ))}
              </SelectGroup>
            ) : null}
            {ownOnly ? null : (
              <SelectGroup>
                {calendars.map((c) => (
                  <SelectItem key={c.id} value={`calendar:${c.id}`}>
                    {t('calendars.block.wholeCalendar', { name: c.name })}
                  </SelectItem>
                ))}
              </SelectGroup>
            )}
          </SelectContent>
        </Select>
      </FieldRow>
      <div className="grid grid-cols-2 gap-3">
        <FieldRow label={t('calendars.block.starts')} htmlFor="block-date">
          <DateInput
            id="block-date"
            value={date}
            onDate={(next) => {
              if (endDate === date || endDate < next) setEndDate(next);
              setDate(next);
            }}
            data-testid="block-date"
          />
          {two ? null : <ZoneNote zone={zone} className="block pt-1" />}
        </FieldRow>
        <FieldRow label={t('calendars.block.from')} htmlFor="block-from" error={fieldError('local')}>
          <Input id="block-from" type="time" step={300} value={from} onChange={(e) => setFrom(e.target.value)} data-testid="block-from" />
        </FieldRow>
        <FieldRow label={t('calendars.block.ends')} htmlFor="block-end-date">
          <DateInput id="block-end-date" value={endDate} onDate={setEndDate} data-testid="block-end-date" />
        </FieldRow>
        <FieldRow label={t('calendars.block.until')} htmlFor="block-until" error={fieldError('endLocal') ?? fieldError('end')}>
          <Input id="block-until" type="time" step={300} value={until} onChange={(e) => setUntil(e.target.value)} data-testid="block-until" />
        </FieldRow>
      </div>
      {two ? <p className="text-body text-text" data-testid="block-hours">{two.both}</p> : null}
      {starts && stops && starts < stops ? <StillBooked from={date} to={endDate} zone={zone} block={{ ...whose, start: starts, end: stops }} links={false} data-testid="block-booked" /> : null}
      <div className="flex justify-end gap-2 pt-1">
        <Button type="button" variant="ghost" onClick={onDone}>
          {t('records.cancel')}
        </Button>
        <Button type="submit" variant="primary" disabled={busy || date === '' || endDate === '' || !/^\d{2}:\d{2}$/.test(from) || !/^\d{2}:\d{2}$/.test(until) || `${endDate} ${until}` <= `${date} ${from}`} data-testid="block-submit">
          {t('calendars.block.save')}
        </Button>
      </div>
    </form>
  );
}
