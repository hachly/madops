// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { ToolOutput } from '../api/tools.generated.ts';
import { useApp } from '../app-context.tsx';
import type { MessageKey } from '../i18n/translator.ts';

export type VisitBalance = ToolOutput<'memberships.visits.list'>['balances'][number];
export type PlanVisits = NonNullable<ToolOutput<'memberships.offers.get'>['plans'][number]['visits']>;

interface Left {
  left: number | null;
  unlimited?: boolean;
  until: string | null;
  status?: string;
}

export function useVisitWords() {
  const { t, prefs } = useApp();
  const day = (date: string) =>
    new Intl.DateTimeFormat(prefs.dateLocale, { timeZone: 'UTC', day: 'numeric', month: 'long', ...(date.slice(0, 4) === new Date().toISOString().slice(0, 4) ? {} : { year: 'numeric' }) }).format(new Date(`${date}T00:00:00Z`));
  const until = (words: string, date: string | null) => (date ? t('visits.until', { visits: words, date: day(date) }) : words);
  const endless = (v: Left) => v.unlimited === true || v.left === null;
  return {
    day,
    granted: ({ count, validFor }: PlanVisits, recurring: { interval: string; every: number } | null) => {
      const visits = count === null ? t('visits.unlimited') : t('visits.count', { count });
      if (validFor) return t(`visits.valid.${validFor.interval}` as MessageKey, { visits, count: validFor.every });
      return count !== null && recurring?.every === 1 ? t(`visits.each.${recurring.interval}` as MessageKey, { visits }) : visits;
    },
    left: (v: Left) => {
      const visits = endless(v) ? t('visits.unlimited') : t('visits.left', { count: v.left ?? 0 });
      return v.status === 'paused' ? t('visits.paused', { visits }) : until(visits, v.until);
    },
    uses: (v: Left, seats = 1) => (endless(v) ? t('visits.unlimited') : t('visits.uses', { used: seats, count: v.left ?? 0 })),
  };
}
