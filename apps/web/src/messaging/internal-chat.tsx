// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, Card, Dialog, DialogContent, EmptyState, FieldRow, Icon, Input, Notice, Skeleton, Textarea, cn } from '@mados/ui';
import { useNavigate, useParams, useSearch } from '@tanstack/react-router';
import { FileText, LogOut, MessagesSquare, Paperclip, Plus, Send, Settings2, X } from 'lucide-react';
import { useEffect, useRef, useState, type ChangeEvent } from 'react';
import { base64Of } from '../conversations/composer.tsx';
import { useApi, useOptionalApi, useToolQuery } from '../api/api-context.tsx';
import type { ToolOutput } from '../api/tools.generated.ts';
import { ToolCallError } from '../api/tools.ts';
import { useApp } from '../app-context.tsx';
import { ModulePage } from '../pages/module-page.tsx';
import { CreateFooter } from '../shared/create-dialog.tsx';
import { PersonName, PersonPicker, usePeople } from '../shared/people.tsx';
import { useToast } from '../shell/toasts.tsx';
import { InboxRail } from './inbox-rail.tsx';

type Chat = ToolOutput<'conversations.team-chats.list'>['chats'][number];
type ChatFile = ToolOutput<'conversations.team-chats.files.upload'>;
const READS = ['conversations.team-chats.list', 'conversations.team-chats.messages.list'] as const;
const POLL_MS = 5_000;

function ChatName({ chat }: { chat: Chat }) {
  const { session } = useApi();
  const { byId } = usePeople();
  if (chat.name) return <span>{chat.name}</span>;
  return <span>{chat.memberIds.filter((id) => id !== session.userId).map((id) => byId(id)?.name ?? '…').join(', ')}</span>;
}

function NewChat({ onClose, onStarted }: { onClose: () => void; onStarted: (id: string) => void }) {
  const { t } = useApp();
  const api = useApi();
  const toast = useToast();
  const [ids, setIds] = useState<string[]>([]);
  const [name, setName] = useState('');
  const [busy, setBusy] = useState(false);
  const start = async () => {
    setBusy(true);
    try {
      const chat = await api.call('conversations.team-chats.start', { userIds: ids, ...(name.trim() && ids.length > 1 ? { name: name.trim() } : {}) });
      api.cache.invalidate(...READS);
      onStarted(chat.id);
    } catch (error) {
      toast({ message: error instanceof ToolCallError ? error.message : String(error), tone: 'danger' });
    } finally {
      setBusy(false);
    }
  };
  return (
    <Dialog open onOpenChange={(open) => (open ? undefined : onClose())}>
      <DialogContent title={t('messaging.teamChat.new')} closeLabel={t('shell.close')} data-testid="chat-new-dialog">
        <div className="flex flex-col gap-4">
          <FieldRow label={t('messaging.teamChat.with')} htmlFor="chat-new-with">
            <PersonPicker id="chat-new-with" value={null} onChange={(id) => (id === null || ids.includes(id) ? undefined : setIds([...ids, id]))} label={t('messaging.teamChat.with')} placeholder={t('messaging.teamChat.pick')} exclude={[api.session.userId, ...ids]} />
          </FieldRow>
          <div className="flex flex-wrap gap-1.5" data-testid="chat-new-members">
            {ids.map((id) => (
              <Badge key={id} tone="neutral" className="gap-1">
                <PersonName userId={id} />
                <button type="button" aria-label={t('messaging.teamChat.remove')} onClick={() => setIds(ids.filter((x) => x !== id))}>
                  <Icon icon={X} size="xs" />
                </button>
              </Badge>
            ))}
          </div>
          {ids.length > 1 ? (
            <FieldRow label={t('messaging.teamChat.groupName')} htmlFor="chat-new-name">
              <Input id="chat-new-name" value={name} onChange={(e) => setName(e.target.value)} data-testid="chat-new-name" />
            </FieldRow>
          ) : null}
          <CreateFooter onCancel={onClose} action={t('messaging.teamChat.start')} disabled={ids.length === 0} busy={busy} onAction={() => void start()} testId="chat-new-start" />
        </div>
      </DialogContent>
    </Dialog>
  );
}

