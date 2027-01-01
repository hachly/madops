// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import {
  Badge,
  Button,
  EmptyState,
  FieldRow,
  Icon,
  Input,
  Mono,
  Notice,
  PageHeader,
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
  Skeleton,
  Switch,
  Table,
  TableBody,
  TableCell,
  TableHead,
  TableHeader,
  TableRow,
} from '@mados/ui';
import { Link, useNavigate, useParams } from '@tanstack/react-router';
import type { Editor as TiptapEditor } from '@tiptap/react';
import { ArrowLeft, BookOpen, ExternalLink, Plus, Search, SearchX, Trash2 } from 'lucide-react';
import { useEffect, useRef, useState } from 'react';
import { useApi, useOptionalApi, useToolQuery } from '../../api/api-context.tsx';
import type { ToolInput } from '../../api/tools.generated.ts';
import { errorOf } from '../../api/tools.ts';
import { useApp } from '../../app-context.tsx';
import { useLeaveGuard } from '../../shared/leave-guard.tsx';
import { ModulePage } from '../../pages/module-page.tsx';
import { useChange } from '../../records/page/side-cards.tsx';
import { editorAdapter, WriteWithAi } from '../../shared/write-with-ai.tsx';
import { IfMay } from '../../shared/may.tsx';
import { useToast } from '../../shell/toasts.tsx';
import { RichText } from './rich-text.tsx';
import { usePagedList } from '../../shared/pages.tsx';

export interface Article {
  id: string;
  title: string;
  body: string;
  category: string | null;
  status: 'draft' | 'published';
  slug: string | null;
  url: string | null;
  publishedAt: string | null;
  updatedAt: string;
  deletedAt: string | null;
}

type StatusView = 'any' | 'draft' | 'published' | 'trash';
const READS = ['help-articles.list', 'help-articles.get'] as const;

function ArticleList({ subAccountId }: { subAccountId: string }) {
  const { t, format } = useApp();
  const navigate = useNavigate();
  const [status, setStatus] = useState<StatusView>('any');
  const [text, setText] = useState('');
  const [query, setQuery] = useState('');
  useEffect(() => {
    const timer = window.setTimeout(() => setQuery(text.trim()), 300);
    return () => window.clearTimeout(timer);
  }, [text]);
  const list = usePagedList('help-articles.list', {
    limit: 100,
    ...(status === 'trash' ? { trash: true } : status === 'any' ? {} : { status }),
    ...(query ? { query } : {}),
  });
  const articles = list.data?.articles ?? [];
  const open = (id: string) => void navigate({ to: '/s/$subAccountId/conversations/articles/$articleId', params: { subAccountId, articleId: id } });

  return (
    <div className="flex h-full min-h-0 flex-col" data-testid="articles-page">
      <div className="flex min-h-0 flex-1 flex-col gap-4 overflow-y-auto p-4 md:p-6">
        <PageHeader
          className="p-0 md:px-0"
          title={t('helpdesk.articles.title')}
          actions={
            <IfMay tool="help-articles.create">
              <Button variant="primary" onClick={() => open('new')} data-testid="article-new">
                <Icon icon={Plus} size="sm" />
                {t('helpdesk.articles.new')}
              </Button>
            </IfMay>
          }
        />
        <div className="flex flex-wrap items-center gap-2">
          <div className="relative w-72">
            <Icon icon={Search} size="sm" className="pointer-events-none absolute start-2.5 top-1/2 -translate-y-1/2 text-text-muted" />
            <Input type="search" className="ps-8" aria-label={t('helpdesk.articles.search')} placeholder={t('helpdesk.articles.search')} value={text} onChange={(e) => setText(e.target.value)} />
          </div>
          <Select value={status} onValueChange={(v) => setStatus(v as StatusView)}>
            <SelectTrigger aria-label={t('helpdesk.articles.status')} className="w-44" data-testid="articles-status">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              <SelectItem value="any">{t('helpdesk.articles.anyStatus')}</SelectItem>
              <SelectItem value="published">{t('helpdesk.article.published')}</SelectItem>
              <SelectItem value="draft">{t('helpdesk.article.draft')}</SelectItem>
              <SelectItem value="trash">{t('helpdesk.articles.trash')}</SelectItem>
            </SelectContent>
          </Select>
        </div>
        {list.error ? (
          <Notice
            tone="danger"
            title={t('helpdesk.articles.error')}
            description={list.error.message}
            action={
              <Button size="sm" onClick={() => void list.refresh()}>
                {t('records.retry')}
              </Button>
            }
          />
        ) : list.loading ? (
          <div className="flex flex-col gap-2">
            {Array.from({ length: 4 }, (_, i) => (
              <Skeleton key={i} className="w-full" />
            ))}
          </div>
        ) : articles.length === 0 ? (
          <EmptyState
            icon={query ? SearchX : BookOpen}
            title={query ? t('helpdesk.articles.none', { q: query }) : t('helpdesk.articles.empty')}
          />
        ) : (
          <Table aria-label={t('helpdesk.articles.title')}>
            <TableHeader>
              <TableRow>
                <TableHead>{t('helpdesk.article.title')}</TableHead>
                <TableHead>{t('helpdesk.article.category')}</TableHead>
                <TableHead>{t('helpdesk.articles.status')}</TableHead>
                <TableHead>{t('helpdesk.articles.updated')}</TableHead>
              </TableRow>
            </TableHeader>
            <TableBody>
              {articles.map((article) => (
                <TableRow
                  key={article.id}
                  tabIndex={status === 'trash' ? undefined : 0}
                  className={status === 'trash' ? '' : 'cursor-pointer'}
                  onClick={() => (status === 'trash' ? undefined : open(article.id))}
                  onKeyDown={(e) => {
                    if (e.key === 'Enter' && status !== 'trash') open(article.id);
                  }}
                  data-testid="article-row"
                >
                  <TableCell className="text-body-medium text-text">{article.title || t('helpdesk.article.untitled')}</TableCell>
                  <TableCell className="text-text-secondary">{article.category ?? ''}</TableCell>
                  <TableCell>
                    <Badge tone={article.status === 'published' ? 'success' : 'neutral'}>{t(article.status === 'published' ? 'helpdesk.article.published' : 'helpdesk.article.draft')}</Badge>
                  </TableCell>
                  <TableCell>
                    <Mono className="text-mono-meta text-text-secondary">{format.dateTime(new Date(article.updatedAt))}</Mono>
                  </TableCell>
                </TableRow>
              ))}
            </TableBody>
          </Table>
        )}
        {list.pager}
      </div>
    </div>
  );
}

