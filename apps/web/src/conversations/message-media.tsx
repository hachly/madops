// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Dialog, DialogContent, DialogTrigger, Icon, cn } from '@mados/ui';
import { AtSign, Clapperboard, Download, ExternalLink, FileText, ImageOff, Images, Link2, MapPin, Play, Reply } from 'lucide-react';
import type { LucideIcon } from 'lucide-react';
import { useLayoutEffect, useRef, useState } from 'react';
import { useToolQuery } from '../api/api-context.tsx';
import { useApp } from '../app-context.tsx';
import type { MessageKey } from '../i18n/translator.ts';
import { useFileLink } from '../shared/contact-avatar.tsx';
import type { Attachment, Message, SharedKind } from './types.ts';

const SHARED: Readonly<Record<SharedKind, { icon: LucideIcon; label: MessageKey }>> = {
  post: { icon: Images, label: 'conversations.shared.post' },
  reel: { icon: Clapperboard, label: 'conversations.shared.reel' },
  story: { icon: Images, label: 'conversations.shared.story' },
  'story-reply': { icon: Reply, label: 'conversations.shared.storyReply' },
  'story-mention': { icon: AtSign, label: 'conversations.shared.storyMention' },
  link: { icon: Link2, label: 'conversations.shared.link' },
  location: { icon: MapPin, label: 'conversations.shared.location' },
};

export function previewKey(last: { files?: number; shared?: SharedKind | null }): MessageKey | null {
  if (last.shared) return SHARED[last.shared].label;
  return (last.files ?? 0) > 0 ? 'conversations.list.file' : null;
}

const kindOf = (contentType: string): 'image' | 'video' | 'audio' | 'file' => {
  const type = contentType.split(';')[0]?.trim().toLowerCase() ?? '';
  if (/^image\/(png|jpeg|gif|webp|avif|bmp)$/.test(type)) return 'image';
  if (type.startsWith('video/')) return 'video';
  if (type.startsWith('audio/')) return 'audio';
  return 'file';
};

function MessageFile({ file }: { file: Attachment }) {
  const { t, format } = useApp();
  const link = useFileLink(file.blocked ? null : (file.fileId ?? null));
  if (file.blocked) return <span className="text-caption">{t('conversations.attachment.blocked', { name: file.fileName })}</span>;
  const kind = kindOf(file.contentType);
  if (link === null) {
    return (
      <span className="flex items-center gap-1.5 text-caption" data-testid="message-file" data-kind={kind}>
        <Icon icon={FileText} size="xs" className="shrink-0" />
        <span className="min-w-0 truncate">{file.fileName}</span>
      </span>
    );
  }
  if (kind === 'image') {
    return (
      <a href={link} target="_blank" rel="noopener noreferrer" className="block overflow-hidden rounded-md" aria-label={t('conversations.attachment.open', { name: file.fileName })} data-testid="message-file" data-kind="image">
        <img src={link} alt={file.fileName} loading="lazy" className="max-h-72 w-full max-w-xs object-cover" />
      </a>
    );
  }
  if (kind === 'video') {
    return (
      <video controls preload="metadata" src={link} className="max-h-80 w-full max-w-xs rounded-md bg-chip" aria-label={file.fileName} data-testid="message-file" data-kind="video">
        <a href={link} download={file.fileName}>
          {file.fileName}
        </a>
      </video>
    );
  }
  if (kind === 'audio') {
    return <audio controls preload="metadata" src={link} className="w-64 max-w-full" aria-label={t('conversations.attachment.voice', { name: file.fileName })} data-testid="message-file" data-kind="audio" />;
  }
  return (
    <a
      href={link}
      download={file.fileName}
      className="flex w-64 max-w-full min-w-0 items-center gap-2 rounded-md border border-border bg-surface px-2 py-1.5 text-text transition-colors hover:bg-hover"
      aria-label={t('conversations.attachment.download', { name: file.fileName })}
      data-testid="message-file"
      data-kind="file"
    >
      <Icon icon={FileText} size="sm" className="shrink-0 text-text-muted" />
      <span className="flex min-w-0 flex-1 flex-col">
        <span className="truncate text-caption-medium">{file.fileName}</span>
        <span className="text-caption text-text-muted">
          {file.sizeBytes < 1024 * 1024 ? t('records.files.kb', { size: format.number(Math.max(1, Math.round(file.sizeBytes / 1024))) }) : t('records.files.mb', { size: format.number(Math.round(file.sizeBytes / 104_857.6) / 10) })}
        </span>
      </span>
      <Icon icon={Download} size="xs" className="shrink-0 text-text-muted" />
    </a>
  );
}

