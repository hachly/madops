// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { derivedId } from './util.ts';

export const SETTING_KIND = 'setting';

export function settingId(accountId: string, subAccountId: string | null, key: string): string {
  return derivedId('setting', accountId, subAccountId ?? '', key);
}
