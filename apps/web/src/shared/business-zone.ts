// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { type LocalDate } from '@mados/shared/local-time';
import { today } from '../i18n/format.ts';
import { useBoot } from '../api/boot.ts';
import { useApp } from '../app-context.tsx';

export function useBusinessZone(): { zone: string; loading: boolean } {
  const { prefs } = useApp();
  const boot = useBoot();
  return { zone: boot.data?.session.timeZone ?? prefs.timeZone, loading: boot.loading };
}

export function useBusinessToday(): LocalDate {
  return today(useBusinessZone().zone);
}