export function MessageFiles({ files }: { files: readonly Attachment[] }) {
  if (files.length === 0) return null;
  return (
    <span className="flex flex-col gap-1.5" data-testid="message-files">
      {files.map((file) => (
        <MessageFile key={file.id} file={file} />
      ))}
    </span>
  );
}

type MediaShareKind = Exclude<SharedKind, 'link' | 'location'>;

export function isMediaShare(kind: SharedKind | undefined): kind is MediaShareKind {
  return kind !== undefined && kind !== 'link' && kind !== 'location';
}

const CHIP_LABELS: Record<MediaShareKind, MessageKey> = {
  post: 'conversations.shared.chip.post',
  reel: 'conversations.shared.chip.reel',
  story: 'conversations.shared.chip.story',
  'story-reply': 'conversations.shared.chip.storyReply',
  'story-mention': 'conversations.shared.chip.storyMention',
};

function ShareCaption({ title }: { title: string }) {
  const { t } = useApp();
  const caption = useRef<HTMLParagraphElement>(null);
  const [expanded, setExpanded] = useState(false);
  const [overflows, setOverflows] = useState(false);
  useLayoutEffect(() => {
    const node = caption.current;
    if (!node || expanded) return;
    const measure = () => setOverflows(node.scrollHeight > node.clientHeight);
    measure();
    const observer = new ResizeObserver(measure);
    observer.observe(node);
    return () => observer.disconnect();
  }, [title, expanded]);
  return (
    <div className="px-1.5 text-small">
      <p ref={caption} className={cn('whitespace-pre-wrap wrap-anywhere', !expanded && 'line-clamp-2')}>
        {title}
      </p>
      {overflows ? (
        <button type="button" aria-expanded={expanded} onClick={() => setExpanded(!expanded)} className="cursor-pointer rounded-sm text-caption-medium underline underline-offset-2">
          {t(expanded ? 'conversations.shared.less' : 'conversations.shared.more')}
        </button>
      ) : null}
    </div>
  );
}

function SharedPreview({ kind, file }: { kind: MediaShareKind; file?: Attachment }) {
  const { t } = useApp();
  const link = useToolQuery('records.files.link', file?.fileId ? { fileId: file.fileId } : null);
  const [failed, setFailed] = useState<string>();
  const url = link.data?.url;
  const label = t(CHIP_LABELS[kind]);
  const video = file && kindOf(file.contentType) === 'video';
  const chip = (
    <span className="pointer-events-none absolute start-2 top-2 inline-flex items-center gap-1 rounded-full bg-surface/95 px-2 py-0.5 text-caption-medium text-text shadow-xs">
      <Icon icon={SHARED[kind].icon} size="xs" />
      {label}
    </span>
  );
  if (!url || failed === url) {
    return (
      <div className={cn('relative flex w-full flex-col items-center justify-center gap-1 rounded-md bg-current/5 px-3 text-center', link.loading && file?.fileId ? (kind === 'post' && !video ? 'aspect-square' : 'aspect-9/16') : 'h-36 pt-6')}>
        {chip}
        {link.loading && file?.fileId ? null : (
          <>
            <Icon icon={ImageOff} className="mb-1 opacity-70" />
            <span className="text-small-medium">{t('conversations.shared.unavailable')}</span>
          </>
        )}
      </div>
    );
  }
  const viewerMedia = 'mx-auto block max-h-[75dvh] max-w-full rounded-md object-contain';
  return (
    <Dialog>
      <DialogTrigger asChild>
        <button type="button" aria-label={t('conversations.shared.openMedia', { kind: label })} className={cn('group relative block max-w-full cursor-pointer overflow-hidden rounded-md focus-visible:outline-focus', video ? 'w-full' : 'w-fit')}>
          {video ? (
            <>
              <video src={`${url}#t=0.1`} preload="metadata" playsInline muted tabIndex={-1} aria-hidden onError={() => setFailed(url)} className="block aspect-9/16 w-full object-cover" />
              <span aria-hidden className="absolute inset-0 grid place-items-center">
                <span className="grid size-11 place-items-center rounded-full bg-surface/95 text-text shadow-raised transition-colors group-hover:bg-surface">
                  <Icon icon={Play} className="ms-0.5 fill-current" />
                </span>
              </span>
            </>
          ) : (
            <img src={url} alt="" onError={() => setFailed(url)} className="block max-h-90 max-w-full rounded-md object-contain" />
          )}
          {chip}
        </button>
      </DialogTrigger>
      <DialogContent title={label} closeLabel={t('shell.close')} className="top-4 bottom-4 w-fit max-w-full justify-center">
        {video ? (
          <video src={url} controls autoPlay playsInline aria-label={label} onError={() => setFailed(url)} className={viewerMedia} />
        ) : (
          <img src={url} alt={label} onError={() => setFailed(url)} className={viewerMedia} />
        )}
      </DialogContent>
    </Dialog>
  );
}