function FileChip({ file }: { file: ChatFile }) {
  const { t, format } = useApp();
  const api = useApi();
  const toast = useToast();
  const open = async () => {
    const tab = window.open('', '_blank');
    if (tab) tab.opener = null;
    try {
      const link = await api.call('records.files.link', { fileId: file.id });
      if (tab) tab.location.href = link.url;
      else window.location.assign(link.url);
    } catch (error) {
      tab?.close();
      toast({ message: error instanceof ToolCallError ? error.message : String(error), tone: 'danger' });
    }
  };
  return (
    <button type="button" onClick={() => void open()} className="flex max-w-64 items-center gap-2 rounded-md border border-border bg-surface px-2.5 py-1.5 text-start text-small text-text hover:bg-hover" data-testid="chat-file">
      <Icon icon={FileText} size="sm" className="shrink-0 text-text-muted" />
      <span className="truncate">{file.name}</span>
      <span className="shrink-0 text-caption text-text-muted">{file.sizeBytes < 1024 * 1024 ? t('records.files.kb', { size: format.number(Math.max(1, Math.round(file.sizeBytes / 1024))) }) : t('records.files.mb', { size: format.number(Math.round(file.sizeBytes / 104_857.6) / 10) })}</span>
    </button>
  );
}

function ChatSettings({ chat, onClose, onLeft }: { chat: Chat; onClose: () => void; onLeft: () => void }) {
  const { t } = useApp();
  const api = useApi();
  const toast = useToast();
  const [name, setName] = useState(chat.name ?? '');
  const [busy, setBusy] = useState(false);
  const change = async (call: () => Promise<unknown>, done?: () => void) => {
    setBusy(true);
    try {
      await call();
      api.cache.invalidate(...READS);
      done?.();
    } catch (error) {
      toast({ message: error instanceof ToolCallError ? error.message : String(error), tone: 'danger' });
    } finally {
      setBusy(false);
    }
  };
  const update = (input: { name?: string | null; addUserIds?: string[]; removeUserIds?: string[] }) => change(() => api.change('conversations.team-chats.update', { chatId: chat.id, ...input }));
  return (
    <Dialog open onOpenChange={(open) => (open ? undefined : onClose())}>
      <DialogContent title={t('messaging.teamChat.settings')} closeLabel={t('shell.close')} data-testid="chat-settings">
        <div className="flex flex-col gap-4">
          <div className="flex items-end gap-2">
            <Input value={name} onChange={(e) => setName(e.target.value)} placeholder={t('messaging.teamChat.groupName')} aria-label={t('messaging.teamChat.name')} data-testid="chat-rename-input" />
            <Button disabled={busy || name.trim() === (chat.name ?? '')} onClick={() => void update({ name: name.trim() === '' ? null : name.trim() })} data-testid="chat-rename">
              {t('messaging.teamChat.rename')}
            </Button>
          </div>
          <div className="flex flex-col gap-1.5">
            <span className="text-small-medium text-text">{t('messaging.teamChat.members', { count: chat.memberIds.length })}</span>
            <ul className="flex flex-col divide-y divide-border rounded-md border border-border" data-testid="chat-members">
              {chat.memberIds.map((id) => (
                <li key={id} className="flex items-center justify-between gap-2 px-3 py-2 text-body text-text" data-testid="chat-member">
                  <PersonName userId={id} />
                  {id === api.session.userId ? (
                    <span className="text-caption text-text-muted">{t('messaging.teamChat.you')}</span>
                  ) : (
                    <Button variant="ghost" size="sm" disabled={busy} onClick={() => void update({ removeUserIds: [id] })} data-testid="chat-member-remove">
                      {t('messaging.teamChat.remove')}
                    </Button>
                  )}
                </li>
              ))}
            </ul>
            <PersonPicker value={null} onChange={(id) => (id === null ? undefined : void update({ addUserIds: [id] }))} label={t('messaging.teamChat.add')} placeholder={t('messaging.teamChat.pick')} exclude={chat.memberIds} />
          </div>
          <div className="flex justify-between gap-2 border-t border-border pt-3">
            <Button variant="danger" disabled={busy} onClick={() => void change(() => api.change('conversations.team-chats.leave', { chatId: chat.id }), onLeft)} data-testid="chat-leave">
              <Icon icon={LogOut} size="sm" />
              {t('messaging.teamChat.leave')}
            </Button>
            <Button onClick={onClose}>{t('shell.close')}</Button>
          </div>
        </div>
      </DialogContent>
    </Dialog>
  );
}

