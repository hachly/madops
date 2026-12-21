// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Card, Icon, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, cn } from '@mados/ui';
import { Film, Link2, MessageCircle } from 'lucide-react';
import { useState } from 'react';
import { useApp } from '../app-context.tsx';
import type { PostMedia, PostRules } from './types.ts';

export interface PreviewAccount {
  id: string;
  name: string;
  networkLabel: string;
  rules: PostRules | undefined;
  text: string;
  media: PostMedia[];
  firstComment: string | null;
}

function mediaGoing(media: PostMedia[], rules: PostRules | undefined): { item: PostMedia; goes: boolean }[] {
  if (!rules) return media.map((item) => ({ item, goes: true }));
  let images = 0;
  let videos = 0;
  return media.map((item) => {
    if (item.kind === 'image') return { item, goes: ++images <= rules.maxImages };
    return { item, goes: ++videos <= rules.maxVideos };
  });
}

export function PostPreview({ accounts, link, when }: { accounts: PreviewAccount[]; link: string; when: string | null }) {
  const { t } = useApp();
  const [picked, setPicked] = useState<string | null>(null);
  const account = accounts.find((a) => a.id === picked) ?? accounts[0];
  if (!account) return null;
  return (
    <Card title={t('marketing.post.preview')} data-testid="post-preview">
      <div className="flex flex-col gap-3 p-3">
        {accounts.length > 1 ? (
          <Select value={account.id} onValueChange={setPicked}>
            <SelectTrigger aria-label={t('marketing.post.previewAccount')} data-testid="post-preview-account">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              {accounts.map((a) => (
                <SelectItem key={a.id} value={a.id}>
                  {t('marketing.post.previewAccountName', { name: a.name, network: a.networkLabel })}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        ) : null}
        <Version account={account} link={link} when={when} />
      </div>
    </Card>
  );
}

function Version({ account, link, when }: { account: PreviewAccount; link: string; when: string | null }) {
  const { t } = useApp();
  const rules = account.rules;
  const chars = [...account.text];
  const fits = rules ? chars.slice(0, rules.maxText).join('') : account.text;
  const over = rules ? chars.slice(rules.maxText).join('') : '';
  const media = mediaGoing(account.media, rules);
  const leftImages = media.filter((m) => !m.goes && m.item.kind === 'image').length;
  const leftVideos = media.filter((m) => !m.goes && m.item.kind === 'video').length;
  const host = (() => {
    try {
      return link.trim() ? new URL(link.trim()).host : '';
    } catch {
      return link.trim();
    }
  })();
  const initial = [...account.name.trim()][0]?.toLocaleUpperCase() ?? '?';
  return (
    <div className="flex flex-col gap-2 rounded-md border border-border bg-surface p-3" data-testid={`post-preview-${account.name}`}>
      <div className="flex items-center gap-2">
        <span aria-hidden className="flex size-avatar-28 shrink-0 items-center justify-center rounded-full bg-accent-soft text-small-medium text-text">
          {initial}
        </span>
        <div className="flex min-w-0 flex-col">
          <span className="truncate text-body-medium text-text">{account.name}</span>
          <span className="truncate text-small text-text-muted">{when ? t('marketing.post.previewWhen', { network: account.networkLabel, when }) : account.networkLabel}</span>
        </div>
      </div>
      {account.text ? (
        <p className="text-body break-words whitespace-pre-wrap text-text" data-testid="post-preview-text">
          {fits}
          {over ? <span className="bg-danger-soft text-danger line-through">{over}</span> : null}
        </p>
      ) : (
        <p className="text-body text-text-muted">{t('marketing.post.previewNoText')}</p>
      )}
      {over && rules ? <p className="text-small text-danger" data-testid="post-preview-over">{t('marketing.post.previewOver', { count: [...over].length, network: account.networkLabel, max: rules.maxText })}</p> : null}
      {media.length ? (
        <ul className={cn('grid gap-1', media.length === 1 ? 'grid-cols-1' : 'grid-cols-2')}>
          {media.map(({ item, goes }, i) => (
            <li key={`${item.url}-${String(i)}`} className={cn('relative aspect-square overflow-hidden rounded-md border border-border bg-surface-subtle', !goes && 'opacity-40')}>
              {item.kind === 'image' ? (
                <img src={item.url} alt={item.name} className="size-full object-cover" />
              ) : (
                <span className="flex size-full flex-col items-center justify-center gap-1 p-1 text-center text-small text-text-muted">
                  <Icon icon={Film} size="md" />
                  <span className="truncate">{item.name}</span>
                </span>
              )}
            </li>
          ))}
        </ul>
      ) : null}
      {(leftImages || leftVideos) && rules ? (
        <p className="text-small text-danger" data-testid="post-preview-media-left">
          {[
            leftImages ? (rules.maxImages === 0 ? t('marketing.post.previewNoImages', { network: account.networkLabel }) : t('marketing.post.previewImagesLeft', { count: leftImages, network: account.networkLabel })) : null,
            leftVideos ? (rules.maxVideos === 0 ? t('marketing.post.previewNoVideos', { network: account.networkLabel }) : t('marketing.post.previewVideosLeft', { count: leftVideos, network: account.networkLabel })) : null,
          ]
            .filter((x) => x !== null)
            .join(' · ')}
        </p>
      ) : null}
      {rules?.needsMedia && account.media.length === 0 ? <p className="text-small text-danger">{t(rules.maxImages === 0 ? 'marketing.post.previewNeedsVideo' : rules.maxVideos === 0 ? 'marketing.post.previewNeedsImage' : 'marketing.post.previewNeedsMedia', { network: account.networkLabel })}</p> : null}
      {host ? (
        <span className="flex min-w-0 items-center gap-1 rounded-md border border-border px-2 py-1 text-small text-text-secondary">
          <Icon icon={Link2} size="xs" />
          <span className="truncate">{host}</span>
        </span>
      ) : null}
      {account.firstComment && rules?.firstComment ? (
        <div className="flex items-start gap-2 border-t border-border pt-2 text-small text-text-secondary" data-testid="post-preview-comment">
          <Icon icon={MessageCircle} size="xs" className="mt-0.5 shrink-0" />
          <span className="min-w-0 break-words">
            <Badge>{t('marketing.post.firstComment')}</Badge> {account.firstComment}
          </span>
        </div>
      ) : null}
    </div>
  );
}
