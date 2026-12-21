// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { useCallback, useMemo, useSyncExternalStore } from 'react';
import { ReadCache, useApi, useCachedToolRead } from '../api/api-context.tsx';
import { ToolCallError } from '../api/tools.ts';
import type { ToolInput } from '../api/tools.generated.ts';
import type { ConversationFilter, ConversationStatus } from './types.ts';

export type Scope = 'mine' | 'followed' | 'unassigned' | 'all';
export const ANY = 'any';

export type StatusView = ConversationStatus | 'any' | 'trash';

export interface InboxState {
  viewId: string | null;
  scope: Scope;
  channel: string;
  status: StatusView;
  unread: boolean;
  starred: boolean;
  openTicket: boolean;
  assignee: string | null;
  tag: string | null;
  lastDirection: 'inbound' | 'outbound' | null;
  sort: 'newest' | 'oldest' | 'waiting';
  sla: 'waiting' | 'due-soon' | 'overdue' | null;
}

export const DEFAULT_INBOX: InboxState = { viewId: null, scope: 'all', channel: ANY, status: 'open', unread: false, starred: false, openTicket: false, assignee: null, tag: null, lastDirection: null, sort: 'newest', sla: null };

export function filterOf(state: InboxState): ConversationFilter {
  return {
    ...(state.scope === 'followed' ? { followed: true } : {}),
    ...(state.scope === 'mine' ? { assignee: 'me' } : state.scope === 'unassigned' ? { assignee: 'nobody' } : state.assignee ? { assignee: state.assignee } : {}),
    ...(state.channel === ANY ? {} : { channel: state.channel }),
    ...(state.status === 'trash' || state.status === 'any' ? {} : { status: state.status }),
    ...(state.unread ? { unread: true } : {}),
    ...(state.starred ? { starred: true } : {}),
    ...(state.openTicket ? { openTicket: true } : {}),
    ...(state.tag ? { tags: [state.tag] } : {}),
    ...(state.lastDirection ? { lastDirection: state.lastDirection } : {}),
    ...(state.sla ? { sla: state.sla } : {}),
  };
}

export function inboxInput(state: InboxState): ToolInput<'conversations.list'> {
  const trash = state.viewId === null && state.status === 'trash';
  const order = state.sort === 'newest' ? {} : { sort: state.sort };
  return state.viewId ? { viewId: state.viewId, limit: 50, ...order } : { filter: filterOf(state), limit: 50, ...order, ...(trash ? { trash: true } : {}) };
}

const INBOX_TOTALS = { limit: 1, totalsOnly: true } as const;
const olderServers = new WeakSet<ReadCache>();

export function useInboxTotals(enabled: boolean) {
  const { call, cache } = useApi();
  const read = useCallback(async () => {
    if (!olderServers.has(cache)) {
      try {
        return await call('conversations.list', INBOX_TOTALS);
      } catch (error) {
        if (!(error instanceof ToolCallError && error.code === 'invalid_input' && error.fieldMessage('totalsOnly'))) throw error;
        olderServers.add(cache);
      }
    }
    return call('conversations.list', { limit: 1 });
  }, [cache, call]);
  return useCachedToolRead('conversations.list', enabled ? INBOX_TOTALS : null, read);
}

const INBOX_STATE = ReadCache.key('conversations.screen', {});

export function useInboxState(): [InboxState, (next: InboxState) => void] {
  const { cache } = useApi();
  const subscribe = useCallback((notify: () => void) => cache.subscribe(INBOX_STATE, notify), [cache]);
  const saved = useSyncExternalStore(subscribe, () => cache.get<Partial<InboxState>>(INBOX_STATE)?.data);
  const state = useMemo(() => ({ ...DEFAULT_INBOX, ...saved }), [saved]);
  const set = useCallback((next: InboxState) => cache.set(INBOX_STATE, next), [cache]);
  return [state, set];
}
