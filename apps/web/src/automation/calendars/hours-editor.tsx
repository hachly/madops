// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Checkbox, Icon, Input, Label } from '@mados/ui';
import { addDays } from '@mados/shared/local-time';
import { Plus, Trash2 } from 'lucide-react';
import { today } from '../../i18n/format.ts';
import { useApp } from '../../app-context.tsx';
import { weekdayOf } from './calendar-layout.ts';
import type { MessageKey } from '../../i18n/translator.ts';
import { OpenTimes } from '../../shared/open-times.tsx';
import { useOpeningHours, windowsFor } from './opening-hours.ts';
import { WEEKDAYS, type BusinessHours, type OpenWindow, type Weekday } from './types.ts';

export { ZonePicker } from '../../shared/zone-picker.tsx';

function nextWindow(last: OpenWindow): OpenWindow {
  const [h = 0, m = 0] = last.closes.split(':').map(Number);
  const start = Math.min(h * 60 + m + 60, 23 * 60);
  const end = Math.min(start + 120, 23 * 60 + 59);
  const hhmm = (minutes: number) => `${String(Math.floor(minutes / 60)).padStart(2, '0')}:${String(minutes % 60).padStart(2, '0')}`;
  return { opens: hhmm(start), closes: hhmm(end) };
}

function Windows({ windows, onChange, label, idPrefix }: { windows: readonly OpenWindow[]; onChange: (next: OpenWindow[]) => void; label: string; idPrefix: string }) {
  const { t } = useApp();
  const set = (i: number, w: OpenWindow) => onChange(windows.map((x, j) => (j === i ? w : x)));
  const last = windows.at(-1);
  return (
    <div className="flex flex-col gap-1">
      {windows.map((w, i) => (
        <div key={i} className="flex flex-wrap items-center gap-2" data-testid={`${idPrefix}-window-${i}`}>
          <OpenTimes value={w} onChange={(next) => set(i, next)} opens={t('calendars.hours.opens', { label, n: i + 1 })} closes={t('calendars.hours.closes', { label, n: i + 1 })} />
          {windows.length > 1 ? (
            <Button size="icon-sm" variant="ghost" aria-label={t('calendars.hours.removeWindow', { label, n: i + 1 })} onClick={() => onChange(windows.filter((_, j) => j !== i))}>
              <Icon icon={Trash2} size="sm" />
            </Button>
          ) : null}
          {i === windows.length - 1 ? (
            <Button
              size="icon-sm"
              variant="ghost"
              aria-label={t('calendars.hours.addWindow', { label })}
              onClick={() => (last ? onChange([...windows, nextWindow(last)]) : undefined)}
              data-testid={`${idPrefix}-add-window`}
            >
              <Icon icon={Plus} size="sm" />
            </Button>
          ) : null}
        </div>
      ))}
    </div>
  );
}

type HoursProps = { hours: BusinessHours; onChange: (next: BusinessHours) => void; idPrefix: string; schedule: string };

export function WeeklyWindows({ hours, onChange, idPrefix, schedule }: HoursProps) {
  const { t } = useApp();
  const business = useOpeningHours();
  const windowsOf = (d: Weekday) => hours.weekly.find((w) => w.day === d)?.windows ?? [];
  const setDay = (d: Weekday, windows: OpenWindow[]) =>
    onChange({ ...hours, weekly: WEEKDAYS.flatMap((x) => (x === d ? (windows.length > 0 ? [{ day: d, windows }] : []) : hours.weekly.filter((w) => w.day === x))) });
  return (
    <div className="flex flex-col divide-y divide-border" role="group" aria-label={t('calendars.hours.forSchedule', { label: t('calendars.settings.weeklyHours'), schedule })}>
      {WEEKDAYS.map((d) => {
        const windows = windowsOf(d);
        const name = t(`calendars.day.${d}` as MessageKey);
        const label = t('calendars.hours.forSchedule', { label: name, schedule });
        return (
          <div key={d} className="flex min-h-row flex-wrap items-start gap-x-4 gap-y-1 py-2" data-testid={`hours-${d}`}>
            <div className="flex h-control w-36 items-center gap-2">
              <Checkbox id={`${idPrefix}-${d}`} aria-label={label} checked={windows.length > 0} onCheckedChange={(on) => setDay(d, on === true ? windowsFor(d, hours, business.hours) : [])} />
              <Label htmlFor={`${idPrefix}-${d}`}>{name}</Label>
            </div>
            {windows.length > 0 ? (
              <Windows windows={windows} onChange={(next) => setDay(d, next)} label={label} idPrefix={`${idPrefix}-${d}`} />
            ) : (
              <span className="flex h-control items-center text-body text-text-muted">{t('calendars.settings.closed')}</span>
            )}
          </div>
        );
      })}
    </div>
  );
}

