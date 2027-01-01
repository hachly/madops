// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, Card, Dialog, DialogContent, EmptyState, FieldRow, FileDrop, Icon, Input, Menu, MenuContent, MenuItem, MenuSeparator, MenuTrigger, Mono, Notice, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Skeleton, Switch, Table, TableBody, TableCell, TableHead, TableHeader, TableRow, Textarea } from '@mados/ui';
import { ArrowLeft, CalendarClock, ExternalLink, FileUp, ImagePlus, MoreHorizontal, Newspaper, Plus, Sparkles } from 'lucide-react';
import { useState, type ReactNode } from 'react';
import { DateTimeInput } from '../../shared/date-input.tsx';
import { useApi, useToolQuery } from '../../api/api-context.tsx';
import type { ToolOutput } from '../../api/tools.generated.ts';
import type { ToolCallError } from '../../api/tools.ts';
import { useApp } from '../../app-context.tsx';
import { useLeaveGuard } from '../../shared/leave-guard.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { errorOf, fileToBase64, useAct } from '../../money/common.tsx';
import { MediaPicker } from '../../money/media-picker.tsx';
import { PROJECT_READS, PartHeader } from '../common.tsx';
import { usePublish } from '../publish.tsx';
import type { Project, SiteNode } from '../types.ts';
import { bodyOf, draftOf, PostBody, type BodyDraft } from './post-body.tsx';
import { ReadNotice } from '../../settings/access.tsx';
import { AiBox } from '../../shared/ai-box.tsx';
import { usePagedList } from '../../shared/pages.tsx';

interface PostItem {
  id: string;
  title: string;
  slug: string;
  status: 'draft' | 'scheduled' | 'published';
  changed: boolean;
  categories: string[];
  author: string | null;
  scheduledFor: string | null;
  publishedAt: string | null;
  updatedAt: string;
  url: string | null;
  deletedAt: string | null;
}

type Post = ToolOutput<'sites.blog.posts.get'>;

const isNode = (value: unknown): value is SiteNode => typeof value === 'object' && value !== null && 'type' in value && typeof value.type === 'string';

interface Cost {
  amountMicros: number;
  currency: string;
}

const ALL = 'all';
const FILTERS = [ALL, 'draft', 'scheduled', 'published', 'trash'] as const;
const tone = (s: PostItem['status']) => (s === 'published' ? 'success' : s === 'scheduled' ? 'accent' : 'neutral');

export function PostsPart({ project, postId, onOpen }: { project: Project; postId: string | null; onOpen: (id: string | null) => void }) {
  if (postId !== null) return <PostEditor key={postId} project={project} id={postId} onClose={() => onOpen(null)} />;
  return <PostList project={project} onOpen={onOpen} />;
}