function Thread({ chatId, onLeft }: { chatId: string; onLeft: () => void }) {
  const { t, format } = useApp();
  const api = useApi();
  const toast = useToast();
  const read = useToolQuery('conversations.team-chats.messages.list', { chatId });
  const [body, setBody] = useState('');
  const [files, setFiles] = useState<ChatFile[]>([]);
  const [uploading, setUploading] = useState(0);
  const [busy, setBusy] = useState(false);
  const [settings, setSettings] = useState(false);
  const end = useRef<HTMLDivElement>(null);
  const fileInput = useRef<HTMLInputElement>(null);
  const count = read.data?.messages.length ?? 0;
  useEffect(() => {
    end.current?.scrollIntoView({ block: 'end' });
  }, [count]);
  const onFiles = async (event: ChangeEvent<HTMLInputElement>) => {
    const picked = [...(event.target.files ?? [])];
    event.target.value = '';
    for (const file of picked) {
      setUploading((n) => n + 1);
      try {
        const up = await api.call('conversations.team-chats.files.upload', { chatId, fileName: file.name, contentType: file.type || 'application/octet-stream', contentBase64: await base64Of(file) });
        setFiles((list) => [...list, up]);
      } catch (error) {
        toast({ message: error instanceof ToolCallError ? error.message : String(error), tone: 'danger' });
      } finally {
        setUploading((n) => n - 1);
      }
    }
  };
  const empty = body.trim() === '' && files.length === 0;
  const send = async () => {
    if (empty || uploading > 0) return;
    setBusy(true);
    try {
      await api.call('conversations.team-chats.send', { chatId, body, ...(files.length > 0 ? { fileIds: files.map((f) => f.id) } : {}) });
      setBody('');
      setFiles([]);
      api.cache.invalidate(...READS);
    } catch (error) {
      toast({ message: error instanceof ToolCallError ? error.message : String(error), tone: 'danger' });
    } finally {
      setBusy(false);
    }
  };
  if (read.error) return <Notice tone="danger" title={t('messaging.teamChat.error')} description={read.error.message} />;
  if (!read.data) return <Skeleton className="h-64 w-full" />;
  return (
    <div className="flex min-h-0 flex-1 flex-col" data-testid="chat-thread">
      <div className="flex items-center justify-between gap-2 border-b border-border px-4 py-2">
        <div className="flex min-w-0 flex-col">
          <span className="truncate text-heading text-text" data-testid="chat-title">
            <ChatName chat={read.data.chat} />
          </span>
          <span className="text-caption text-text-muted">{t('messaging.teamChat.members', { count: read.data.chat.memberIds.length })}</span>
        </div>
        <Button variant="ghost" size="sm" onClick={() => setSettings(true)} aria-label={t('messaging.teamChat.settings')} data-testid="chat-settings-open">
          <Icon icon={Settings2} size="sm" />
          {t('messaging.teamChat.settings')}
        </Button>
      </div>
      {settings ? <ChatSettings chat={read.data.chat} onClose={() => setSettings(false)} onLeft={onLeft} /> : null}
      <div className="flex min-h-0 flex-1 flex-col gap-3 overflow-y-auto p-4">
        {read.data.messages.map((m) => {
          const mine = m.authorId === api.session.userId;
          return (
            <div key={m.id} className={cn('flex max-w-prose flex-col gap-0.5', mine ? 'self-end items-end' : 'self-start items-start')} data-testid="chat-message">
              <span className="flex gap-2 text-caption text-text-muted">
                {mine ? null : <PersonName userId={m.authorId} />}
                <span>{format.dateTime(new Date(m.at))}</span>
              </span>
              {m.body ? <div className={cn('whitespace-pre-wrap rounded-lg px-3 py-2 text-message', mine ? 'bg-bubble-out text-bubble-out-text' : 'border border-border bg-surface text-text shadow-xs')}>{m.body}</div> : null}
              {m.files.length > 0 ? (
                <div className={cn('flex flex-col gap-1', mine ? 'items-end' : 'items-start')}>
                  {m.files.map((f) => (
                    <FileChip key={f.id} file={f} />
                  ))}
                </div>
              ) : null}
            </div>
          );
        })}
        <div ref={end} />
      </div>
      {files.length > 0 || uploading > 0 ? (
        <div className="flex flex-wrap gap-1.5 border-t border-border px-3 pt-2" data-testid="chat-pending-files">
          {files.map((f) => (
            <Badge key={f.id} tone="neutral" className="gap-1">
              {f.name}
              <button type="button" aria-label={t('messaging.teamChat.remove')} onClick={() => setFiles(files.filter((x) => x.id !== f.id))}>
                <Icon icon={X} size="xs" />
              </button>
            </Badge>
          ))}
          {uploading > 0 ? <span className="text-caption text-text-muted">{t('messaging.teamChat.uploading')}</span> : null}
        </div>
      ) : null}
      <div className="flex items-end gap-2 border-t border-border p-3">
        <Button variant="ghost" size="sm" onClick={() => fileInput.current?.click()} aria-label={t('messaging.teamChat.attach')} data-testid="chat-attach">
          <Icon icon={Paperclip} size="sm" />
        </Button>
        <input ref={fileInput} type="file" multiple hidden onChange={(e) => void onFiles(e)} data-testid="chat-attach-input" />
        <Textarea
          value={body}
          onChange={(e) => setBody(e.target.value)}
          onKeyDown={(e) => {
            if (e.key === 'Enter' && !e.shiftKey) {
              e.preventDefault();
              void send();
            }
          }}
          rows={2}
          placeholder={t('messaging.teamChat.placeholder')}
          aria-label={t('messaging.teamChat.placeholder')}
          data-testid="chat-input"
        />
        <Button variant="primary" disabled={busy || empty || uploading > 0} onClick={() => void send()} data-testid="chat-send">
          <Icon icon={Send} size="sm" />
          {t('messaging.teamChat.send')}
        </Button>
      </div>
    </div>
  );
}

