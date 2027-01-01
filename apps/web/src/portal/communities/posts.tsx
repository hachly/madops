// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, Card, Checkbox, Icon, Input, Label, Menu, MenuContent, MenuItem, MenuTrigger, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Textarea } from '@mados/ui';
import { MessageSquare, MoreHorizontal, Pin, Search } from 'lucide-react';
import { useRef, useState } from 'react';
import { useToolQuery } from '../../api/api-context.tsx';
import { useApp } from '../../app-context.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { ContactName, useAct } from '../../money/common.tsx';
import { mayShow, useMay, type May } from '../../shared/may.tsx';
import { PersonName } from '../../shared/people.tsx';
import { textareaAdapter, WriteWithAi } from '../../shared/write-with-ai.tsx';
import type { Community } from '../types.ts';
import { usePagedList } from '../../shared/pages.tsx';

export interface Post {
  id: string;
  kind: 'post' | 'comment';
  channelId: string | null;
  author: { kind: 'member' | 'user'; id: string };
  body: string;
  poll: { question: string; choices: { text: string; votes: number }[] } | null;
  mature: boolean;
  pinned: boolean;
  commentsClosed: boolean;
  status: 'visible' | 'held' | 'hidden' | 'removed';
  heldReason: string | null;
  reactions: Record<string, number>;
  createdAt: string;
  comments?: Post[];
}

const POST_ACTS = ['memberships.posts.update', 'memberships.posts.hide'] as const;
const POST_READS = ['memberships.posts.list', 'memberships.posts.search', 'memberships.reports.list'] as const;

export function Author({ author }: { author: Post['author'] }) {
  return author.kind === 'member' ? <ContactName id={author.id} /> : <PersonName userId={author.id} />;
}

