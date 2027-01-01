// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Dialog, DialogContent, Notice } from '@mados/ui';
import { useState, type ReactNode } from 'react';
import { useApi } from '../../api/api-context.tsx';
import { errorOf, type ToolCallError } from '../../api/tools.ts';
import { useApp } from '../../app-context.tsx';
import { useSettingsChange } from '../../settings/access.tsx';
import { useToast } from '../../shell/toasts.tsx';
import { WeeklyWindows } from './hours-editor.tsx';
import { usualWeek, useOpeningHours, type OpeningHours } from './opening-hours.ts';
import type { BusinessHours } from './types.ts';

export const HOURS_READS = ['settings.business-hours.get', 'custom-values.list', 'settings.get', 'calendars.slots.list'] as const;

type Then = (hours: BusinessHours) => void;

interface OfficeHours extends OpeningHours {
  take: (then: Then) => void;
  question: ReactNode;
}

const weekOf = (hours: BusinessHours): BusinessHours => ({ timeZone: hours.timeZone, weekly: hours.weekly, exceptions: [] });

export function useOfficeHours(): OfficeHours {
  const api = useApi();
  const toast = useToast();
  const opening = useOpeningHours();
  const [asking, setAsking] = useState<{ then: Then; hidden: boolean } | null>(null);
  const take = (then: Then) => {
    const given = (hours: BusinessHours | null) => (hours ? then(weekOf(hours)) : setAsking({ then, hidden: false }));
    if (opening.hours !== undefined) given(opening.hours);
    else {
      void api.call('settings.business-hours.get', {}).then(
        (read) => given(read.hours),
        (caught) => {
          const error = errorOf(caught);
          if (error.code === 'forbidden') setAsking({ then, hidden: true });
          else toast({ message: error.message, tone: 'danger' });
        },
      );
    }
  };
  return { ...opening, take, question: asking ? <WhenOpen {...asking} onClose={() => setAsking(null)} /> : null };
}

function WhenOpen({ then, hidden, onClose }: { then: Then; hidden: boolean; onClose: () => void }) {
  const { t, prefs } = useApp();
  const { change } = useSettingsChange();
  const [draft, setDraft] = useState(() => usualWeek(prefs.timeZone));
  const [error, setError] = useState<ToolCallError | null>(null);
  const [busy, setBusy] = useState(false);
  const finish = (hours: BusinessHours) => {
    onClose();
    then(weekOf(hours));
  };
  const save = async () => {
    if (hidden) return finish(draft);
    setBusy(true);
    setError(null);
    const result = await change({
      tool: 'settings.business-hours.set',
      input: { hours: { weekly: draft.weekly, exceptions: [] } },
      done: () => t('profile.hours.saved'),
      refresh: HOURS_READS,
      manage: false,
      onError: (e) => {
        if (e.code !== 'forbidden') setError(e);
        return true;
      },
    });
    setBusy(false);
    if (result.ok) finish(result.value.hours ?? draft);
    else if (result.error.code === 'forbidden') finish(draft);
  };
  return (
    <Dialog open onOpenChange={(open) => (open ? null : onClose())}>
      <DialogContent title={t('calendars.whenOpen.title')} description={hidden ? undefined : t('calendars.whenOpen.once')} closeLabel={t('shell.close')} className="sm:max-w-160" data-testid="when-open">
        <div className="flex flex-col gap-4">
          {error ? <Notice tone="danger" title={t('settings.refusedTitle')} description={error.message} /> : null}
          <WeeklyWindows hours={draft} onChange={setDraft} schedule={t('profile.hours.title')} idPrefix="when-open" />
          <div className="flex justify-end gap-2">
            <Button variant="ghost" onClick={onClose}>
              {t('records.cancel')}
            </Button>
            <Button variant="primary" disabled={busy || draft.weekly.length === 0} onClick={() => void save()} data-testid="when-open-save">
              {t('calendars.whenOpen.save')}
            </Button>
          </div>
        </div>
      </DialogContent>
    </Dialog>
  );
}
