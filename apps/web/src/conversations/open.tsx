// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { displayPhone, isE164 } from '@mados/shared/phone';
import { EmptyState, Sheet, SheetContent } from '@mados/ui';
import { SearchX } from 'lucide-react';
import { Suspense, useCallback, useEffect, useState, type ComponentProps } from 'react';
import { useApi, type Query } from '../api/api-context.tsx';
import { useApp } from '../app-context.tsx';
import { preloadable, savingData } from '../routes/intent.ts';
import { contactPanel, DESKTOP_CONTACT } from '../routes/screens.ts';
import { AlsoInChat } from './also-in-chat.tsx';
import { Composer } from './composer.tsx';
import { MaybeSameHere } from './maybe-same.tsx';
import { Thread, ThreadHeader } from './thread.tsx';
import { GONE, type Conversation, type Message, type OpenedConversation } from './types.ts';

const ContactDetails = preloadable(contactPanel).View;

function ContactPanel(props: ComponentProps<typeof ContactDetails>) {
  return (
    <Suspense fallback={<aside className={props.className} aria-busy />}>
      <ContactDetails {...props} />
    </Suspense>
  );
}

function DesktopContact({ conversation, subAccountId }: { conversation: Conversation; subAccountId: string }) {
  const [wide] = useState(() => window.matchMedia(DESKTOP_CONTACT));
  const [shown, setShown] = useState(wide.matches);
  useEffect(() => {
    if (shown) return;
    if (wide.matches) {
      setShown(true);
      return;
    }
    const show = () => setShown(true);
    wide.addEventListener('change', show, { once: true });
    return () => wide.removeEventListener('change', show);
  }, [wide, shown]);
  return shown ? <ContactPanel conversation={conversation} subAccountId={subAccountId} className="hidden w-77 shrink-0 border-s border-border xl:flex 2xl:w-88" /> : null;
}

export function Open({ conversationId, subAccountId, newCount, opened }: { conversationId: string; subAccountId: string; newCount: number; opened: Query<OpenedConversation> }) {
  const { t } = useApp();
  const api = useApi();
  const [replyTo, setReplyTo] = useState<Message | null>(null);
  const [repliesWanted, setRepliesWanted] = useState(false);
  const [contactOpen, setContactOpen] = useState(false);
  const done = useCallback(() => setReplyTo(null), []);
  const conversation = opened.data;
  const read = conversation?.unreadCount === 0;

  useEffect(() => {
    if (!savingData()) contactPanel.prepare();
  }, []);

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
            description={opened.error.code === 'not_found' ? undefined : opened.error.message}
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
        <MaybeSameHere key={`same-${conversation.id}`} conversation={conversation} />
        <AlsoInChat conversation={conversation} />
        {conversation.typed?.length ? (
          <p className="shrink-0 border-b border-border px-3 py-2 text-small wrap-anywhere text-text-secondary md:px-4" data-testid="chat-typed">
            {t('conversations.contact.typedInChat', { typed: conversation.typed.map((v) => (isE164(v) ? displayPhone(v) : v)).join(', ') })}
          </p>
        ) : null}
        <Thread conversation={conversation} onReply={setReplyTo} repliesWanted={repliesWanted} newCount={newCount} />
        <Composer key={conversation.id} conversation={conversation} replyTo={replyTo} onReplyDone={done} onRepliesWanted={setRepliesWanted} />
      </section>
      <DesktopContact conversation={conversation} subAccountId={subAccountId} />
      <Sheet open={contactOpen} onOpenChange={setContactOpen}>
        <SheetContent title={t('conversations.contact.label')} closeLabel={t('shell.close')} className="w-96 gap-0 pb-0 max-sm:w-full xl:hidden" data-testid="contact-sheet">
          <ContactPanel conversation={conversation} subAccountId={subAccountId} className="-mx-4 flex min-h-0 flex-1" />
        </SheetContent>
      </Sheet>
    </>
  );
}
