// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Skeleton, Switch } from '@mados/ui';
import { useState } from 'react';
import { useToolQuery } from '../api/api-context.tsx';
import { useApp } from '../app-context.tsx';
import type { MessageKey } from '../i18n/translator.ts';
import { ReadError, useSettingsChange } from './access.tsx';
import { SettingsCard, SettingsCardBody, SettingsToggle } from './section.tsx';

type Key = 'allowDifferentOwners' | 'ownerFollowsContact' | 'contactOwnerFollows';

const WORDS: Record<Key, { label: MessageKey; hint?: MessageKey }> = {
  allowDifferentOwners: { label: 'settings.dealOwners.different', hint: 'settings.dealOwners.differentHint' },
  ownerFollowsContact: { label: 'settings.dealOwners.ownerFollows' },
  contactOwnerFollows: { label: 'settings.dealOwners.contactOwnerFollows' },
};

export function DealOwners({ readOnly }: { readOnly: boolean }) {
  const { t } = useApp();
  const { change } = useSettingsChange();
  const query = useToolQuery('opportunities.settings.get', {});
  const saved = query.data;
  const [busy, setBusy] = useState(false);

  const flip = async (key: Key, on: boolean) => {
    setBusy(true);
    await change({
      tool: 'opportunities.settings.update',
      input: { [key]: on },
      manage: true,
      done: () => t(on ? 'settings.dealOwners.turnedOn' : 'settings.dealOwners.turnedOff', { name: t(WORDS[key].label) }),
      refresh: ['opportunities.settings.get'],
    });
    setBusy(false);
  };

  const toggle = (key: Key, under: boolean) =>
    saved ? (
      <SettingsToggle
        {...(under ? { className: 'ps-8' } : {})}
        htmlFor={`deal-owners-${key}`}
        label={t(WORDS[key].label)}
        {...(WORDS[key].hint ? { hint: t(WORDS[key].hint) } : {})}
        control={<Switch id={`deal-owners-${key}`} checked={saved[key]} disabled={readOnly || busy} onCheckedChange={(on) => void flip(key, on)} data-testid={`deal-owners-${key}`} />}
      />
    ) : null;

  return (
    <SettingsCard title={t('settings.dealOwners.title')} className="max-w-200" data-testid="deal-owners">
      <SettingsCardBody>
        {query.error ? (
          <div className="sm:col-span-2">
            <ReadError error={query.error} onRetry={() => void query.refresh()} />
          </div>
        ) : null}
        {!saved && !query.error ? <Skeleton className="h-24 w-full sm:col-span-2" /> : null}
        {toggle('allowDifferentOwners', false)}
        {toggle('ownerFollowsContact', true)}
        {toggle('contactOwnerFollows', true)}
      </SettingsCardBody>
    </SettingsCard>
  );
}