function Editor({ subAccountId, article }: { subAccountId: string; article: Article | null }) {
  const { t } = useApp();
  const api = useApi();
  const toast = useToast();
  const change = useChange();
  const navigate = useNavigate();
  const [title, setTitle] = useState(article?.title ?? '');
  const [category, setCategory] = useState(article?.category ?? '');
  const [body, setBody] = useState(article?.body ?? '');
  const bodyEditor = useRef<TiptapEditor | null>(null);
  const [publish, setPublish] = useState(article?.status === 'published');
  const [problem, setProblem] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const changed = title !== (article?.title ?? '') || (category || null) !== (article?.category ?? null) || body !== (article?.body ?? '') || publish !== (article?.status === 'published');
  const dirty = !article || changed;
  const guard = useLeaveGuard(() => changed);

  const save = async () => {
    setProblem(null);
    setBusy(true);
    const input: ToolInput<'help-articles.create'> = { title, body, category: category.trim() || null, status: publish ? 'published' : 'draft' };
    try {
      if (article) {
        const result = await change({ tool: 'help-articles.update', input: { id: article.id, ...input }, done: t('helpdesk.article.saved'), after: () => api.cache.invalidate(...READS), onError: (error) => {
            setProblem(error.message);
            return true;
          },
        });
        if (result) api.cache.set(`help-articles.get ${JSON.stringify({ id: article.id })}`, result);
      } else {
        const made = await api.call('help-articles.create', input);
        api.cache.invalidate(...READS);
        toast({ message: t('helpdesk.article.created') });
        void navigate({ to: '/s/$subAccountId/conversations/articles/$articleId', params: { subAccountId, articleId: made.id }, replace: true, ignoreBlocker: true });
      }
    } catch (error) {
      setProblem(errorOf(error).message);
    } finally {
      setBusy(false);
    }
  };

  const remove = async () => {
    if (!article) return;
    const removed = await change({ tool: 'help-articles.delete', input: { id: article.id }, done: t('helpdesk.article.deleted'), after: () => api.cache.invalidate(...READS) });
    if (removed) void navigate({ to: '/s/$subAccountId/conversations/articles', params: { subAccountId }, ignoreBlocker: true });
  };

  return (
    <div className="flex h-full min-h-0 flex-col" data-testid="article-editor">
      {guard.question}
      <div className="flex items-center justify-between gap-2 border-b border-border px-4 py-2">
        <Button asChild size="sm" variant="ghost">
          <Link to="/s/$subAccountId/conversations/articles" params={{ subAccountId }}>
            <Icon icon={ArrowLeft} size="sm" className="rtl:-scale-x-100" />
            {t('helpdesk.article.back')}
          </Link>
        </Button>
        <div className="flex items-center gap-2">
          {article?.url ? (
            <Button asChild size="sm" variant="ghost">
              <a href={article.url} target="_blank" rel="noreferrer" data-testid="article-public-link">
                <Icon icon={ExternalLink} size="sm" />
                {t('helpdesk.article.view')}
              </a>
            </Button>
          ) : null}
          {article ? (
            <Button size="sm" variant="danger" onClick={() => void remove()} data-testid="article-delete">
              <Icon icon={Trash2} size="sm" />
              {t('helpdesk.article.delete')}
            </Button>
          ) : null}
          <label className="flex items-center gap-2 text-small text-text-secondary">
            <Switch checked={publish} onCheckedChange={setPublish} data-testid="article-publish" />
            {t('helpdesk.article.publish')}
          </label>
          <Button size="sm" variant="primary" disabled={busy || !dirty} onClick={() => void save()} data-testid="article-save">
            {t('records.save')}
          </Button>
        </div>
      </div>
      <div className="flex min-h-0 flex-1 flex-col gap-4 overflow-y-auto p-4 md:p-6">
        <div className="mx-auto flex w-full max-w-3xl flex-col gap-4">
          {problem ? <Notice tone="danger" title={t('helpdesk.article.refused')} description={problem} data-testid="article-problem" /> : null}
          <Input aria-label={t('helpdesk.article.title')} placeholder={t('helpdesk.article.title')} className="h-11 text-title-md" value={title} onChange={(e) => setTitle(e.target.value)} data-testid="article-title" />
          <FieldRow label={t('helpdesk.article.category')} htmlFor="article-category">
            <Input id="article-category" value={category} onChange={(e) => setCategory(e.target.value)} data-testid="article-category" />
          </FieldRow>
          <div className="flex flex-col gap-1.5">
            <div className="flex justify-end">
              <WriteWithAi adapter={editorAdapter(() => bodyEditor.current)} example={t('helpdesk.article.writeAiExample')} place={{ kind: 'help-article' }} testId="article-write-ai" />
            </div>
            <RichText label={t('helpdesk.article.body')} value={body} onChange={setBody} editorRef={bodyEditor} />
          </div>
        </div>
      </div>
    </div>
  );
}

