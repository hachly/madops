// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Icon, Skeleton } from '@mados/ui';
import { ShieldCheck, ShieldOff } from 'lucide-react';
import { useState } from 'react';
import { useToolQuery } from '../../api/api-context.tsx';
import { useApp } from '../../app-context.tsx';
import { ReadOnlyNotice, useSettingsChange } from '../../settings/access.tsx';
import { RadioCard } from '../parts.tsx';
import { SectionTitle } from './common.tsx';


export function SpamReviews() {
  const { t } = useApp();
  const settings = useToolQuery('reputation.settings.get', {});
  return (
    <div className="flex flex-col gap-6" data-testid="reputation-spam">
      <SectionTitle title={t('reputation.settings.section.spam')} />
      <ReadOnlyNotice />
      {settings.data ? <SpamForm key={String(settings.data.spamCheck)} on={settings.data.spamCheck} /> : <Skeleton className="h-40 w-full rounded-lg" />}
    </div>
  );
}

function SpamForm({ on: saved }: { on: boolean }) {
  const { t } = useApp();
  const { change } = useSettingsChange();
  const [on, setOn] = useState(saved);
  return (
    <div className="flex flex-col gap-6">
      <div role="radiogroup" aria-label={t('reputation.settings.section.spam')} className="flex flex-wrap gap-3">
        <RadioCard checked={!on} onSelect={() => setOn(false)} icon={ShieldOff} title={t('reputation.spam.off')} testId="spam-off" />
        <RadioCard checked={on} onSelect={() => setOn(true)} icon={ShieldCheck} title={t('reputation.spam.on')} testId="spam-on" />
      </div>
      <div className="flex justify-end gap-2">
        <Button variant="ghost" disabled={on === saved} onClick={() => setOn(saved)}>
          {t('records.cancel')}
        </Button>
        <Button variant="primary" disabled={on === saved} onClick={() => void change({ tool: 'reputation.settings.update', input: { spamCheck: on }, manage: true, done: () => (on ? t('reputation.spam.turnedOn') : t('reputation.spam.turnedOff')), refresh: ['reputation.settings.get'] })} data-testid="spam-save">
          <Icon icon={on ? ShieldCheck : ShieldOff} size="sm" />
          {t('reputation.settings.save')}
        </Button>
      </div>
    </div>
  );
}