function PostList({ project, onOpen }: { project: Project; onOpen: (id: string) => void }) {
  const { t, format } = useApp();
  const act = useAct();
  const { publish, dialog: blanks } = usePublish();
  const [status, setStatus] = useState<(typeof FILTERS)[number]>(ALL);
  const [dialog, setDialog] = useState<'new' | 'ai' | 'import' | null>(null);
  const list = usePagedList('sites.blog.posts.list', { projectId: project.id, limit: 100, ...(status === 'trash' ? { trash: true } : status === ALL ? {} : { status }) });
  const feed = useToolQuery('sites.blog.feed.get', { projectId: project.id });
  return (
    <section className="flex flex-col gap-4" data-testid="part-posts-view">
      <div className="flex flex-wrap items-end justify-between gap-2">
        <PartHeader title={t('sites.posts.title')} />
        <div className="flex flex-wrap gap-2">
          <Select value={status} onValueChange={(v) => setStatus(FILTERS.find((f) => f === v) ?? ALL)}>
            <SelectTrigger className="w-36" aria-label={t('sites.list.status')} data-testid="posts-status">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              <SelectItem value={ALL}>{t('sites.list.allStatuses')}</SelectItem>
              {(['draft', 'scheduled', 'published'] as const).map((s) => (
                <SelectItem key={s} value={s}>
                  {t(`sites.postStatus.${s}` as MessageKey)}
                </SelectItem>
              ))}
              <SelectItem value="trash">{t('sites.list.trash')}</SelectItem>
            </SelectContent>
          </Select>
          <Button onClick={() => setDialog('ai')} data-testid="posts-ai">
            <Icon icon={Sparkles} size="sm" />
            {t('sites.posts.ai')}
          </Button>
          <Button size="icon" variant="ghost" aria-label={t('sites.posts.import')} onClick={() => setDialog('import')} data-testid="posts-import">
            <Icon icon={FileUp} size="sm" />
          </Button>
          <Button variant="primary" onClick={() => setDialog('new')} data-testid="post-create">
            <Icon icon={Plus} size="sm" />
            {t('sites.posts.new')}
          </Button>
        </div>
      </div>
      {feed.data ? (
        <label className="flex flex-wrap items-center gap-2 text-body text-text-secondary">
          <Switch checked={feed.data.on} onCheckedChange={(on) => void act({ tool: 'sites.blog.feed.update', input: { projectId: project.id, on }, done: () => (on ? t('sites.posts.feedOn') : t('sites.posts.feedOff')), refresh: ['sites.blog.feed.get'] })} data-testid="posts-feed" />
          {t('sites.posts.feed')}
          {feed.data.on && feed.data.url ? <Mono className="min-w-0 truncate text-mono-meta text-text-muted">{feed.data.url}</Mono> : null}
        </label>
      ) : null}
      {list.error ? <ReadNotice title={t('sites.list.readError')} error={list.error} /> : null}
      {list.loading ? <Skeleton className="h-row w-full" /> : null}
      {list.data && list.data.posts.length === 0 && status === 'trash' ? <EmptyState icon={Newspaper} title={t('sites.posts.trashEmpty')} /> : null}
      {list.data && list.data.posts.length > 0 ? (
        <div className="overflow-x-auto">
          <Table aria-label={t('sites.posts.title')}>
            <TableHeader>
              <tr>
                <TableHead>{t('sites.posts.postTitle')}</TableHead>
                <TableHead className="w-px whitespace-nowrap">{t('sites.list.status')}</TableHead>
                <TableHead className="hidden md:table-cell">{t('sites.posts.categories')}</TableHead>
                <TableHead className="hidden sm:table-cell">{t('sites.list.updated')}</TableHead>
                <TableHead>
                  <span className="sr-only">{t('sites.list.actions')}</span>
                </TableHead>
              </tr>
            </TableHeader>
            <TableBody>
              {list.data.posts.map((p) => (
                <TableRow key={p.id} data-testid="post-row">
                  <TableCell className="max-w-0">
                    <button type="button" className="block w-full truncate text-start text-body-medium text-text hover:underline disabled:no-underline" disabled={p.deletedAt !== null} onClick={() => onOpen(p.id)} data-testid="post-open">
                      {p.title}
                    </button>
                    {p.status !== 'draft' && p.changed ? <span className="text-caption text-text-muted">{t('sites.posts.unpublishedChanges')}</span> : null}
                  </TableCell>
                  <TableCell className="w-px whitespace-nowrap">
                    <Badge tone={tone(p.status)}>{t(`sites.postStatus.${p.status}` as MessageKey)}</Badge>
                  </TableCell>
                  <TableCell className="hidden md:table-cell">{p.categories.join(', ')}</TableCell>
                  <TableCell className="hidden sm:table-cell">
                    <Mono className="text-mono-meta">{format.dateTime(new Date(p.scheduledFor && p.status === 'scheduled' ? p.scheduledFor : p.updatedAt))}</Mono>
                  </TableCell>
                  <TableCell className="w-10">
                    {p.deletedAt === null ? (
                      <Menu>
                        <MenuTrigger asChild>
                          <Button size="icon-sm" variant="ghost" aria-label={t('sites.list.projectActions', { name: p.title })} data-testid="post-actions">
                            <Icon icon={MoreHorizontal} size="sm" />
                          </Button>
                        </MenuTrigger>
                        <MenuContent>
                          <MenuItem onSelect={() => onOpen(p.id)}>{t('sites.list.open')}</MenuItem>
                          <MenuItem onSelect={() => void publish({ tool: 'sites.blog.posts.publish', input: { id: p.id }, done: () => t(project.live ? 'sites.posts.published' : 'sites.posts.publishedWaiting', { title: p.title }), refresh: PROJECT_READS })} data-testid="post-publish">
                            {p.status === 'draft' ? t('sites.list.publish') : t('sites.project.republish')}
                          </MenuItem>
                          {p.url ? <MenuItem onSelect={() => window.open(p.url ?? '', '_blank', 'noopener')}>{t('sites.posts.openLive')}</MenuItem> : null}
                          <MenuSeparator />
                          <MenuItem className="text-danger" onSelect={() => void act({ tool: 'sites.blog.posts.delete', input: { id: p.id }, done: () => t('sites.posts.deleted', { title: p.title }), refresh: PROJECT_READS })} data-testid="post-delete">
                            {t('sites.list.delete')}
                          </MenuItem>
                        </MenuContent>
                      </Menu>
                    ) : null}
                  </TableCell>
                </TableRow>
              ))}
            </TableBody>
          </Table>
        </div>
      ) : null}
      {list.pager}
      {blanks}
      <NewPostDialog open={dialog === 'new'} project={project} onClose={() => setDialog(null)} onMade={onOpen} />
      <DraftPostsDialog open={dialog === 'ai'} project={project} onClose={() => setDialog(null)} onMade={onOpen} />
      <ImportPostsDialog open={dialog === 'import'} project={project} onClose={() => setDialog(null)} onMade={onOpen} />
    </section>
  );
}

