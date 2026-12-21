// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { EmptyState, cn } from '@mados/ui';
import { MessagesSquare } from 'lucide-react';
import { lazy, Suspense, useCallback, useEffect, useRef, useState, type CSSProperties, type KeyboardEvent, type PointerEvent, type RefObject } from 'react';
import { useApp } from '../app-context.tsx';
import { InboxList } from './inbox-list.tsx';
import { useInboxState } from './inbox-state.ts';
import { Open, useOpenConversation } from './open-screen.ts';
import type { Conversation } from './types.ts';
import { InboxRail } from '../messaging/inbox-rail.tsx';

const NewMessageDialog = lazy(async () => ({ default: (await import('./new-message.tsx')).NewMessageDialog }));

const LIST_WIDTH = 'madops.conversations.listWidth';
const MIN_LIST = 260;
const MAX_LIST = 560;
const clampList = (px: number) => Math.round(Math.min(MAX_LIST, Math.max(MIN_LIST, px)));

function useListWidth(): [number | null, (px: number | null) => void] {
  const [width, setWidth] = useState<number | null>(() => {
    try {
      const kept = Number(window.localStorage.getItem(LIST_WIDTH));
      return kept > 0 ? clampList(kept) : null;
    } catch {
      return null;
    }
  });
  const keep = useCallback((px: number | null) => {
    const next = px === null ? null : clampList(px);
    setWidth(next);
    try {
      if (next === null) window.localStorage.removeItem(LIST_WIDTH);
      else window.localStorage.setItem(LIST_WIDTH, String(next));
    } catch {
    }
  }, []);
  return [width, keep];
}

function ListResizer({ card, width, onWidth }: { card: RefObject<HTMLDivElement | null>; width: number | null; onWidth: (px: number | null) => void }) {
  const { t } = useApp();
  const listOf = () => card.current?.querySelector('[data-testid="inbox-list"]')?.getBoundingClientRect() ?? null;
  const onPointerDown = (event: PointerEvent<HTMLDivElement>) => {
    const left = listOf()?.left;
    if (left === undefined) return;
    event.currentTarget.setPointerCapture(event.pointerId);
    const move = (e: globalThis.PointerEvent) => onWidth(e.clientX - left);
    const up = () => {
      window.removeEventListener('pointermove', move);
      window.removeEventListener('pointerup', up);
    };
    window.addEventListener('pointermove', move);
    window.addEventListener('pointerup', up);
  };
  const onKeyDown = (event: KeyboardEvent<HTMLDivElement>) => {
    if (event.key !== 'ArrowLeft' && event.key !== 'ArrowRight') return;
    event.preventDefault();
    const now = width ?? listOf()?.width ?? MIN_LIST;
    onWidth(now + (event.key === 'ArrowRight' ? 16 : -16));
  };
  return (
    <div
      role="separator"
      aria-orientation="vertical"
      aria-label={t('conversations.list.resize')}
      aria-valuemin={MIN_LIST}
      aria-valuemax={MAX_LIST}
      aria-valuenow={width ?? undefined}
      tabIndex={0}
      onPointerDown={onPointerDown}
      onKeyDown={onKeyDown}
      onDoubleClick={() => onWidth(null)}
      className="relative z-10 -mx-1 hidden w-2 shrink-0 cursor-col-resize touch-none outline-none hover:bg-accent-soft focus-visible:bg-accent-soft md:block"
      data-testid="list-resizer"
    />
  );
}

function Selected({ conversationId, subAccountId, row, unread }: { conversationId: string; subAccountId: string; row: Conversation | undefined; unread: Map<string, number> }) {
  const opened = useOpenConversation(conversationId, row?.channel);
  const [newCount] = useState(row?.unreadCount ?? unread.get(conversationId) ?? 0);
  useEffect(() => {
    if (opened.data?.unreadCount === 0) unread.delete(conversationId);
  }, [opened.data, conversationId, unread]);
  return (
    <Suspense fallback={<div className="flex-1" aria-busy />}>
      <Open conversationId={conversationId} subAccountId={subAccountId} newCount={newCount} opened={opened} />
    </Suspense>
  );
}

export function ConversationsPage({ subAccountId, conversationId, newFor = null }: { subAccountId: string; conversationId: string | null; newFor?: string | null }) {
  const { t } = useApp();
  const [state, setState] = useInboxState();
  const inThread = conversationId !== null;
  const [writing, setWriting] = useState<{ contactId: string | null } | null | undefined>(newFor ? { contactId: newFor } : undefined);
  const [listWidth, setListWidth] = useListWidth();
  const visible = useRef<readonly Conversation[]>([]);
  const unread = useRef(new Map<string, number>());
  const remember = useCallback((rows: readonly Conversation[]) => {
    visible.current = rows;
    for (const row of rows) {
      if (row.unreadCount) unread.current.set(row.id, row.unreadCount);
      else unread.current.delete(row.id);
    }
  }, []);
  const card = useRef<HTMLDivElement>(null);
  useEffect(() => setWriting((previous) => newFor ? { contactId: newFor } : previous === undefined ? undefined : null), [newFor, inThread]);
  return (
    <div className="flex h-full min-h-0" data-testid="conversations-page">
      <div
        ref={card}
        className="flex min-h-0 min-w-0 flex-1 overflow-hidden bg-surface"
        style={{ '--list-w': listWidth === null ? undefined : `${String(listWidth)}px` } as CSSProperties}
      >
      <InboxRail subAccountId={subAccountId} current="inbox" />
      <InboxList
        subAccountId={subAccountId}
        currentId={conversationId}
        state={state}
        onState={setState}
        onNew={() => setWriting({ contactId: null })}
        onRows={remember}
        className={cn('min-w-0 flex-1 md:flex md:flex-none', conversationId ? 'hidden' : 'flex', listWidth !== null && 'md:w-(--list-w) xl:w-(--list-w) 2xl:w-(--list-w)')}
      />
      <ListResizer card={card} width={listWidth} onWidth={setListWidth} />
      {writing !== undefined ? (
        <Suspense fallback={null}>
          <NewMessageDialog key={inThread ? 'thread' : 'list'} open={writing !== null} contactId={writing?.contactId ?? null} subAccountId={subAccountId} onClose={() => setWriting(null)} />
        </Suspense>
      ) : null}
      {conversationId ? (
        <div className="flex min-w-0 flex-1">
          <Selected key={conversationId} conversationId={conversationId} subAccountId={subAccountId} row={visible.current.find((item) => item.id === conversationId)} unread={unread.current} />
        </div>
      ) : (
        <div className="hidden flex-1 items-center justify-center md:flex">
          <EmptyState icon={MessagesSquare} title={t('conversations.pick')} />
        </div>
      )}
      </div>
    </div>
  );
}
