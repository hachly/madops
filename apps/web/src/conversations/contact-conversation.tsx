// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, EmptyState, Icon, Skeleton, Tooltip } from '@mados/ui';
import { Link } from '@tanstack/react-router';
import { ExternalLink, MessagesSquare, Phone, SquarePen } from 'lucide-react';
import { Suspense, useCallback, useEffect, useState } from 'react';
import { useToolQuery } from '../api/api-context.tsx';
import { useApp } from '../app-context.tsx';
import { useDial } from '../messaging/phone/dial.ts';
import { lazyPart } from '../areas/lazy.ts';
import { deferred } from '../routes/deferred.ts';
import { preloadable } from '../routes/intent.ts';
import { AlsoInChat } from './also-in-chat.tsx';
import { useOpenConversation } from './open-screen.ts';
import type { Message } from './types.ts';

const replies = deferred(async () => {
  const [{ Thread }, { Composer }] = await Promise.all([import('./thread.tsx'), import('./composer.tsx')]);
  return { Thread, Composer };
});
const ImportedMessages = lazyPart(async () => (await import('./thread.tsx')).ImportedMessages);
const { View: NewMessageDialog, prepare: prepareNewMessage } = preloadable(async () => (await import('./new-message.tsx')).NewMessageDialog);

function Open({ id, channel }: { id: string; channel: string }) {
  const opened = useOpenConversation(id, channel, true);
  const [parts, setParts] = useState(replies.current);
  useEffect(() => {
    if (parts) return;
    void replies.read().then(setParts, (error: unknown) => setParts(() => { throw error; }));
  }, [parts]);
  const [replyTo, setReplyTo] = useState<Message | null>(null);
  const [repliesWanted, setRepliesWanted] = useState(false);
  const done = useCallback(() => setReplyTo(null), []);
  const loading = <Skeleton className="m-3 h-40" />;
  if (!opened.data || !parts) return loading;
  const { Thread, Composer } = parts;
  return (
    <Suspense fallback={loading}>
      <div className="flex min-h-0 flex-1 flex-col">
        <AlsoInChat conversation={opened.data} />
        <Thread markWhenVisible conversation={opened.data} onReply={setReplyTo} repliesWanted={repliesWanted} />
        <Composer key={opened.data.id} conversation={opened.data} replyTo={replyTo} onReplyDone={done} onRepliesWanted={setRepliesWanted} />
      </div>
    </Suspense>
  );
}

export function ContactConversation({ contactId, subAccountId }: { contactId: string; subAccountId: string }) {
  const { t } = useApp();
  const dial = useDial();
  const [writing, setWriting] = useState<boolean>();
  useEffect(prepareNewMessage, []);
  const latest = useToolQuery('conversations.list', { filter: { contactId }, limit: 1 });
  const current = latest.data?.conversations[0];
  const id = current?.id;
  const write = (
    <Button variant="primary" onClick={() => setWriting(true)} data-testid="contact-conversation-new">
      <Icon icon={SquarePen} size="sm" />
      {t('conversations.new.title')}
    </Button>
  );
  return (
    <section aria-label={t('conversations.contact.conversation')} className="flex min-h-0 flex-1 flex-col overflow-hidden" data-testid="contact-conversation">
      <div className="flex min-h-11 shrink-0 items-end justify-between gap-2 border-b border-border px-4">
        <span className="-mb-px inline-flex min-h-11 items-center gap-1.5 border-b-2 border-text px-1 text-body-medium text-text">
          <Icon icon={MessagesSquare} size="sm" />
          {t('conversations.contact.tab')}
        </span>
        <span className="mb-1.5 flex items-center gap-1">
          {id ? (
            <Button asChild variant="ghost" size="sm">
              <Link to="/s/$subAccountId/conversations/$conversationId" params={{ subAccountId, conversationId: id }} aria-label={t('conversations.contact.openInInbox')} data-testid="contact-conversation-open">
                <Icon icon={ExternalLink} size="sm" />
                <span className="hidden sm:inline">{t('conversations.contact.openInInbox')}</span>
              </Link>
            </Button>
          ) : null}
          <Tooltip label={t('conversations.callContact')}>
            <Button size="icon-sm" variant="ghost" className="max-sm:pointer-coarse:size-control" aria-label={t('conversations.callContact')} onClick={() => dial({ contactId, ...(current?.channel === 'live-chat' ? { fromChatId: current.id } : {}) })} data-testid="contact-conversation-call">
              <Icon icon={Phone} size="sm" />
            </Button>
          </Tooltip>
        </span>
      </div>
      {latest.error ? <p className="p-3 text-small text-danger">{latest.error.message}</p> : null}
      {!latest.data ? (
        <Skeleton className="m-3 h-24" />
      ) : current ? (
        <Open key={current.id} id={current.id} channel={current.channel} />
      ) : latest.data.imported ? (
        <Suspense fallback={<Skeleton className="m-3 h-24" />}>
          <ImportedMessages contactId={contactId} write={write} />
        </Suspense>
      ) : (
        <div className="flex flex-1 items-center justify-center">
          <EmptyState icon={MessagesSquare} title={t('conversations.contact.none')} action={write} />
        </div>
      )}
      {writing !== undefined ? (
        <Suspense fallback={null}>
          <NewMessageDialog open={writing} contactId={contactId} subAccountId={subAccountId} stay onClose={() => setWriting(false)} />
        </Suspense>
      ) : null}
    </section>
  );
}
