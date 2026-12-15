// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { EmptyState, Sheet, SheetContent, cn } from '@mados/ui';
import { MessagesSquare, SearchX } from 'lucide-react';
import { useCallback, useEffect, useRef, useState, type CSSProperties, type KeyboardEvent, type PointerEvent, type RefObject } from 'react';
import { ReadCache, useApi, useToolQuery } from '../api/api-context.tsx';
import { useApp } from '../app-context.tsx';
import { ContactPanel } from './contact-panel.tsx';
import { Composer } from './composer.tsx';
import { DEFAULT_INBOX, InboxList, type InboxState } from './inbox-list.tsx';
import { NewMessageDialog } from './new-message.tsx';
import { Thread, ThreadHeader } from './thread.tsx';
import { InboxRail } from '../messaging/inbox-rail.tsx';
import { GONE, type Message } from './types.ts';

const INBOX_STATE = ReadCache.key('conversations.screen', {});

function useInboxState(): [InboxState, (next: InboxState) => void] {
  const api = useApi();
  const [, rerender] = useState(0);
  useEffect(() => api.cache.subscribe(INBOX_STATE, () => rerender((n) => n + 1)), [api.cache]);
  const set = useCallback((next: InboxState) => api.cache.set(INBOX_STATE, next), [api.cache]);
  return [{ ...DEFAULT_INBOX, ...api.cache.get<Partial<InboxState>>(INBOX_STATE)?.data }, set];
}

function Open({ conversationId, subAccountId, unreadAtOpen }: { conversationId: string; subAccountId: string; unreadAtOpen: number }) {
  const [newCount] = useState(unreadAtOpen);
  const { t } = useApp();
  const api = useApi();
  const opened = useToolQuery('conversations.get', { id: conversationId });
  const [replyTo, setReplyTo] = useState<Message | null>(null);
  const [repliesWanted, setRepliesWanted] = useState(false);
  const [contactOpen, setContactOpen] = useState(false);
  const done = useCallback(() => setReplyTo(null), []);
  const conversation = opened.data;
  const read = conversation?.unreadCount === 0;

  useEffect(() => {
    if (read) api.cache.invalidate('conversations.list');
  }, [read, conversationId, api.cache]);

  if (opened.error && (!conversation || GONE.has(opened.error.code))) {
    return (
      <div className="flex flex-1 flex-col">
        <ThreadHeader conversation={null} />
        <div className="flex flex-1 items-center justify-center">
          <EmptyState
            icon={SearchX}
            data-testid="conversation-not-found"
            title={opened.error.code === 'not_found' ? t('conversations.notFound') : t('conversations.thread.error')}
            description={opened.error.code === 'not_found' ? t('conversations.notFoundDescription') : opened.error.message}
          />
        </div>
      </div>
    );
  }
  if (!conversation) return <div className="flex-1" aria-busy />;
  return (
    <>
      <section aria-label={t('conversations.thread.label')} className="@container/thread flex min-w-0 flex-1 flex-col bg-surface" data-testid="conversation">
        <ThreadHeader conversation={conversation} onContact={() => setContactOpen(true)} />
        <Thread conversation={conversation} onReply={setReplyTo} repliesWanted={repliesWanted} newCount={newCount} />
        <Composer key={conversation.id} conversation={conversation} replyTo={replyTo} onReplyDone={done} onRepliesWanted={setRepliesWanted} />
      </section>
      <ContactPanel conversation={conversation} subAccountId={subAccountId} className="hidden w-77 shrink-0 border-s border-border xl:flex 2xl:w-88" />
      <Sheet open={contactOpen} onOpenChange={setContactOpen}>
        <SheetContent title={t('conversations.contact.label')} closeLabel={t('shell.close')} className="w-96 gap-0 pb-0 max-sm:w-full xl:hidden" data-testid="contact-sheet">
          <ContactPanel conversation={conversation} subAccountId={subAccountId} className="-mx-4 flex min-h-0 flex-1" />
        </SheetContent>
      </Sheet>
    </>
  );
}

const UNREAD_SEEN = { current: new Map<string, number>() };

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

export function ConversationsPage({ subAccountId, conversationId, newFor = null }: { subAccountId: string; conversationId: string | null; newFor?: string | null }) {
  const { t } = useApp();
  const [state, setState] = useInboxState();
  const [writing, setWriting] = useState<{ contactId: string | null } | null>(newFor ? { contactId: newFor } : null);
  const [listWidth, setListWidth] = useListWidth();
  const unread = UNREAD_SEEN;
  const card = useRef<HTMLDivElement>(null);
  useEffect(() => setWriting(newFor ? { contactId: newFor } : null), [newFor]);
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
        onRows={(rows) => {
          for (const row of rows) if (row.id !== conversationId) unread.current.set(row.id, row.unreadCount);
        }}
        className={cn('min-w-0 flex-1 md:flex md:flex-none', conversationId ? 'hidden' : 'flex', listWidth !== null && 'md:w-(--list-w) xl:w-(--list-w) 2xl:w-(--list-w)')}
      />
      <ListResizer card={card} width={listWidth} onWidth={setListWidth} />
      <NewMessageDialog open={writing !== null} contactId={writing?.contactId ?? null} subAccountId={subAccountId} onClose={() => setWriting(null)} />
      {conversationId ? (
        <div className="flex min-w-0 flex-1">
          <Open key={conversationId} conversationId={conversationId} subAccountId={subAccountId} unreadAtOpen={unread.current.get(conversationId) ?? 0} />
        </div>
      ) : (
        <div className="hidden flex-1 items-center justify-center md:flex">
          <EmptyState icon={MessagesSquare} title={t('conversations.pick')} description={t('conversations.pickDescription')} />
        </div>
      )}
      </div>
    </div>
  );
}