function useOpened(open: boolean, reset: () => void) {
  const [seen, setSeen] = useState(open);
  if (open !== seen) {
    setSeen(open);
    if (open) reset();
  }
}

function NewPostDialog({ open, project, onClose, onMade }: { open: boolean; project: Project; onClose: () => void; onMade: (id: string) => void }) {
  const { t } = useApp();
  const act = useAct();
  const [title, setTitle] = useState('');
  const [error, setError] = useState<ToolCallError | null>(null);
  const [busy, setBusy] = useState(false);
  useOpened(open, () => {
    setTitle('');
    setError(null);
  });
  const submit = async () => {
    setBusy(true);
    const made = await act({
      tool: 'sites.blog.posts.create',
      input: { projectId: project.id, title: title.trim() },
      done: () => t('sites.posts.made'),
      refresh: PROJECT_READS,
      onError: (refused) => {
        setError(refused);
        return true;
      },
    });
    setBusy(false);
    if (made) {
      onClose();
      onMade(made.id);
    }
  };
  return (
    <Dialog open={open} onOpenChange={(next) => (next ? null : onClose())}>
      <DialogContent title={t('sites.posts.new')} closeLabel={t('shell.close')} data-testid="post-create-dialog">
        <form
          className="flex flex-col gap-2"
          onSubmit={(e) => {
            e.preventDefault();
            if (title.trim()) void submit();
          }}
        >
          {error ? <Notice tone="danger" title={t('sites.page.notSaved')} description={error.message} /> : null}
          <FieldRow label={t('sites.posts.postTitle')} htmlFor="post-title-new">
            <Input id="post-title-new" autoFocus readOnly={busy} value={title} onChange={(e) => setTitle(e.target.value)} data-testid="post-title-new" />
          </FieldRow>
          <div className="flex justify-end gap-2 pt-2">
            <Button variant="ghost" onClick={onClose}>
              {t('records.cancel')}
            </Button>
            <Button variant="primary" type="submit" disabled={busy || !title.trim()} data-testid="post-create-submit">
              {t('sites.create.submit')}
            </Button>
          </div>
        </form>
      </DialogContent>
    </Dialog>
  );
}

const MOST_DRAFTS = 10;

