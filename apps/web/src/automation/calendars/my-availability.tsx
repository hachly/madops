// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Notice, Skeleton } from '@mados/ui';
import { useState, type ReactNode } from 'react';
import { useApi, useToolQuery } from '../../api/api-context.tsx';
import type { ToolCallError } from '../../api/tools.ts';
import { useApp } from '../../app-context.tsx';
import { ReadError, useSettingsChange } from '../../settings/access.tsx';
import { SettingsCard, SettingsCardBody } from '../../settings/section.tsx';
import { PersonPicker, usePeople } from '../../shared/people.tsx';
import { DateOverrides, WeeklyWindows, ZonePicker, sameHours } from './hours-editor.tsx';
import { REFRESH, officeHours } from './parts.tsx';
import type { BusinessHours } from './types.ts';

export function MyAvailability({ header }: { header: (actions: ReactNode) => ReactNode }) {
  const { t } = useApp();
  const api = useApi();
  const [userId, setUserId] = useState<string>(api.session.userId);
  const picker = (
    <div className="w-full sm:w-56">
      <PersonPicker label={t('calendars.availability.whose')} value={userId} onChange={(id) => setUserId(id ?? api.session.userId)} />
    </div>
  );
  return (
    <>
      {header(picker)}
      <UserHours key={userId} userId={userId} />
    </>
  );
}

function UserHours({ userId }: { userId: string }) {
  const { t, prefs } = useApp();
  const { byId } = usePeople();
  const { change } = useSettingsChange();
  const query = useToolQuery('calendars.schedules.list', { userId });
  const saved = query.data ? (query.data.schedules.find((s) => s.ownerKind === 'user' && s.ownerId === userId)?.hours ?? null) : undefined;
  const [draft, setDraft] = useState<BusinessHours | null>(null);
  const [error, setError] = useState<ToolCallError | null>(null);
  const [busy, setBusy] = useState(false);
  if (query.error) return <ReadError error={query.error} onRetry={() => void query.refresh()} />;
  if (saved === undefined) return <Skeleton className="h-64 w-full" />;
  const hours = draft ?? saved ?? officeHours(prefs.timeZone);
  const name = byId(userId)?.name ?? t('shared.person.someone');
  const dirty = draft !== null && !sameHours(draft, saved);
  const save = async () => {
    setBusy(true);
    setError(null);
    const result = await change({
      tool: 'calendars.schedules.set',
      input: { userId, hours },
      manage: true,
      done: () => t('calendars.settings.narrowed.saved', { name }),
      refresh: [...REFRESH, 'calendars.schedules.list'],
      onError: (e) => {
        setError(e);
        return true;
      },
    });
    setBusy(false);
    if (result.ok) setDraft(null);
  };
  const footer = (
    <>
      {draft !== null ? (
        <Button variant="ghost" onClick={() => setDraft(null)}>
          {t('records.cancel')}
        </Button>
      ) : null}
      <Button variant="primary" disabled={!dirty || busy} onClick={() => void save()} data-testid="my-hours-save">
        {t('calendars.availability.save')}
      </Button>
    </>
  );
  return (
    <div className="flex max-w-200 flex-col gap-8" data-testid="my-availability">
      {saved === null ? <Notice tone="info" title={t('calendars.availability.none', { name })} /> : null}
      {error ? <Notice tone="danger" title={t('settings.refusedTitle')} description={error.message} /> : null}
      <SettingsCard title={t('calendars.availability.weekly')}>
        <SettingsCardBody className="sm:grid-cols-1">
          <div className="flex flex-col gap-1.5">
            <span className="text-body-medium text-text">{t('calendars.hours.zone')}</span>
            <ZonePicker id="my-hours-zone" value={hours.timeZone} onChange={(timeZone) => setDraft({ ...hours, timeZone })} label={t('calendars.hours.zone')} testId="my-hours-zone" />
          </div>
          <WeeklyWindows hours={hours} onChange={setDraft} schedule={name} idPrefix="my-day" />
        </SettingsCardBody>
      </SettingsCard>
      <SettingsCard title={t('calendars.availability.overrides')} footer={footer}>
        <SettingsCardBody className="sm:grid-cols-1">
          <DateOverrides hours={hours} onChange={setDraft} schedule={name} idPrefix="my-date" />
        </SettingsCardBody>
      </SettingsCard>
    </div>
  );
}
