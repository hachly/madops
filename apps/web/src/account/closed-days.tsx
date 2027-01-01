// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Checkbox, Icon, Input, Label, Notice } from '@mados/ui';
import { Plus, Trash2 } from 'lucide-react';
import { useMemo, useState } from 'react';
import type { ToolCallError } from '../api/tools.ts';
import { useApp } from '../app-context.tsx';
import { addDays, dateAt } from '../automation/calendars/calendar-layout.ts';
import { DateInput } from '../shared/date-input.tsx';
import { today } from '../i18n/format.ts';
import { HOURS_READS, useOfficeHours } from '../automation/calendars/office-hours.tsx';
import { StillBooked } from '../automation/calendars/still-booked.tsx';
import type { BusinessHours } from '../automation/calendars/types.ts';
import { useSettingsAccess, useSettingsChange } from '../settings/access.tsx';
import { SettingsCard } from '../settings/section.tsx';

type ClosedDay = BusinessHours['exceptions'][number];

function comingUp(day: ClosedDay, now: string): { from: string; to: string } | null {
  const last = day.until ?? day.date;
  const years = Number(last.slice(0, 4)) - Number(day.date.slice(0, 4));
  const inYear = (year: number) => ({ from: `${year}${day.date.slice(4)}`, to: `${year + years}${last.slice(4)}` });
  const year = Number(now.slice(0, 4));
  const times = day.yearly ? [year - years, year, year + 1].map(inYear) : [{ from: day.date, to: last }];
  return times.find((x) => x.to >= now) ?? null;
}

export function ClosedDays() {
  const { t, prefs, format } = useApp();
  const { change } = useSettingsChange();
  const { refused } = useSettingsAccess();
  const business = useOfficeHours();
  const [adding, setAdding] = useState(false);
  const [due, setDue] = useState<{ date: string; orders: number }[]>([]);
  const hours = business.hours ?? null;
  const now = today(hours?.timeZone ?? prefs.timeZone);
  const rows = useMemo(
    () =>
      (hours?.exceptions ?? [])
        .flatMap((day) => {
          const next = comingUp(day, now);
          return next ? [{ day, next }] : [];
        })
        .sort((a, b) => a.next.from.localeCompare(b.next.from)),
    [hours, now],
  );
  const save = (exceptions: ClosedDay[], done: string, onError?: (error: ToolCallError) => boolean) =>
    change({ tool: 'settings.business-hours.set', input: { hours: { weekly: hours?.weekly ?? [], exceptions } }, done: () => done, refresh: HOURS_READS, ...(onError ? { onError } : {}) });
  if (business.hours === undefined) return null;
  return (
    <SettingsCard
      title={t('profile.closed.title')}
      data-testid="closed-days"
      aside={
        adding ? null : (
          <Button variant="secondary" size="sm" disabled={refused !== null} onClick={() => business.take(() => setAdding(true))} data-testid="closed-days-add">
            <Icon icon={Plus} size="sm" />
            {t('profile.closed.add')}
          </Button>
        )
      }
    >
      {business.question}
      {adding ? <NewClosedDay from={now} onClose={() => setAdding(false)} onAdd={(day, onError) => save([...(hours?.exceptions ?? []), day], t('profile.closed.added'), onError).then((r) => (setDue(r.ok ? (r.value.ordersDue ?? []) : []), r.ok))} /> : null}
      {due.length > 0 ? (
        <div className="py-2">
          <Notice
            tone="warning"
            title={t('profile.closed.ordersDue')}
            description={due.map((d) => `${format.calendarDate(dateAt(d.date))}: ${format.number(d.orders)}`).join(' · ')}
            data-testid="closed-days-orders"
          />
        </div>
      ) : null}
      {rows.length > 0 ? (
        <ul className="flex flex-col divide-y divide-border">
          {rows.map(({ day, next }) => (
            <ClosedDayRow
              key={`${day.date} ${day.until ?? ''}`}
              day={day}
              next={next}
              zone={hours?.timeZone ?? prefs.timeZone}
              locked={refused !== null}
              onRemove={() => void save((hours?.exceptions ?? []).filter((x) => x !== day), t('profile.closed.removed'))}
            />
          ))}
        </ul>
      ) : adding ? null : (
        <p className="py-5 text-body text-text-muted">{t('profile.closed.none')}</p>
      )}
    </SettingsCard>
  );
}