function InternalChat({ subAccountId }: { subAccountId: string }) {
  const { t, format } = useApp();
  const api = useApi();
  const navigate = useNavigate();
  const chatId = useSearch({ from: '/s/$subAccountId/conversations/internal-chat' }).chat ?? null;
  const [adding, setAdding] = useState(false);
  const list = useToolQuery('conversations.team-chats.list', {});
  useEffect(() => {
    const timer = window.setInterval(() => api.cache.invalidate(...READS), POLL_MS);
    return () => window.clearInterval(timer);
  }, [api]);
  const open = (id: string) => void navigate({ to: '/s/$subAccountId/conversations/internal-chat', params: { subAccountId }, search: { chat: id } });
  const chats = list.data?.chats ?? [];
  return (
    <div className="mx-auto flex h-full w-full max-w-6xl flex-col gap-4 p-4 md:p-6" data-testid="internal-chat">
      <div className="flex flex-wrap items-end justify-between gap-3">
        <div className="flex flex-col gap-1">
          <h2 className="sr-only">{t('messaging.tab.internalChat')}</h2>
        </div>
        <Button variant="primary" onClick={() => setAdding(true)} data-testid="chat-new">
          <Icon icon={Plus} size="sm" />
          {t('messaging.teamChat.new')}
        </Button>
      </div>
      {list.error ? <Notice tone="danger" title={t('messaging.teamChat.error')} description={list.error.message} /> : null}
      <Card className="min-h-96 flex-1 flex-row overflow-hidden p-0">
        <InboxRail subAccountId={subAccountId} current="internal-chat" />
        <div className="flex w-72 shrink-0 flex-col overflow-y-auto border-e border-border" data-testid="chat-list">
          {!list.data && !list.error ? <Skeleton className="m-3 h-20" /> : null}
          {list.data && chats.length === 0 ? <p className="p-4 text-small text-text-secondary">{t('messaging.teamChat.none')}</p> : null}
          {chats.map((c) => (
            <button
              key={c.id}
              type="button"
              onClick={() => open(c.id)}
              className={cn('flex flex-col gap-0.5 border-b border-border px-3 py-2.5 text-start hover:bg-hover', c.id === chatId && 'bg-selected hover:bg-selected')}
              data-testid="chat-row"
            >
              <span className="flex items-center justify-between gap-2">
                <span className={cn('truncate text-body text-text', c.unreadCount > 0 && 'font-semibold')}>
                  <ChatName chat={c} />
                </span>
                {c.unreadCount > 0 ? (
                  <Badge tone="accent" data-testid="chat-unread">
                    {c.unreadCount}
                  </Badge>
                ) : null}
              </span>
              <span className="truncate text-small text-text-secondary">{c.lastMessage ? c.lastMessage.body || t('messaging.teamChat.aFile') : t('messaging.teamChat.noMessages')}</span>
              {c.lastMessage ? <span className="text-caption text-text-muted">{format.dateTime(new Date(c.lastMessage.at))}</span> : null}
            </button>
          ))}
        </div>
        <div className="flex min-w-0 flex-1 flex-col">
          {chatId ? <Thread key={chatId} chatId={chatId} onLeft={() => void navigate({ to: '/s/$subAccountId/conversations/internal-chat', params: { subAccountId }, search: {} })} /> : <EmptyState icon={MessagesSquare} title={t('messaging.teamChat.pickOne')} />}
        </div>
      </Card>
      {adding ? (
        <NewChat
          onClose={() => setAdding(false)}
          onStarted={(id) => {
            setAdding(false);
            open(id);
          }}
        />
      ) : null}
    </div>
  );
}

export function InternalChatScreen() {
  const api = useOptionalApi();
  const { subAccountId } = useParams({ from: '/s/$subAccountId/conversations/internal-chat' });
  if (!api) return <ModulePage module="conversations" />;
  return <InternalChat subAccountId={subAccountId} />;
}
