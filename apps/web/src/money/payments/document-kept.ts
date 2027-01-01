// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { ToolInput, ToolOutput } from '../../api/tools.generated.ts';

type Mark = ToolInput<'payments.documents.sign'>['signature'];
type Page = Pick<ToolOutput<'payments.documents.open'>, 'document' | 'you' | 'closed' | 'signingFields' | 'priced'>;

export interface Filled {
  values: Record<string, string | boolean>;
  signature: Mark | null;
  initials: Mark | null;
  chosen: string[];
}

const PREFIX = 'document-filled.';
const KEPT_MS = 7 * 86_400_000;
export const NOTHING_FILLED: Filled = { values: {}, signature: null, initials: null, chosen: [] };

const keyOf = (page: Page) => `${PREFIX}${page.document.id}.${page.you.contactId}`;

function stored(key: string): (Filled & { at: number }) | null {
  try {
    const kept = JSON.parse(window.localStorage.getItem(key) ?? 'null') as (Filled & { at: number }) | null;
    if (kept === null || Date.now() - kept.at < KEPT_MS) return kept;
    window.localStorage.removeItem(key);
  } catch {
  }
  return null;
}

export function filledBefore(page: Page): Filled {
  try {
    for (const key of Object.keys(window.localStorage)) if (key.startsWith(PREFIX)) stored(key);
  } catch {
  }
  const over = page.closed !== null || page.you.status === 'signed' || page.you.status === 'declined';
  if (over) keepFilled(page, null);
  const kept = stored(keyOf(page));
  if (kept === null) return NOTHING_FILLED;
  const fields = new Set(page.signingFields.map((f) => f.id));
  const offered = new Set(page.priced?.lines.filter((l) => l.optional).map((l) => l.id));
  return { ...kept, values: Object.fromEntries(Object.entries(kept.values).filter(([id]) => fields.has(id))), chosen: kept.chosen.filter((id) => offered.has(id)) };
}

export function keepFilled(page: Page, filled: Filled | null): void {
  try {
    if (filled === null) window.localStorage.removeItem(keyOf(page));
    else window.localStorage.setItem(keyOf(page), JSON.stringify({ ...filled, at: Date.now() }));
  } catch {
  }
}
