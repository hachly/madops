// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { useState, type ReactNode } from 'react';
import { useApp } from '../app-context.tsx';
import { useSettingsChange } from '../settings/access.tsx';
import { CLIENT_READS } from './client-parts.ts';
import { FormDialog } from './parts.tsx';
import { RunningAds, useRunningAds, type RunningAdsRead } from './running-ads.tsx';

type Pausing = { id: string; name: string };

export function usePauseClient(): { pause: (client: Pausing) => void; dialog: ReactNode } {
  const { t } = useApp();
  const { change } = useSettingsChange();
  const [asking, setAsking] = useState<Pausing | null>(null);
  const read = useRunningAds(asking !== null, asking ? { subAccountId: asking.id } : {});
  const ads: RunningAdsRead = read.hidden && read.list.length === 0 ? { ...read, beyond: true, pause: false, answer: { runningAds: 'keep' } } : read;
  return {
    pause: setAsking,
    dialog: asking ? (
      <FormDialog
        open
        title={t('agency.client.pauseTitle', { name: asking.name })}
        description={t('agency.client.pauseDescription')}
        submit={t('agency.client.pause')}
        disabled={ads.loading}
        onSubmit={async () => {
          const result = await change({ tool: 'clients.pause', input: { id: asking.id, ...ads.answer }, done: () => t('agency.client.pausedDone'), refresh: CLIENT_READS, manage: false, onError: () => true });
          if (result.ok) return null;
          ads.refresh();
          return result.error;
        }}
        onClose={() => setAsking(null)}
        testId="client-pause-ask"
      >
        {() => <RunningAds ads={ads} />}
      </FormDialog>
    ) : null,
  };
}
