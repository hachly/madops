// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, EmptyState, Icon, Input, Notice, Skeleton } from '@mados/ui';
import { Link, useNavigate, useParams, useSearch } from '@tanstack/react-router';
import { ArrowLeft, BookOpen, Search, SearchX } from 'lucide-react';
import { useEffect, useRef, useState, type FormEvent, type ReactNode } from 'react';
import type { ToolOutput } from '../../api/tools.generated.ts';
import { type ToolCallError, errorOf } from '../../api/tools.ts';
import { visitorForLink, type LinkLookup, type VisitorClient } from '../../api/visitor.ts';
import { useApp } from '../../app-context.tsx';
import { pageTitle } from '../../index.ts';
import { useTabTitle } from '../../shared/tab-title.ts';
import { RichTextView } from './rich-text.tsx';

type Home = ToolOutput<'help-centre.home'>;
type Category = Home['categories'][number];
type ArticleRef = Category['articles'][number];

interface CentreRead<T> {
  client: VisitorClient | null;
  data: T | null;
  error: ToolCallError | null;
  retry: () => void;
}

function useCentreRead<T>(slug: string, key: string, read: (client: VisitorClient) => Promise<T>): CentreRead<T> {
  const found = useRef<{ slug: string; client: VisitorClient } | null>(null);
  const ask = useRef(read);
  ask.current = read;
  const [attempt, setAttempt] = useState(0);
  const [state, setState] = useState<{ key: string; attempt: number; client: VisitorClient; data: T | null; error: ToolCallError | null } | null>(null);
  useEffect(() => {
    let live = true;
    const known = found.current !== null && found.current.slug === slug ? found.current.client : null;
    const lookup: Promise<LinkLookup<T>> =
      known === null
        ? visitorForLink(ask.current)
        : ask.current(known).then(
            (data): LinkLookup<T> => ({ client: known, data, error: null }),
            (caught: unknown): LinkLookup<T> => ({ client: known, data: null, error: errorOf(caught) }),
          );
    void lookup.then((out) => {
      if (!live) return;
      if (out.error === null) found.current = { slug, client: out.client };
      setState({ key, attempt, client: out.client, data: out.data, error: out.error });
    });
    return () => {
      live = false;
    };
  }, [slug, key, attempt]);
  const current = state !== null && state.key === key && state.attempt === attempt ? state : null;
  return { client: current?.client ?? null, data: current?.data ?? null, error: current?.error ?? null, retry: () => setAttempt((n) => n + 1) };
}

function withPage(shown: readonly Category[], next: readonly Category[]): Category[] {
  const out = shown.map((group) => ({ name: group.name, articles: group.articles }));
  for (const group of next) {
    const same = out.find((c) => (c.name === null || group.name === null ? c.name === group.name : c.name.toLowerCase() === group.name.toLowerCase()));
    if (same) same.articles = same.articles.concat(group.articles);
    else out.push({ name: group.name, articles: group.articles });
  }
  return out;
}

function CentreFrame({ slug, name, query = '', titled, children }: { slug: string; name: string | null; query?: string; titled: boolean; children: ReactNode }) {
  const { t } = useApp();
  const navigate = useNavigate();
  const [text, setText] = useState(query);
  const [seen, setSeen] = useState(query);
  if (query !== seen) {
    setSeen(query);
    setText(query);
  }
  const search = (e: FormEvent) => {
    e.preventDefault();
    const q = text.trim();
    void navigate({ to: '/help/$slug', params: { slug }, search: q ? { q } : {} });
  };
  const Name = titled ? 'h1' : 'p';
  return (
    <div className="min-h-dvh bg-bg" data-testid="help-centre">
      <header className="border-b border-border bg-surface">
        <div className="mx-auto flex max-w-3xl flex-col gap-4 px-4 py-8">
          {name === null ? (
            <Skeleton className="h-8 w-56" />
          ) : (
            <Name className="text-title-lg text-text">
              <Link to="/help/$slug" params={{ slug }} search={{}} data-testid="help-centre-name">
                {name}
              </Link>
            </Name>
          )}
          <form role="search" className="flex gap-2" onSubmit={search}>
            <div className="relative flex-1">
              <Icon icon={Search} size="sm" className="pointer-events-none absolute start-2.5 top-1/2 -translate-y-1/2 text-text-muted" />
              <Input
                type="search"
                className="ps-8"
                aria-label={t('helpdesk.centre.search')}
                placeholder={t('helpdesk.centre.search')}
                value={text}
                onChange={(e) => setText(e.target.value)}
                data-testid="help-centre-search"
              />
            </div>
            <Button type="submit">{t('helpdesk.centre.searchSubmit')}</Button>
          </form>
        </div>
      </header>
      <main className="mx-auto flex max-w-3xl flex-col gap-6 px-4 py-8">{children}</main>
    </div>
  );
}

