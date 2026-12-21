// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, FieldRow, Input, Notice, Select, SelectContent, SelectGroup, SelectItem, SelectTrigger, SelectValue } from '@mados/ui';
import { useState } from 'react';
import { DateInput } from './date-input.tsx';
import { useApi } from '../../api/api-context.tsx';
import { ToolCallError } from '../../api/tools.ts';
import type { ToolInput } from '../../api/tools.generated.ts';
import { useApp } from '../../app-context.tsx';
import { usePeople } from '../../shared/people.tsx';
import { useToast } from '../../shell/toasts.tsx';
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
  const toast = useToast();
  const { people } = usePeople();
  const team = people.filter((p) => p.status !== 'removed');
  const [title, setTitle] = useState('');
  const [owner, setOwner] = useState(`user:${api.session.userId}`);
  const [date, setDate] = useState(initialDate);
  const [from, setFrom] = useState(startTime);
  const [until, setUntil] = useState(plusHour(startTime));
  const [error, setError] = useState<ToolCallError | null>(null);
  const [busy, setBusy] = useState(false);
  const fieldError = (path: string) => error?.fieldMessage(path) ?? null;

  const save = async () => {
    setBusy(true);
    setError(null);
    const [kind, id = ''] = owner.split(':');
    const input: ToolInput<'calendars.blocks.create'> = {
      ...(title.trim() ? { title: title.trim() } : {}),
      ...(kind === 'calendar' ? { calendarId: id } : { userId: id }),
      local: { date, time: from },
      endLocal: { date, time: until },
      timeZone: zone,
    };
    try {
      const { data, entryId } = await api.change('calendars.blocks.create', input);
      api.cache.invalidate('calendars.blocks.list', 'calendars.slots.list');
      const covered = data.covers.bookings.length + data.covers.hidden;
      toast({
        message: covered ? t('calendars.block.madeOver', { count: covered }) : t('calendars.block.made'),
        ...(entryId ? { actionLabel: t('records.undo'), onAction: () => void api.call('activity-log.undo', { entryId }).then(() => api.cache.invalidate('calendars.blocks.list', 'calendars.slots.list')) } : {}),
      });
      onDone();
    } catch (caught) {
      setError(caught instanceof ToolCallError ? caught : new ToolCallError({ code: 'internal', message: String(caught) }));
    } finally {
      setBusy(false);
    }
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
      <FieldRow label={t('calendars.block.whose')} htmlFor="block-owner" error={fieldError('userId') ?? fieldError('calendarId')}>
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
            <SelectGroup>
              {calendars.map((c) => (
                <SelectItem key={c.id} value={`calendar:${c.id}`}>
                  {t('calendars.block.wholeCalendar', { name: c.name })}
                </SelectItem>
              ))}
            </SelectGroup>
          </SelectContent>
        </Select>
      </FieldRow>
      <div className="grid grid-cols-1 gap-3 sm:grid-cols-3">
        <FieldRow label={t('calendars.booking.date')} htmlFor="block-date">
          <DateInput id="block-date" value={date} onDate={setDate} data-testid="block-date" />
        </FieldRow>
        <FieldRow label={t('calendars.block.from')} htmlFor="block-from" error={fieldError('local')}>
          <Input id="block-from" type="time" step={300} value={from} onChange={(e) => setFrom(e.target.value)} data-testid="block-from" />
        </FieldRow>
        <FieldRow label={t('calendars.block.until')} htmlFor="block-until" error={fieldError('endLocal') ?? fieldError('end')}>
          <Input id="block-until" type="time" step={300} value={until} onChange={(e) => setUntil(e.target.value)} data-testid="block-until" />
        </FieldRow>
      </div>
      <div className="flex justify-end gap-2 pt-1">
        <Button type="button" variant="ghost" onClick={onDone}>
          {t('records.cancel')}
        </Button>
        <Button type="submit" variant="primary" disabled={busy || !/^\d{2}:\d{2}$/.test(from) || !/^\d{2}:\d{2}$/.test(until) || until <= from} data-testid="block-submit">
          {t('calendars.block.save')}
        </Button>
      </div>
    </form>
  );
}