function useDayWords() {
  const { t, prefs } = useApp();
  return (day: ClosedDay, next: { from: string; to: string }) => {
    const format = new Intl.DateTimeFormat(prefs.dateLocale, { timeZone: 'UTC', weekday: 'short', month: 'short', day: 'numeric', year: 'numeric' });
    const dates = next.from === next.to ? format.format(dateAt(next.from)) : format.formatRange(dateAt(next.from), dateAt(next.to));
    return day.yearly ? t('profile.closed.everyYear', { dates }) : dates;
  };
}

function ClosedDayRow({ day, next, zone, locked, onRemove }: { day: ClosedDay; next: { from: string; to: string }; zone: string; locked: boolean; onRemove: () => void }) {
  const { t } = useApp();
  const words = useDayWords()(day, next);
  const name = day.name || t(day.windows.length > 0 ? 'profile.closed.shorter' : 'profile.closed.day');
  return (
    <li className="flex flex-col gap-2 py-3" data-testid="closed-day">
      <div className="flex items-center gap-3">
        <span className="flex min-w-0 flex-1 flex-col">
          <span className="truncate text-body-medium text-text">{name}</span>
          <span className="text-small text-text-muted tabular-nums">
            {[words, ...day.windows.map((w) => `${w.opens}–${w.closes}`)].join(' · ')}
          </span>
        </span>
        <Button size="icon-sm" variant="ghost" disabled={locked} aria-label={t('profile.closed.remove', { name })} onClick={onRemove} data-testid="closed-day-remove">
          <Icon icon={Trash2} size="sm" />
        </Button>
      </div>
      {day.windows.length === 0 ? <StillBooked from={next.from} to={next.to} zone={zone} data-testid="closed-day-booked" /> : null}
    </li>
  );
}

function NewClosedDay({ from, onClose, onAdd }: { from: string; onClose: () => void; onAdd: (day: ClosedDay, onError: (error: ToolCallError) => boolean) => Promise<boolean> }) {
  const { t } = useApp();
  const [name, setName] = useState('');
  const [date, setDate] = useState(addDays(from, 1));
  const [until, setUntil] = useState('');
  const [yearly, setYearly] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const add = async () => {
    setBusy(true);
    setError(null);
    const ok = await onAdd(
      { date, windows: [], ...(until && until !== date ? { until } : {}), ...(yearly ? { yearly } : {}), ...(name.trim() ? { name: name.trim() } : {}) },
      (refused) => {
        setError(refused.message);
        return true;
      },
    );
    setBusy(false);
    if (ok) onClose();
  };
  return (
    <form
      className="flex flex-col gap-4 border-b border-border py-5"
      onSubmit={(e) => {
        e.preventDefault();
        void add();
      }}
      data-testid="closed-day-form"
    >
      {error ? <Notice tone="danger" title={t('settings.refusedTitle')} description={error} /> : null}
      <div className="grid gap-4 sm:grid-cols-2">
        <div className="flex flex-col gap-1.5 sm:col-span-2">
          <Label htmlFor="closed-name">{t('profile.closed.name')}</Label>
          <Input id="closed-name" autoFocus maxLength={100} placeholder={t('profile.closed.nameExample')} value={name} onChange={(e) => setName(e.target.value)} />
        </div>
        <div className="flex flex-col gap-1.5">
          <Label htmlFor="closed-from">{t('profile.closed.first')}</Label>
          <DateInput id="closed-from" value={date} onDate={setDate} />
        </div>
        <div className="flex flex-col gap-1.5">
          <Label htmlFor="closed-to">{t('profile.closed.last')}</Label>
          <DateInput id="closed-to" min={date} value={until || date} onDate={setUntil} />
        </div>
      </div>
      <div className="flex items-center gap-2">
        <Checkbox id="closed-yearly" checked={yearly} onCheckedChange={(on) => setYearly(on === true)} />
        <Label htmlFor="closed-yearly">{t('profile.closed.yearly')}</Label>
      </div>
      <div className="flex justify-end gap-2">
        <Button variant="ghost" type="button" onClick={onClose}>
          {t('records.cancel')}
        </Button>
        <Button variant="primary" type="submit" disabled={busy || !date} data-testid="closed-day-save">
          {t('profile.closed.save')}
        </Button>
      </div>
    </form>
  );
}