export function DateOverrides({ hours, onChange, idPrefix, schedule }: HoursProps) {
  const { t, format } = useApp();
  const business = useOpeningHours();
  const forSchedule = (label: string) => t('calendars.hours.forSchedule', { label, schedule });
  const set = (i: number, next: BusinessHours['exceptions'][number]) => onChange({ ...hours, exceptions: hours.exceptions.map((x, j) => (j === i ? next : x)) });
  const remove = (i: number) => onChange({ ...hours, exceptions: hours.exceptions.filter((_, j) => j !== i) });
  const add = () => {
    const taken = new Set(hours.exceptions.map((x) => x.date));
    let day = today(hours.timeZone);
    while (taken.has(day)) day = addDays(day, 1);
    onChange({ ...hours, exceptions: [...hours.exceptions, { date: day, windows: [] }] });
  };
  return (
    <div className="flex flex-col gap-2" data-testid={`${idPrefix}-overrides`}>
      <div className="flex flex-col divide-y divide-border">
        {hours.exceptions.map((x, i) => {
          const label = x.date ? format.calendarDate(new Date(`${x.date}T12:00:00Z`)) : t('calendars.hours.date');
          return (
            <div key={i} className="flex flex-wrap items-start gap-x-4 gap-y-1 py-2" data-testid={`${idPrefix}-override-${i}`}>
              <Input type="date" className="w-44" aria-label={forSchedule(t('calendars.hours.overrideDate', { n: i + 1 }))} value={x.date} onChange={(e) => set(i, { ...x, date: e.target.value })} />
              <div className="flex h-control items-center gap-2">
                <Checkbox id={`${idPrefix}-${i}-open`} aria-label={forSchedule(t('calendars.hours.openDate', { date: label }))} checked={x.windows.length > 0} onCheckedChange={(on) => set(i, { ...x, windows: on === true ? windowsFor(WEEKDAYS[weekdayOf(x.date)] ?? 'mon', hours, business.hours) : [] })} />
                <Label htmlFor={`${idPrefix}-${i}-open`}>{t('calendars.hours.openThatDay')}</Label>
              </div>
              {x.windows.length > 0 ? <Windows windows={x.windows} onChange={(windows) => set(i, { ...x, windows })} label={forSchedule(label)} idPrefix={`${idPrefix}-${i}`} /> : <span className="flex h-control items-center text-body text-text-muted">{t('calendars.hours.closedAllDay')}</span>}
              <Button size="icon-sm" variant="ghost" className="ms-auto" aria-label={forSchedule(t('calendars.hours.removeOverride', { date: label }))} onClick={() => remove(i)}>
                <Icon icon={Trash2} size="sm" />
              </Button>
            </div>
          );
        })}
      </div>
      <Button size="sm" variant="ghost" className="self-start" onClick={add} aria-label={forSchedule(t('calendars.hours.addOverride'))} data-testid={`${idPrefix}-add-override`}>
        <Icon icon={Plus} size="sm" />
        {t('calendars.hours.addOverride')}
      </Button>
    </div>
  );
}

export function sameHours(a: BusinessHours | null, b: BusinessHours | null): boolean {
  return JSON.stringify(a) === JSON.stringify(b);
}