function ArticleView({ subAccountId, articleId }: { subAccountId: string; articleId: string }) {
  const { t } = useApp();
  const read = useToolQuery('help-articles.get', articleId === 'new' ? null : { id: articleId });
  if (articleId === 'new') return <Editor subAccountId={subAccountId} article={null} />;
  if (read.error) {
    return (
      <div className="flex h-full flex-col">
        <EmptyState icon={SearchX} title={t('helpdesk.article.notFound')} description={read.error.code === 'not_found' ? undefined : read.error.message} />
      </div>
    );
  }
  if (!read.data) return <Skeleton className="m-6 w-1/2" />;
  return <Editor key={read.data.id} subAccountId={subAccountId} article={read.data} />;
}

export function ArticlesScreen() {
  const { subAccountId } = useParams({ from: '/s/$subAccountId/conversations/articles' });
  const api = useOptionalApi();
  if (!api) return <ModulePage module="conversations" />;
  return <ArticleList key={subAccountId} subAccountId={subAccountId} />;
}

export function ArticleScreen() {
  const { subAccountId, articleId } = useParams({ from: '/s/$subAccountId/conversations/articles/$articleId' });
  const api = useOptionalApi();
  if (!api) return <ModulePage module="conversations" />;
  return <ArticleView key={articleId} subAccountId={subAccountId} articleId={articleId} />;
}