export function SharedCard({ message }: { message: Pick<Message, 'shared' | 'attachments'> }) {
  const { t } = useApp();
  const shared = message.shared;
  if (!shared) return null;
  const { kind } = shared;
  const { icon, label } = SHARED[kind];
  if (isMediaShare(kind)) {
    const visual = (file: Attachment) => !file.blocked && ['image', 'video'].includes(kindOf(file.contentType));
    const files = message.attachments.filter(visual);
    return (
      <div className="flex w-50 max-w-full min-w-0 flex-col gap-1.5" data-testid="message-shared" data-kind={kind}>
        {files.length ? files.map((file) => <SharedPreview key={file.id} kind={kind} file={file} />) : <SharedPreview kind={kind} />}
        {shared.title ? <ShareCaption title={shared.title} /> : null}
        <MessageFiles files={message.attachments.filter((file) => !visual(file))} />
      </div>
    );
  }
  const opens = shared.url !== null && shared.url.startsWith('https://') ? shared.url : null;
  return (
    <span className="flex w-72 max-w-full min-w-0 flex-col gap-1.5 overflow-hidden rounded-md border border-border bg-surface p-2 text-text" data-testid="message-shared" data-kind={shared.kind}>
      <span className="flex min-w-0 items-center gap-1.5 text-caption-medium text-text-secondary">
        <Icon icon={icon} size="xs" className="shrink-0" />
        <span className="truncate">{t(label)}</span>
      </span>
      <MessageFiles files={message.attachments} />
      {shared.title ? <span className="line-clamp-3 text-small whitespace-pre-wrap text-text">{shared.title}</span> : null}
      {opens ? (
        <a href={opens} target="_blank" rel="noopener noreferrer" className="inline-flex w-fit items-center gap-1 text-caption-medium text-text-accent underline underline-offset-2 hover:no-underline" data-testid="message-shared-link">
          {t(shared.kind === 'location' ? 'conversations.shared.openMap' : 'conversations.shared.openLink')}
          <Icon icon={ExternalLink} size="xs" />
        </a>
      ) : null}
    </span>
  );
}

export function MessageChanges({ message, outbound }: { message: Pick<Message, 'edits' | 'unsentAt'>; outbound: boolean }) {
  const { t, format } = useApp();
  const edits = message.edits ?? [];
  const unsent = message.unsentAt ?? null;
  if (edits.length === 0 && unsent === null) return null;
  return (
    <span className={cn('flex flex-col gap-0.5 text-caption text-text-muted', outbound ? 'items-end text-end' : 'items-start')} data-testid="message-changes">
      {unsent !== null ? (
        <span data-testid="message-unsent" title={format.dateTime(new Date(unsent))}>
          {t(outbound ? 'conversations.message.unsentOwn' : 'conversations.message.unsent')}
        </span>
      ) : null}
      {edits.length > 0 ? (
        <details className="max-w-xl" data-testid="message-edited">
          <summary className="cursor-pointer">{t('conversations.message.edited')}</summary>
          <ul className="flex flex-col gap-0.5 pt-0.5">
            {edits.map((e) => (
              <li key={e.at} className="whitespace-pre-wrap">
                {t('conversations.message.before', { time: format.dateTime(new Date(e.at)), text: e.body })}
              </li>
            ))}
          </ul>
        </details>
      ) : null}
    </span>
  );
}

export function Reactions({ message, outbound }: { message: Pick<Message, 'reactions'>; outbound: boolean }) {
  const { t } = useApp();
  const reactions = message.reactions ?? [];
  if (reactions.length === 0) return null;
  return (
    <span className={cn('-mt-2 flex gap-1', outbound ? 'justify-end pe-2' : 'ps-2')} data-testid="message-reactions">
      {reactions.map((r) => (
        <span
          key={r.by}
          role="img"
          aria-label={t(r.by === 'contact' ? 'conversations.reaction.contact' : 'conversations.reaction.business', { emoji: r.emoji })}
          title={t(r.by === 'contact' ? 'conversations.reaction.contact' : 'conversations.reaction.business', { emoji: r.emoji })}
          className="rounded-full border border-border bg-surface px-1.5 text-caption"
          data-by={r.by}
        >
          {r.emoji}
        </span>
      ))}
    </span>
  );
}
