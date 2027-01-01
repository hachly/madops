// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from '@mados/ui';
import { useApp } from '../app-context.tsx';
import type { MessageKey } from '../i18n/translator.ts';

const PURPOSES = ['marketing', ...['appointments', 'follow-up', 'payments', 'reviews', 'alerts', 'missed-calls'].map((about) => `informational:${about}`)];

const AD_TRACKING = 'informational:ad-tracking';

export function PurposeSelect({ id, value, adTracking = false, onChange }: { id: string; value: string; adTracking?: boolean; onChange: (purpose: string) => void }) {
  const { t } = useApp();
  const about = (purpose: string) => purpose.replace(/^informational:/, '');
  const offered = adTracking ? [...PURPOSES, AD_TRACKING] : PURPOSES;
  return (
    <Select value={value} onValueChange={onChange}>
      <SelectTrigger id={id} data-testid="consent-purpose">
        <SelectValue />
      </SelectTrigger>
      <SelectContent>
        {(offered.includes(value) || !value ? offered : [...offered, value]).map((purpose) => (
          <SelectItem key={purpose} value={purpose}>
            {PURPOSES.includes(purpose) || purpose === AD_TRACKING ? t(`automation.list.category.${about(purpose)}` as MessageKey) : about(purpose).replace(/-/g, ' ')}
          </SelectItem>
        ))}
      </SelectContent>
    </Select>
  );
}