export function PostsSection({ community, opened }: { community: Community; opened: string | undefined }) {
  const { t } = useApp();
  const act = useAct();
  const { may, probe } = useMay(POST_ACTS, { failedIsNone: true });
  const [channelId, setChannelId] = useState((community.channels.find((c) => c.id === opened) ?? community.channels[0])?.id ?? '');
  const [body, setBody] = useState('');
  const [posted, setPosted] = useState(0);
  const bodyBox = useRef<HTMLTextAreaElement>(null);
  const [email, setEmail] = useState(false);
  const [typed, setTyped] = useState('');
  const [query, setQuery] = useState('');
  const posts = usePagedList('memberships.posts.list', channelId ? { channelId, limit: 50 } : null);
  const found = useToolQuery('memberships.posts.search', query ? { query, communityId: community.id } : null);
  const channel = community.channels.find((c) => c.id === channelId);
  const post = async () => {
    const done = await act({
      tool: 'memberships.posts.create',
      input: { channelId, body: body.trim(), ...(email ? { email: true } : {}) },
      done: () => t('portal.post.posted'),
      refresh: POST_READS,
      ...(email ? { undoable: false } : {}),
    });
    if (done) {
      setBody('');
      setPosted((n) => n + 1);
      setEmail(false);
    }
  };
  return (
    <div className="flex flex-col gap-4" data-testid="posts-section">
      {probe}
      <div className="flex flex-wrap items-center gap-2">
        <Select value={channelId} onValueChange={setChannelId}>
          <SelectTrigger className="w-full sm:w-56" aria-label={t('portal.post.channel')} data-testid="posts-channel">
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            {community.channels.map((c) => (
              <SelectItem key={c.id} value={c.id}>
                {`# ${c.name}`}
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
        <form
          role="search"
          className="relative w-full sm:ms-auto sm:w-64"
          onSubmit={(e) => {
            e.preventDefault();
            setQuery(typed.trim());
          }}
        >
          <Icon icon={Search} size="sm" className="pointer-events-none absolute start-2 top-1/2 -translate-y-1/2 text-text-muted" />
          <Input type="search" className="ps-8" aria-label={t('portal.post.search')} placeholder={t('portal.post.search')} value={typed} onChange={(e) => setTyped(e.target.value)} data-testid="posts-search" />
        </form>
      </div>
      {query ? (
        <Card
          title={t('portal.post.results', { query })}
          data-testid="posts-results"
          actions={
            <Button
              size="sm"
              variant="ghost"
              onClick={() => {
                setQuery('');
                setTyped('');
              }}
            >
              {t('portal.post.clearSearch')}
            </Button>
          }
        >
          {found.data && found.data.results.length === 0 ? <p className="p-3 text-body text-text-muted">{t('portal.post.noResults')}</p> : null}
          <ul className="flex flex-col">
            {(found.data?.results ?? []).map((p) => (
              <li key={p.id} className="border-b border-border p-3 last:border-b-0">
                <PostLine post={p} />
              </li>
            ))}
          </ul>
        </Card>
      ) : null}
      {channel ? (
        <Card title={t('portal.post.new')} data-testid="post-composer">
          <form
            className="flex flex-col gap-2 p-3"
            onSubmit={(e) => {
              e.preventDefault();
              void post();
            }}
          >
            <Textarea ref={bodyBox} aria-label={t('portal.post.body')} placeholder={t('portal.post.placeholder', { channel: channel.name })} value={body} onChange={(e) => setBody(e.target.value)} data-testid="post-body" />
            <div className="flex flex-wrap items-center gap-2">
              <WriteWithAi key={posted} compact adapter={textareaAdapter(() => bodyBox.current, () => body, setBody)} place={{ kind: 'community-post' }} testId="community-post-write-ai" />
              <Checkbox id="post-email" checked={email} onCheckedChange={(v) => setEmail(v === true)} />
              <Label htmlFor="post-email">{t('portal.post.email')}</Label>
              <Button type="submit" variant="primary" className="ms-auto" disabled={!body.trim()} data-testid="post-send">
                {t('portal.post.send')}
              </Button>
            </div>
          </form>
        </Card>
      ) : null}
      <ul className="flex flex-col gap-3" data-testid="posts-feed">
        {(posts.data?.posts ?? []).map((p) => (
          <li key={p.id}>
            <PostCard post={p} may={may} />
          </li>
        ))}
      </ul>
      {posts.pager}
    </div>
  );
}

export function PostLine({ post }: { post: Post }) {
  const { t, format } = useApp();
  return (
    <div className="flex flex-col gap-1">
      <div className="flex flex-wrap items-center gap-2 text-small text-text-muted">
        <span className="text-body-medium text-text">
          <Author author={post.author} />
        </span>
        <span>{format.dateTime(new Date(post.createdAt))}</span>
        {post.pinned ? (
          <Badge tone="accent">
            <Icon icon={Pin} size="sm" />
            {t('portal.post.pinned')}
          </Badge>
        ) : null}
        {post.mature ? <Badge tone="warning">{t('portal.community.matureBadge')}</Badge> : null}
        {post.status !== 'visible' ? <Badge tone="warning">{t(`portal.post.status.${post.status}` as MessageKey)}</Badge> : null}
      </div>
      {post.heldReason && post.status !== 'visible' ? <p className="text-small text-warning">{post.heldReason}</p> : null}
      <p className="whitespace-pre-wrap text-body text-text">{post.body}</p>
      {post.poll ? (
        <ul className="flex flex-col gap-1 rounded-md border border-border p-2">
          <li className="text-body-medium text-text">{post.poll.question}</li>
          {post.poll.choices.map((c, i) => (
            <li key={i} className="flex items-center justify-between text-body text-text-secondary">
              <span>{c.text}</span>
              <span className="font-mono text-mono-small">{c.votes}</span>
            </li>
          ))}
        </ul>
      ) : null}
      {Object.keys(post.reactions).length ? (
        <p className="text-small text-text-muted">
          {Object.entries(post.reactions)
            .map(([emoji, n]) => `${emoji} ${n}`)
            .join('  ')}
        </p>
      ) : null}
    </div>
  );
}

function PostCard({ post, may }: { post: Post; may: May }) {
  const { t } = useApp();
  const act = useAct();
  const mayUpdate = mayShow(may, 'memberships.posts.update');
  const mayHide = mayShow(may, 'memberships.posts.hide');
  const [replying, setReplying] = useState(false);
  const [reply, setReply] = useState('');
  const update = (input: object, done: string) => void act({ tool: 'memberships.posts.update', input: { id: post.id, ...input }, done: () => done, refresh: POST_READS });
  const hide = (p: Post, hidden: boolean) => void act({ tool: 'memberships.posts.hide', input: { id: p.id, hidden }, done: () => t(hidden ? 'portal.post.hidden' : p.status === 'held' ? 'portal.post.posted' : 'portal.post.shown'), refresh: POST_READS });
  const send = async () => {
    const done = await act({ tool: 'memberships.comments.create', input: { postId: post.id, body: reply.trim() }, done: () => t('portal.comments.replied'), refresh: POST_READS });
    if (done) {
      setReply('');
      setReplying(false);
    }
  };
  return (
    <Card data-testid="post-card">
      <div className="flex gap-2 p-3">
        <div className="min-w-0 flex-1">
          <PostLine post={post} />
        </div>
        {mayUpdate || mayHide ? (
          <Menu>
            <MenuTrigger asChild>
              <Button size="icon-sm" variant="ghost" aria-label={t('portal.post.actions')} data-testid="post-menu">
                <Icon icon={MoreHorizontal} size="sm" />
              </Button>
            </MenuTrigger>
            <MenuContent>
              {mayUpdate ? (
                <>
                  <MenuItem onSelect={() => update({ pinned: !post.pinned }, t(post.pinned ? 'portal.post.unpinnedDone' : 'portal.post.pinnedDone'))}>{t(post.pinned ? 'portal.post.unpin' : 'portal.post.pin')}</MenuItem>
                  <MenuItem onSelect={() => update({ commentsClosed: !post.commentsClosed }, t(post.commentsClosed ? 'portal.post.commentsOpened' : 'portal.post.commentsClosed'))}>
                    {t(post.commentsClosed ? 'portal.post.openComments' : 'portal.post.closeComments')}
                  </MenuItem>
                </>
              ) : null}
              {mayHide && post.status === 'held' ? <MenuItem onSelect={() => hide(post, false)}>{t('portal.post.show')}</MenuItem> : null}
              {mayHide ? <MenuItem onSelect={() => hide(post, post.status !== 'hidden')}>{t(post.status === 'hidden' ? 'portal.post.show' : 'portal.post.hide')}</MenuItem> : null}
            </MenuContent>
          </Menu>
        ) : null}
      </div>
      {(post.comments ?? []).length ? (
        <ul className="flex flex-col gap-2 border-t border-border p-3">
          {(post.comments ?? []).map((c) => (
            <li key={c.id} className="ms-4 flex gap-2 border-s border-border ps-3">
              <div className="min-w-0 flex-1">
                <PostLine post={c} />
              </div>
              {mayHide && c.status === 'held' ? (
                <Button size="sm" variant="ghost" onClick={() => hide(c, false)}>
                  {t('portal.post.show')}
                </Button>
              ) : null}
              {mayHide ? (
                <Button size="sm" variant="ghost" onClick={() => hide(c, c.status !== 'hidden')}>
                  {t(c.status === 'hidden' ? 'portal.post.show' : 'portal.post.hide')}
                </Button>
              ) : null}
            </li>
          ))}
        </ul>
      ) : null}
      <div className="border-t border-border px-3 py-2">
        {replying ? (
          <form
            className="flex flex-col gap-2"
            onSubmit={(e) => {
              e.preventDefault();
              void send();
            }}
          >
            <Textarea autoFocus aria-label={t('portal.comments.reply')} value={reply} onChange={(e) => setReply(e.target.value)} />
            <div className="flex justify-end gap-2">
              <Button size="sm" variant="ghost" onClick={() => setReplying(false)}>
                {t('records.cancel')}
              </Button>
              <Button size="sm" variant="primary" type="submit" disabled={!reply.trim()}>
                {t('portal.comments.send')}
              </Button>
            </div>
          </form>
        ) : (
          <Button size="sm" variant="ghost" disabled={post.commentsClosed} onClick={() => setReplying(true)}>
            <Icon icon={MessageSquare} size="sm" />
            {post.commentsClosed ? t('portal.post.commentsAreClosed') : t('portal.comments.reply')}
          </Button>
        )}
      </div>
    </Card>
  );
}
