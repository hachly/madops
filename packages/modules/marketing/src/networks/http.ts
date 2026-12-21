// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Trouble, Unreached } from '@mados/networks';
import type { Refusal } from '../providers.ts';

export { Trouble, Unreached, callerFor, cut, fetchOnce, kindOfStatus, num, obj, pause, retryAfter, str, type Answer, type Call, type Caller } from '@mados/networks';

export function refusalOf(error: unknown, label: string): Refusal {
  if (error instanceof Trouble) {
    if (error.kind === 'revoked') return { ok: false, revoked: true, reason: error.message };
    if (error.kind === 'gone') return { ok: false, gone: true, reason: error.message };
    return { ok: false, reason: error.message };
  }
  if (error instanceof Unreached) return { ok: false, reason: `${label} could not be reached: ${error.message}` };
  return { ok: false, reason: `${label} failed: ${error instanceof Error ? error.message : String(error)}` };
}
