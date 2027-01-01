// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { LiveNotice } from './live.ts';
import { BAR_READS, type LiveChangeScope, type ReadCache } from './read-cache.ts';
import type { ToolName } from './tools.generated.ts';

const FULL_INTERVAL_MS = 1_000;
const RECORD_INTERVAL_MS = 200;
const BAR_INTERVAL_MS = 5_000;
const BELL_DELAY_MS = 2_000;
const RECORD_READS = new Map<string, readonly ToolName[]>([
  ['contact', ['contacts.list', 'contacts.get', 'contacts.names']],
  ['company', ['companies.list', 'companies.get']],
  ['opportunity', ['opportunities.list', 'opportunities.get']],
  ['task', ['tasks.list', 'tasks.get']],
  ['project', ['projects.list', 'projects.get']],
  ['conversation', ['conversations.list']],
  ['message', ['conversations.list', 'conversations.messages.list']],
]);

const ONE_READ = new Map<string, ToolName>([
  ['platform.notified', 'notifications.list'],
  ['platform.notification', 'notifications.list'],
  ['platform.attention', 'needs-attention.list'],
  ['platform.needs-attention', 'needs-attention.list'],
  ['conversation-read', 'conversations.list'],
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

export function liveRefresh(cache: ReadCache, hidden: () => boolean, userId?: string) {
  let lastFull = -Infinity;
  let lastRecord = -Infinity;
  let fullTimer: ReturnType<typeof setTimeout> | undefined;
  let recordTimer: ReturnType<typeof setTimeout> | undefined;
  let pending: LiveChangeScope | undefined;
  let refreshed: ReadonlySet<string> | undefined;
  const names = new Set<string>();
  const loaded = new Map<ToolName, number>();
  const waiting = new Map<ToolName, { at: number; timer?: ReturnType<typeof setTimeout> }>();

  const stop = () => {
    clearTimeout(fullTimer);
    clearTimeout(recordTimer);
    fullTimer = recordTimer = undefined;
    names.clear();
  };
  const dueAt = (name: ToolName) => (loaded.get(name) ?? -Infinity) + (BAR_READS.some(read => read === name) ? BAR_INTERVAL_MS : FULL_INTERVAL_MS);
  const loading = (name: ToolName) => {
    clearTimeout(waiting.get(name)?.timer);
    waiting.delete(name);
    loaded.set(name, Date.now());
  };
  const ask = (name: ToolName, delay = 0) => {
    const at = Math.max(Date.now() + delay, dueAt(name));
    const before = waiting.get(name);
    if (before && before.at <= at) return;
    clearTimeout(before?.timer);
    const load = () => {
      if (hidden()) return void waiting.set(name, { at: Infinity });
      loading(name);
      cache.invalidate(name);
    };
    waiting.set(name, { at, timer: setTimeout(load, at - Date.now()) });
  };
  const shown = () => {
    stop();
    if (hidden()) return;
    for (const [name, { timer }] of waiting) if (!timer) ask(name);
    if (!pending) return;
    lastFull = lastRecord = Date.now();
    const attention = dueAt('needs-attention.list') <= lastFull;
    cache.changedLive(pending, refreshed, attention ? ['notifications.list'] : BAR_READS);
    if (attention) loading('needs-attention.list');
    else ask('needs-attention.list');
    ask('notifications.list', BELL_DELAY_MS);
    refreshed = pending = undefined;
  };
  const records = () => {
    recordTimer = undefined;
    if (hidden()) return;
    lastRecord = Date.now();
    refreshed = cache.refreshLiveReads(names);
    names.clear();
  };
  const rest = (notice: LiveNotice): LiveNotice | undefined => {
    if (!Array.isArray(notice.many)) return notice;
    let asked = 0;
    const elsewhere = (kind: string, id = userId) => {
      const read = ONE_READ.get(kind);
      if (!read) return true;
      asked += 1;
      if (kind !== 'platform.notified' || id === userId) ask(read);
      return false;
    };
    notice.apart?.forEach(change => elsewhere(change.kind, change.id));
    const changes = notice.changes.filter(change => elsewhere(change?.kind, change?.id));
    const many = notice.many.filter(kind => elsewhere(kind));
    return asked && !changes.length && !many.length ? undefined : { changes, many };
  };
  const changed = (told: LiveNotice | null) => {
    const notice = told && rest(told);
    if (notice === undefined) return;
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
  const end = () => {
    stop();
    for (const { timer } of waiting.values()) clearTimeout(timer);
    waiting.clear();
  };
  return { changed, shown, stop: end };
}