function NotHere({ title }: { title: string }) {
  return (
    <main className="flex min-h-dvh items-center justify-center bg-bg px-4" data-testid="help-centre-not-found">
      <EmptyState icon={SearchX} title={title} />
    </main>
  );
}

function Loading() {
  return (
    <div className="flex flex-col gap-3" aria-busy="true">
      <Skeleton className="h-6 w-48" />
      <Skeleton className="h-24 w-full" />
      <Skeleton className="h-24 w-full" />
    </div>
  );
}

function ReadFailed({ error, retry }: { error: ToolCallError; retry: () => void }) {
  const { t } = useApp();
  return (
    <Notice
      tone="danger"
      title={t('helpdesk.centre.error')}
      description={error.message}
      action={
        <Button size="sm" onClick={retry}>
          {t('records.retry')}
        </Button>
      }
    />
  );
}

function ArticleList({ slug, articles }: { slug: string; articles: readonly ArticleRef[] }) {
  return (
    <ul className="flex flex-col divide-y divide-border rounded-lg border border-border bg-surface">
      {articles
        .filter((a) => a.slug !== '')
        .map((a) => (
          <li key={a.slug}>
            <Link to="/help/$slug/$article" params={{ slug, article: a.slug }} className="flex flex-col gap-1 px-4 py-3 hover:bg-surface-subtle" data-testid="help-centre-article">
              <span className="text-body-medium text-text">{a.title}</span>
              {a.excerpt ? <span className="line-clamp-2 text-small text-text-muted">{a.excerpt}</span> : null}
            </Link>
          </li>
        ))}
    </ul>
  );
}

