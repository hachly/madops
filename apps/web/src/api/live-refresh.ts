// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { LiveNotice } from './live.ts';
import type { LiveChangeScope, ReadCache } from './read-cache.ts';
import type { ToolName } from './tools.generated.ts';

const FULL_INTERVAL_MS = 1_000;
const RECORD_INTERVAL_MS = 200;
const RECORD_READS = new Map<string, readonly ToolName[]>([
  ['contact', ['contacts.list', 'contacts.get']],
  ['company', ['companies.list', 'companies.get']],
  ['opportunity', ['opportunities.list', 'opportunities.get']],
  ['task', ['tasks.list', 'tasks.get']],
  ['project', ['projects.list', 'projects.get']],
  ['conversation', ['conversations.list']],
  ['message', ['conversations.list', 'conversations.messages.list']],
]);

const INBOX_CHANGES = new Set(['conversation', 'message', 'contact', 'phone-lookup', 'draft', 'email']);

function changeScope(notice: LiveNotice | null): LiveChangeScope {
  if (!notice || !Array.isArray(notice.many) || notice.many.length > 0) return 'all';
  if (!notice.changes.every(change => change?.tombstone === false)) return 'all';
  const kinds = new Set(notice.changes.map(change => change.kind));
  if (kinds.size === 1 && kinds.has('workflow')) return 'workflow';
  if (kinds.size === 2 && kinds.has('email') && kinds.has('message')) return 'email-and-message';
  if (kinds.size && [...kinds].every(kind => INBOX_CHANGES.has(kind))) return 'inbox';
  return 'all';
}

export function liveRefresh(cache: ReadCache, hidden: () => boolean) {
  let lastFull = -Infinity;
  let lastRecord = -Infinity;
  let fullTimer: ReturnType<typeof setTimeout> | undefined;
  let recordTimer: ReturnType<typeof setTimeout> | undefined;
  let pending: LiveChangeScope | undefined;
  let refreshed: ReadonlySet<string> | undefined;
  const names = new Set<string>();

  const stop = () => {
    clearTimeout(fullTimer);
    clearTimeout(recordTimer);
    fullTimer = recordTimer = undefined;
    names.clear();
  };
  const shown = () => {
    stop();
    if (hidden() || !pending) return;
    lastFull = lastRecord = Date.now();
    cache.changedLive(pending, refreshed);
    refreshed = pending = undefined;
  };
  const records = () => {
    recordTimer = undefined;
    if (hidden()) return;
    lastRecord = Date.now();
    refreshed = cache.refreshLiveReads(names);
    names.clear();
  };
  const changed = (notice: LiveNotice | null) => {
    const scope = changeScope(notice);
    if (pending === undefined || pending === scope) pending = scope;
    else if ((pending === 'inbox' || pending === 'email-and-message') && (scope === 'inbox' || scope === 'email-and-message')) pending = 'inbox';
    else pending = 'all';
    refreshed = undefined;
    if (hidden()) return;
    const now = Date.now();
    const fullWait = lastFull + FULL_INTERVAL_MS - now;
    if (fullWait <= 0) return shown();
    fullTimer ??= setTimeout(shown, fullWait);
    if (!notice) return;
    const add = (kind: string) => RECORD_READS.get(kind)?.forEach(name => names.add(name));
    for (const change of notice.changes) add(change?.kind);
    if (Array.isArray(notice.many)) notice.many.forEach(add);
    if (!names.size || recordTimer) return;
    const recordWait = lastRecord + RECORD_INTERVAL_MS - now;
    if (recordWait <= 0) records();
    else if (recordWait < fullWait) recordTimer = setTimeout(records, recordWait);
  };
  return { changed, shown, stop };
}