function DraftPostsDialog({ open, project, onClose, onMade }: { open: boolean; project: Project; onClose: () => void; onMade: (id: string) => void }) {
  const { t, format } = useApp();
  const api = useApi();
  const act = useAct();
  const [topic, setTopic] = useState('');
  const [keywords, setKeywords] = useState('');
  const [toneOf, setToneOf] = useState('');
  const [count, setCount] = useState(1);
  const [cost, setCost] = useState<Cost | null>(null);
  const [error, setError] = useState<ToolCallError | null>(null);
  const [busy, setBusy] = useState(false);
  useOpened(open, () => {
    setTopic('');
    setKeywords('');
    setToneOf('');
    setCount(1);
    setCost(null);
    setError(null);
  });
  const input = () => {
    const words = keywords.split(',').map((k) => k.trim()).filter(Boolean);
    return { projectId: project.id, topic: topic.trim(), ...(words.length ? { keywords: words } : {}), ...(toneOf.trim() ? { tone: toneOf.trim() } : {}), count };
  };
  const edit = <T,>(set: (value: T) => void) => (value: T) => {
    set(value);
    setCost(null);
  };
  const askCost = async () => {
    setBusy(true);
    setError(null);
    try {
      setCost((await api.call('sites.blog.posts.generate', input())).cost);
    } catch (caught) {
      setError(errorOf(caught));
    } finally {
      setBusy(false);
    }
  };
  const draft = async () => {
    setBusy(true);
    setError(null);
    const made = await act({
      tool: 'sites.blog.posts.generate',
      input: { ...input(), confirm: true },
      done: (out) => t('sites.posts.aiMade', { count: out.posts.length }),
      refresh: PROJECT_READS,
      onError: (refused) => {
        setError(refused);
        return true;
      },
    });
    setBusy(false);
    if (made) {
      onClose();
      const first = made.posts[0];
      if (made.posts.length === 1 && first) onMade(first.id);
    }
  };
  const fieldError = (path: string) => error?.fieldMessage(path) ?? null;
  return (
    <Dialog open={open} onOpenChange={(next) => (next ? null : onClose())}>
      <DialogContent title={t('sites.posts.ai')} closeLabel={t('shell.close')} data-testid="posts-ai-dialog">
        <form
          className="flex flex-col gap-3"
          onSubmit={(e) => {
            e.preventDefault();
            if (!topic.trim() || busy) return;
            void (cost ? draft() : askCost());
          }}
        >
          {error && !fieldError('topic') ? <Notice tone="danger" title={t('sites.posts.aiRefused')} description={error.message} data-testid="posts-ai-error" /> : null}
          <FieldRow label={t('sites.posts.aiTopic')} htmlFor="posts-ai-topic" error={fieldError('topic')}>
            <AiBox id="posts-ai-topic" autoFocus value={topic} onValueChange={edit(setTopic)} placeholder={t('sites.posts.aiTopicHint')} inputTestId="posts-ai-topic" testId="posts-ai" />
          </FieldRow>
          <FieldRow label={t('sites.posts.aiKeywords')} htmlFor="posts-ai-keywords">
            <Input id="posts-ai-keywords" value={keywords} onChange={(e) => edit(setKeywords)(e.target.value)} placeholder={t('sites.posts.aiKeywordsHint')} />
          </FieldRow>
          <FieldRow label={t('sites.posts.aiTone')} htmlFor="posts-ai-tone">
            <Input id="posts-ai-tone" value={toneOf} onChange={(e) => edit(setToneOf)(e.target.value)} placeholder={t('sites.posts.aiToneHint')} />
          </FieldRow>
          <FieldRow label={t('sites.posts.aiCount')} htmlFor="posts-ai-count">
            <Select value={String(count)} onValueChange={(v) => edit(setCount)(Number(v))}>
              <SelectTrigger id="posts-ai-count" data-testid="posts-ai-count">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                {Array.from({ length: MOST_DRAFTS }, (_, i) => i + 1).map((n) => (
                  <SelectItem key={n} value={String(n)}>
                    {format.number(n)}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
          </FieldRow>
          {cost ? <Notice tone="info" title={t('sites.posts.aiCost', { cost: format.micros(cost.amountMicros, cost.currency) })} data-testid="posts-ai-cost" /> : null}
          <div className="flex justify-end gap-2">
            <Button variant="ghost" onClick={onClose}>
              {t('records.cancel')}
            </Button>
            {cost ? (
              <Button variant="primary" type="submit" disabled={!topic.trim() || busy} data-testid="posts-ai-submit">
                {t('sites.posts.aiConfirm')}
              </Button>
            ) : (
              <Button variant="primary" type="submit" disabled={!topic.trim() || busy} data-testid="posts-ai-cost-ask">
                {t('sites.create.aiAsk')}
              </Button>
            )}
          </div>
        </form>
      </DialogContent>
    </Dialog>
  );
}

function ImportPostsDialog({ open, project, onClose, onMade }: { open: boolean; project: Project; onClose: () => void; onMade: (id: string) => void }) {
  const { t } = useApp();
  const act = useAct();
  const [from, setFrom] = useState<'csv' | 'url'>('csv');
  const [file, setFile] = useState<File | null>(null);
  const [url, setUrl] = useState('');
  const [error, setError] = useState<ToolCallError | null>(null);
  const [rejected, setRejected] = useState<{ row: number; reason: string }[]>([]);
  const [busy, setBusy] = useState(false);
  useOpened(open, () => {
    setFrom('csv');
    setFile(null);
    setUrl('');
    setError(null);
    setRejected([]);
  });
  const ready = from === 'csv' ? file !== null : url.trim() !== '';
  const submit = async () => {
    if (!ready) return;
    setBusy(true);
    setError(null);
    const input = from === 'csv' && file ? { projectId: project.id, csvBase64: await fileToBase64(file) } : { projectId: project.id, url: url.trim() };
    const out = await act({
      tool: 'sites.blog.posts.import',
      input,
      done: (data) => t('sites.posts.imported', { count: data.posts.length }),
      refresh: PROJECT_READS,
      onError: (refused) => {
        setError(refused);
        return true;
      },
    });
    setBusy(false);
    if (!out) return;
    const first = out.posts[0];
    if (out.rejected.length > 0) setRejected(out.rejected);
    else {
      onClose();
      if (out.posts.length === 1 && first) onMade(first.id);
    }
  };
  return (
    <Dialog open={open} onOpenChange={(next) => (next ? null : onClose())}>
      <DialogContent title={t('sites.posts.import')} closeLabel={t('shell.close')} data-testid="posts-import-dialog">
        <form
          className="flex flex-col gap-3"
          onSubmit={(e) => {
            e.preventDefault();
            void submit();
          }}
        >
          {error ? <Notice tone="danger" title={t('sites.posts.importRefused')} description={error.message} /> : null}
          {rejected.length > 0 ? (
            <Notice
              tone="warning"
              title={t('sites.posts.importRejected', { count: rejected.length })}
              description={rejected.map((r) => (
                <span key={r.row} className="block">
                  {t('sites.posts.importRow', { row: r.row, reason: r.reason })}
                </span>
              ))}
              data-testid="posts-import-rejected"
            />
          ) : null}
          <FieldRow label={t('sites.posts.importFrom')} htmlFor="posts-import-from">
            <Select value={from} onValueChange={(v) => setFrom(v === 'url' ? 'url' : 'csv')}>
              <SelectTrigger id="posts-import-from" data-testid="posts-import-from">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                <SelectItem value="csv">{t('sites.posts.importCsv')}</SelectItem>
                <SelectItem value="url">{t('sites.posts.importUrl')}</SelectItem>
              </SelectContent>
            </Select>
          </FieldRow>
          {from === 'csv' ? (
            <FileDrop accept=".csv,text/csv" onFiles={(files) => setFile(files[0] ?? null)} text={{ choose: t('sites.posts.importChoose'), hint: t('sites.posts.importCsvHint') }}>
              {file ? <Mono className="text-mono-meta text-text">{file.name}</Mono> : null}
            </FileDrop>
          ) : (
            <FieldRow label={t('sites.posts.importAddress')} htmlFor="posts-import-url">
              <Input id="posts-import-url" type="url" inputMode="url" value={url} onChange={(e) => setUrl(e.target.value)} placeholder={t('sites.create.importPlaceholder')} data-testid="posts-import-url" />
            </FieldRow>
          )}
          <div className="flex justify-end gap-2">
            <Button variant="ghost" onClick={onClose}>
              {rejected.length > 0 ? t('shell.close') : t('records.cancel')}
            </Button>
            <Button variant="primary" type="submit" disabled={!ready || busy} data-testid="posts-import-submit">
              {t('sites.posts.importSubmit')}
            </Button>
          </div>
        </form>
      </DialogContent>
    </Dialog>
  );
}

function PostEditor({ project, id, onClose }: { project: Project; id: string; onClose: () => void }) {
  const { t } = useApp();
  const read = useToolQuery('sites.blog.posts.get', { id });
  const back = (
    <button type="button" className="inline-flex items-center gap-1 self-start text-small text-text-muted hover:text-text" onClick={onClose} data-testid="post-back">
      <Icon icon={ArrowLeft} size="xs" className="rtl:-scale-x-100" />
      {t('sites.posts.title')}
    </button>
  );
  if (read.error && !read.data)
    return (
      <div className="flex flex-col gap-3">
        {back}
        <Notice tone="danger" title={read.error.code === 'not_found' ? t('sites.posts.notFound') : t('sites.list.readError')} description={read.error.message} />
      </div>
    );
  if (!read.data)
    return (
      <div className="flex flex-col gap-3" aria-busy="true">
        {back}
        <Skeleton className="h-8 w-64" />
        <Skeleton className="h-64 w-full" />
      </div>
    );
  return <PostForm project={project} post={read.data} back={back} onClose={onClose} />;
}

interface Fields {
  title: string;
  body: BodyDraft;
  slug: string;
  categories: string;
  author: string;
  description: string;
  image: string;
  canonical: string;
  noindex: boolean;
}

const fieldsOf = (post: Post): Fields => ({
  title: post.title,
  body: draftOf(post.document.body.filter(isNode)),
  slug: post.slug,
  categories: post.categories.join(', '),
  author: post.author ?? '',
  description: post.description ?? '',
  image: post.image ?? '',
  canonical: post.canonical ?? '',
  noindex: post.noindex,
});

function inputOf(fields: Fields) {
  return {
    title: fields.title.trim(),
    document: { format: 1, kind: 'web' as const, body: bodyOf(fields.body) },
    slug: fields.slug.trim(),
    categories: fields.categories.split(',').map((c) => c.trim()).filter(Boolean),
    author: fields.author.trim(),
    description: fields.description.trim(),
    image: fields.image.trim(),
    canonical: fields.canonical.trim() || null,
    noindex: fields.noindex,
  };
}

const FIELD_PATHS = ['title', 'slug', 'canonical', 'at', 'categories', 'author', 'description', 'image'];

function PostForm({ project, post, back, onClose }: { project: Project; post: Post; back: ReactNode; onClose: () => void }) {
  const { t, format, prefs } = useApp();
  const act = useAct();
  const { publish: putLive, dialog: blanks } = usePublish();
  const [fields, setFields] = useState<Fields>(() => fieldsOf(post));
  const [saved, setSaved] = useState(() => JSON.stringify(inputOf(fieldsOf(post))));
  const [at, setAt] = useState(post.scheduledFor);
  const [error, setError] = useState<ToolCallError | null>(null);
  const [picking, setPicking] = useState(false);
  const [busy, setBusy] = useState(false);
  const now = inputOf(fields);
  const dirty = JSON.stringify(now) !== saved;
  const guard = useLeaveGuard(() => dirty, { place: (search) => search['post'] });
  const set = <K extends keyof Fields>(key: K) => (value: Fields[K]) => setFields((f) => ({ ...f, [key]: value }));
  const onError = (refused: ToolCallError) => {
    setError(refused);
    return true;
  };
  const save = async (): Promise<boolean> => {
    if (!dirty) return true;
    const sent = JSON.stringify(now);
    const done = await act({ tool: 'sites.blog.posts.update', input: { id: post.id, ...now }, done: () => t('sites.posts.saved'), refresh: PROJECT_READS, onError });
    if (!done) return false;
    setSaved(sent);
    setError(null);
    return true;
  };
  const publish = async () => {
    setBusy(true);
    if (await save()) {
      const title = now.title || post.title;
      const done = await putLive({
        tool: 'sites.blog.posts.publish',
        input: { id: post.id, ...(at ? { at } : {}) },
        done: () => (at ? t('sites.posts.scheduled', { title }) : t(project.live ? 'sites.posts.published' : 'sites.posts.publishedWaiting', { title })),
        refresh: PROJECT_READS,
        onError,
      });
      if (done) setError(null);
    }
    setBusy(false);
  };
  const publishBlog = async () => {
    setBusy(true);
    await putLive({ tool: 'sites.projects.publish', input: { id: project.id }, done: () => t('sites.posts.published', { title: project.name }), refresh: PROJECT_READS });
    setBusy(false);
  };
  const remove = async () => {
    const done = await act({ tool: 'sites.blog.posts.delete', input: { id: post.id }, done: () => t('sites.posts.deleted', { title: post.title }), refresh: PROJECT_READS });
    if (!done) return;
    guard.release();
    onClose();
  };
  const fieldError = (key: string) => error?.fieldMessage(key) ?? null;
  const bodyProblems = (error?.body.fields ?? []).filter((f) => f.path.startsWith('document'));
  const bodyError = bodyProblems.length > 0 ? bodyProblems.map((f) => f.message).join(' ') : null;
  const general = error && !bodyError && !FIELD_PATHS.some((k) => fieldError(k)) ? error : null;

  return (
    <form
      className="flex flex-col gap-4"
      onSubmit={(e) => {
        e.preventDefault();
        void save();
      }}
      data-testid="post-form"
      data-post-id={post.id}
    >
      {guard.question}
      {blanks}
      <div className="flex flex-col gap-2">
        {back}
        <div className="flex flex-wrap items-center gap-2">
          <Badge tone={tone(post.status)} data-testid="post-status">
            {t(`sites.postStatus.${post.status}` as MessageKey)}
          </Badge>
          {post.status === 'scheduled' && post.scheduledFor ? <Mono className="text-mono-meta text-text-muted">{format.dateTime(new Date(post.scheduledFor))}</Mono> : null}
          {post.status !== 'draft' && post.changed && !dirty ? <span className="text-caption text-text-muted">{t('sites.posts.unpublishedChanges')}</span> : null}
          <div className="ms-auto flex items-center gap-2">
            {post.url ? (
              <Button asChild variant="ghost" size="sm">
                <a href={post.url} target="_blank" rel="noopener noreferrer">
                  <Icon icon={ExternalLink} size="sm" />
                  <span className="sr-only sm:not-sr-only">{t('sites.posts.openLive')}</span>
                </a>
              </Button>
            ) : null}
            <Menu>
              <MenuTrigger asChild>
                <Button size="icon-sm" variant="ghost" aria-label={t('sites.list.projectActions', { name: post.title })} data-testid="post-editor-actions">
                  <Icon icon={MoreHorizontal} size="sm" />
                </Button>
              </MenuTrigger>
              <MenuContent align="end">
                <MenuItem className="text-danger" onSelect={() => void remove()} data-testid="post-editor-delete">
                  {t('sites.list.delete')}
                </MenuItem>
              </MenuContent>
            </Menu>
            <Button type="submit" disabled={!dirty} data-testid="post-save">
              {t('records.save')}
            </Button>
          </div>
        </div>
      </div>
      {general ? <Notice tone="danger" title={t('sites.page.notSaved')} description={general.message} data-testid="post-error" /> : null}
      {post.status !== 'draft' && !project.live ? (
        <Notice
          tone="warning"
          title={t('sites.posts.blogDraft')}
          action={
            <Button size="sm" variant="primary" disabled={busy} onClick={() => void publishBlog()} data-testid="post-publish-blog">
              {t('sites.posts.publishBlog')}
            </Button>
          }
        />
      ) : null}
      <div className="flex flex-col gap-4 xl:flex-row xl:items-start">
        <div className="flex min-w-0 flex-1 flex-col gap-2 rounded-md border border-border bg-surface p-3 md:p-6">
          <textarea
            rows={1}
            aria-label={t('sites.posts.postTitle')}
            placeholder={t('sites.posts.postTitle')}
            className="w-full resize-none rounded-md border border-transparent bg-transparent px-2 py-1 text-title-xl text-text field-sizing-content hover:border-border focus:border-border-strong"
            value={fields.title}
            onChange={(e) => set('title')(e.target.value.replace(/\n/g, ' '))}
            aria-invalid={fieldError('title') ? true : undefined}
            data-testid="post-title"
          />
          {fieldError('title') ? <p className="px-2 text-caption text-danger">{fieldError('title')}</p> : null}
          {bodyError ? <Notice tone="danger" title={t('sites.posts.bodyRefused')} description={bodyError} data-testid="post-body-error" /> : null}
          <PostBody draft={fields.body} onChange={set('body')} />
        </div>
        <div className="flex w-full shrink-0 flex-col gap-4 xl:w-80">
          <Card>
            <div className="flex flex-col gap-2 p-3">
              {post.checks.length > 0 ? <Notice tone="warning" title={t('sites.page.warnings')} description={post.checks.map((c) => c.message).join(' ')} data-testid="post-checks" /> : null}
              <FieldRow label={t('sites.posts.at')} htmlFor="post-at" error={fieldError('at')} className="flex flex-col items-stretch gap-0 py-0">
                <DateTimeInput id="post-at" zone={prefs.timeZone} value={at} onChange={setAt} />
              </FieldRow>
              <Button variant="primary" disabled={busy} onClick={() => void publish()} data-testid="post-publish-now">
                <Icon icon={CalendarClock} size="sm" />
                {at ? t('sites.posts.schedule') : post.status === 'draft' ? t('sites.list.publish') : t('sites.project.republish')}
              </Button>
            </div>
          </Card>
          <Card title={t('sites.posts.details')}>
            <div className="flex flex-col gap-1 p-3">
              <FieldRow label={t('sites.posts.slug')} htmlFor="post-slug" error={fieldError('slug')}>
                <Input id="post-slug" className="font-mono" value={fields.slug} onChange={(e) => set('slug')(e.target.value)} data-testid="post-slug" />
              </FieldRow>
              <FieldRow label={t('sites.posts.categories')} htmlFor="post-categories" error={fieldError('categories')}>
                <Input id="post-categories" value={fields.categories} onChange={(e) => set('categories')(e.target.value)} placeholder={t('sites.posts.categoriesHint')} data-testid="post-categories" />
              </FieldRow>
              <FieldRow label={t('sites.posts.author')} htmlFor="post-author" error={fieldError('author')}>
                <Input id="post-author" value={fields.author} onChange={(e) => set('author')(e.target.value)} />
              </FieldRow>
            </div>
          </Card>
          <Card title={t('sites.page.seo')}>
            <div className="flex flex-col gap-1 p-3">
              <FieldRow label={t('sites.page.seoDescription')} htmlFor="post-description" error={fieldError('description')}>
                <Textarea id="post-description" rows={3} value={fields.description} onChange={(e) => set('description')(e.target.value)} data-testid="post-description" />
              </FieldRow>
              <FieldRow label={t('sites.page.seoImage')} htmlFor="post-image" error={fieldError('image')}>
                <div className="flex items-center gap-2">
                  <Input id="post-image" type="url" value={fields.image} onChange={(e) => set('image')(e.target.value)} />
                  <Button size="icon-sm" aria-label={t('sites.postBody.chooseImage')} onClick={() => setPicking(true)}>
                    <Icon icon={ImagePlus} size="sm" />
                  </Button>
                </div>
              </FieldRow>
              <FieldRow label={t('sites.page.seoCanonical')} htmlFor="post-canonical" error={fieldError('canonical')}>
                <Input id="post-canonical" type="url" value={fields.canonical} onChange={(e) => set('canonical')(e.target.value)} />
              </FieldRow>
              <FieldRow label={t('sites.page.seoHidden')} htmlFor="post-noindex">
                <div className="flex min-h-control items-center">
                  <Switch id="post-noindex" checked={fields.noindex} onCheckedChange={set('noindex')} />
                </div>
              </FieldRow>
            </div>
          </Card>
        </div>
      </div>
      <MediaPicker
        open={picking}
        onOpenChange={setPicking}
        accept="image/*"
        onPick={(files) => {
          const file = files[0];
          if (file) set('image')(file.url);
          setPicking(false);
        }}
      />
    </form>
  );
}