export function HelpCentreScreen() {
  const { t } = useApp();
  const { slug } = useParams({ from: '/help/$slug' });
  const { q } = useSearch({ from: '/help/$slug' });
  const query = q?.trim() ?? '';
  const key = `${slug}\n${query}`;
  const read = useCentreRead(slug, key, (client) => client.call('help-centre.home', { centre: slug, ...(query ? { query } : {}) }));
  const [pages, setPages] = useState<{ key: string; categories: Category[]; cursor: string | null } | null>(null);
  const [busy, setBusy] = useState(false);
  const [moreError, setMoreError] = useState<string | null>(null);
  const home = read.data;
  useTabTitle(home?.name);
  const shown = pages !== null && pages.key === key ? pages : home ? { key, categories: home.categories, cursor: home.cursor } : null;

  const more = async () => {
    if (!read.client || !shown?.cursor) return;
    setBusy(true);
    setMoreError(null);
    try {
      const next = await read.client.call('help-centre.home', { centre: slug, cursor: shown.cursor });
      setPages({ key, categories: withPage(shown.categories, next.categories), cursor: next.cursor });
    } catch (caught) {
      setMoreError(errorOf(caught).message);
    }
    setBusy(false);
  };

  if (read.error?.code === 'not_found') return <NotHere title={t('helpdesk.centre.notFound')} />;
  const named = shown !== null && shown.categories.some((group) => group.name !== null);
  return (
    <CentreFrame slug={slug} name={home?.name ?? null} query={query} titled>
      {read.error ? <ReadFailed error={read.error} retry={read.retry} /> : null}
      {home === null && read.error === null ? <Loading /> : null}
      {home !== null && query !== '' ? (
        <section className="flex flex-col gap-3" data-testid="help-centre-results">
          <Link to="/help/$slug" params={{ slug }} search={{}} className="self-end text-small text-text-accent underline">
            {t('helpdesk.centre.all')}
          </Link>
          {(home.results ?? []).length === 0 ? (
            <EmptyState icon={SearchX} title={t('helpdesk.centre.noResults', { q: query })} />
          ) : (
            <ArticleList slug={slug} articles={home.results ?? []} />
          )}
        </section>
      ) : null}
      {shown !== null && query === '' ? (
        shown.categories.length === 0 ? (
          <EmptyState icon={BookOpen} title={t('helpdesk.centre.empty')} />
        ) : (
          <>
            {shown.categories.map((group) => (
              <section key={group.name === null ? 'none' : `named-${group.name}`} className="flex flex-col gap-2">
                {named ? <h2 className="text-title-sm text-text">{group.name ?? t('helpdesk.centre.otherArticles')}</h2> : null}
                <ArticleList slug={slug} articles={group.articles} />
              </section>
            ))}
            {moreError ? <Notice tone="danger" title={t('helpdesk.centre.error')} description={moreError} /> : null}
            {shown.cursor ? (
              <Button className="self-center" onClick={() => void more()} disabled={busy} data-testid="help-centre-more">
                {t('helpdesk.centre.more')}
              </Button>
            ) : null}
          </>
        )
      ) : null}
    </CentreFrame>
  );
}

export function HelpArticleScreen() {
  const { t, format } = useApp();
  const { slug, article } = useParams({ from: '/help/$slug/$article' });
  const read = useCentreRead(slug, `${slug}\n${article}`, async (client) => {
    const [found, home] = await Promise.all([
      client.call('help-centre.articles.get', { centre: slug, article }).catch((caught: unknown) => {
        if (errorOf(caught).code === 'not_found') return null;
        throw caught;
      }),
      client.call('help-centre.home', { centre: slug, limit: 1 }),
    ]);
    return { article: found, name: home.name };
  });
  const shown = read.data;
  useTabTitle(shown ? pageTitle(shown.article?.title ?? '', shown.name) : null);
  if (read.error?.code === 'not_found') return <NotHere title={t('helpdesk.centre.notFound')} />;
  return (
    <CentreFrame slug={slug} name={shown?.name ?? null} titled={false}>
      <Link to="/help/$slug" params={{ slug }} search={{}} className="inline-flex items-center gap-1 self-start text-small text-text-accent" data-testid="help-centre-back">
        <Icon icon={ArrowLeft} size="sm" className="rtl:-scale-x-100" />
        {t('helpdesk.centre.all')}
      </Link>
      {read.error ? <ReadFailed error={read.error} retry={read.retry} /> : null}
      {shown === null && read.error === null ? <Loading /> : null}
      {shown?.article === null ? <EmptyState icon={SearchX} title={t('helpdesk.article.notFound')} data-testid="help-centre-article-missing" /> : null}
      {shown?.article ? (
        <article className="flex flex-col gap-4" data-testid="help-centre-article-page">
          <header className="flex flex-col gap-1">
            {shown.article.category ? <p className="text-small text-text-muted">{shown.article.category}</p> : null}
            <h1 className="text-title-lg text-text">{shown.article.title}</h1>
            <p className="text-small text-text-muted">{t('helpdesk.centre.updated', { date: format.date(new Date(shown.article.updatedAt)) })}</p>
          </header>
          <RichTextView html={shown.article.body} label={shown.article.title} />
        </article>
      ) : null}
    </CentreFrame>
  );
}
