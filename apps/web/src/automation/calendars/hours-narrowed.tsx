// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { addDays } from '@mados/shared/local-time';
import { Button, Notice } from '@mados/ui';
import { useState } from 'react';
import { today } from '../../i18n/format.ts';
import { zoneCity } from '../../shared/zone-picker.tsx';
import { useToolQuery } from '../../api/api-context.tsx';
import { useApp } from '../../app-context.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { useSettingsChange } from '../../settings/access.tsx';
import { usePeople } from '../../shared/people.tsx';
import { WeeklyWindows } from './hours-editor.tsx';
import { REFRESH } from './parts.tsx';
import { WEEKDAYS, type BusinessHours, type Weekday } from './types.ts';

export function hoursInWords(hours: BusinessHours, t: ReturnType<typeof useApp>['t']): string {
  const timesOf = (d: Weekday) => (hours.weekly.find((w) => w.day === d)?.windows ?? []).map((w) => t('calendars.settings.narrowed.times', { opens: w.opens, closes: w.closes })).join(', ');
  const runs: { from: Weekday; to: Weekday; times: string }[] = [];
  for (const d of WEEKDAYS) {
    const times = timesOf(d);
    const last = runs.at(-1);
    if (times === '') continue;
    if (last && last.times === times && WEEKDAYS.indexOf(last.to) === WEEKDAYS.indexOf(d) - 1) last.to = d;
    else runs.push({ from: d, to: d, times });
  }
  if (runs.length === 0) return t('calendars.settings.narrowed.none');
  const day = (d: Weekday) => t(`calendars.day.${d}` as MessageKey);
  return runs.map((r) => t('calendars.settings.narrowed.window', { days: r.from === r.to ? day(r.from) : t('calendars.settings.narrowed.days', { from: day(r.from), to: day(r.to) }), times: r.times })).join('; ');
}

export function HoursNarrowed({ cal }: { cal: { id: string; timeZone: string; hours: BusinessHours | null } }) {
  const { t } = useApp();
  const { byId } = usePeople();
  const from = today(cal.timeZone);
  const slots = useToolQuery('calendars.slots.list', cal.hours === null ? null : { calendarId: cal.id, from, to: addDays(from, 6), timeZone: cal.timeZone });
  const narrowed = slots.data?.narrowedBy ?? null;
  const schedules = useToolQuery('calendars.schedules.list', narrowed !== null && narrowed.userIds.length > 0 ? {} : null);
  if (narrowed === null) return null;
  const hoursOf = (userId: string): BusinessHours | undefined => schedules.data?.schedules.find((s) => s.ownerKind === 'user' && s.ownerId === userId)?.hours;
  return (
    <div className="flex flex-col gap-2" data-testid="hours-narrowed">
      {narrowed.userIds.map((userId) => {
        const hours = hoursOf(userId);
        return hours ? <UserHoursNarrowing key={userId} userId={userId} name={byId(userId)?.name ?? t('shared.person.someone')} hours={hours} /> : null;
      })}
      {narrowed.resourceIds.length > 0 ? <Notice tone="warning" title={t('calendars.settings.narrowed.resources')} /> : null}
    </div>
  );
}

function UserHoursNarrowing({ userId, name, hours }: { userId: string; name: string; hours: BusinessHours }) {
  const { t } = useApp();
  const { change } = useSettingsChange();
  const [editing, setEditing] = useState<BusinessHours | null>(null);
  const save = async (next: BusinessHours) => {
    const result = await change({
      tool: 'calendars.schedules.set',
      input: { userId, hours: next },
      manage: true,
      done: () => t('calendars.settings.narrowed.saved', { name }),
      refresh: [...REFRESH, 'calendars.schedules.list'],
    });
    if (result.ok) setEditing(null);
  };
  return (
    <div className="flex flex-col gap-2">
      <Notice
        tone="warning"
        title={t('calendars.settings.narrowed.title', { name })}
        description={t('calendars.settings.narrowed.description', { name, hours: hoursInWords(hours, t), zone: zoneCity(hours.timeZone) })}
        action={
          editing === null ? (
            <Button variant="secondary" size="sm" onClick={() => setEditing(hours)} data-testid="change-user-hours">
              {t('calendars.settings.narrowed.change', { name })}
            </Button>
          ) : null
        }
      />
      {editing !== null ? (
        <div className="flex flex-col gap-2 border-y border-border py-3" data-testid="user-hours">
          <span className="text-caption text-text-muted">{t('calendars.settings.narrowed.editing', { name, zone: zoneCity(editing.timeZone) })}</span>
          <WeeklyWindows hours={editing} onChange={setEditing} schedule={name} idPrefix={`user-${userId}`} />
          <div className="flex gap-2">
            <Button variant="primary" size="sm" onClick={() => void save(editing)}>
              {t('calendars.settings.narrowed.save', { name })}
            </Button>
            <Button variant="ghost" size="sm" onClick={() => setEditing(null)}>
              {t('records.cancel')}
            </Button>
          </div>
        </div>
      ) : null}
    </div>
  );
}
