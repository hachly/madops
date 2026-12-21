// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Icon, Notice, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Skeleton } from '@mados/ui';
import { Link, useNavigate, useParams, useSearch } from '@tanstack/react-router';
import { ArrowLeft, Files } from 'lucide-react';
import { useCallback, useEffect, useRef, useState } from 'react';
import { useApi, useOptionalApi, useToolQuery } from '../../api/api-context.tsx';
import type { ToolCallError } from '../../api/tools.ts';
import { useApp } from '../../app-context.tsx';
import { errorOf } from '../../money/common.tsx';
import { ModulePage } from '../../pages/module-page.tsx';
import { ProjectActions } from '../project/actions.tsx';
import type { EditorSession, Project } from '../types.ts';
import { type EditorSearch } from '../search.ts';
import { PagesSheet, type ProjectRead } from './pages-sheet.tsx';
import { isStudioType } from '../search.ts';
import { CanvasEditor } from './canvas-editor.tsx';
import { PROJECT_READS } from '../common.tsx';

function uiCss(): string {
  const kept: string[] = [];
  if (typeof CSSLayerBlockRule === 'undefined' || typeof CSSLayerStatementRule === 'undefined' || typeof CSSPropertyRule === 'undefined') return '';
  const tokens = /(^|,)\s*(:root|\.light|\.dark|\[data-density)/;
  for (const sheet of Array.from(document.styleSheets)) {
    let rules: CSSRuleList;
    try {
      rules = sheet.cssRules;
    } catch {
      continue;
    }
    for (const rule of Array.from(rules)) {
      if (rule instanceof CSSLayerStatementRule) kept.push(rule.cssText);
      else if (rule instanceof CSSLayerBlockRule && ['theme', 'properties', 'utilities'].includes(rule.name)) kept.push(rule.cssText);
      else if (rule instanceof CSSPropertyRule) kept.push(rule.cssText);
      else if (rule instanceof CSSStyleRule && tokens.test(rule.selectorText)) kept.push(rule.cssText);
    }
  }
  return kept.join('\n');
}

const themeNow = (): 'light' | 'dark' => (document.documentElement.classList.contains('dark') ? 'dark' : 'light');

export function EditorScreen() {
  const { subAccountId, projectId } = useParams({ strict: false });
  const api = useOptionalApi();
  if (!api || !subAccountId || !projectId) return <ModulePage module="sites" />;
  return <EditorLoader key={`${subAccountId} ${projectId}`} subAccountId={subAccountId} projectId={projectId} />;
}

function EditorLoader({ subAccountId, projectId }: { subAccountId: string; projectId: string }) {
  const { t } = useApp();
  const search: EditorSearch = useSearch({ strict: false });
  const read = useToolQuery('sites.projects.get', { id: projectId });
  if (read.error && !read.data) return <Notice className="m-6" tone="danger" title={t('sites.project.notFound')} description={read.error.message} data-testid="editor-error" />;
  if (!read.data)
    return (
      <div className="flex flex-col gap-3 p-6" aria-busy="true">
        <Skeleton className="h-8 w-64" />
        <Skeleton className="h-96 w-full" />
      </div>
    );
  if (search.version && (search.version !== read.data.version || (search.page && !read.data.pages.some((page) => page.id === search.page)))) {
    return <SavedResult subAccountId={subAccountId} project={read.data} version={search.version} page={search.page} />;
  }
  const pageId = read.data.pages.some((p) => p.id === search.page) ? (search.page as string) : (read.data.pages[0]?.id ?? '');
  if (!search.legacy) return <CanvasEditor key={pageId + (search.work ?? '')} linked={search.work} run={search.run} subAccountId={subAccountId} project={read.data} pageId={pageId} read={read} />;
  return <EditorView key={pageId} project={read.data} read={read} pageId={pageId} subAccountId={subAccountId} />;
}

function SavedResult({ subAccountId, project, version, page }: { subAccountId: string; project: Project; version: number; page: string | undefined }) {
  const { t } = useApp();
  const preview = useToolQuery('sites.previews.create', { projectId: project.id, version, ...(page ? { pageId: page } : {}) });
  return (
    <div className="flex h-full flex-col">
      <header className="flex items-center justify-between gap-2 border-b border-border p-3">
        <span className="truncate text-body-medium">{project.name} · {t('sites.versions.number', { version })}</span>
        <Link to="/s/$subAccountId/sites/$projectId/editor" params={{ subAccountId, projectId: project.id }} search={page && project.pages.some((item) => item.id === page) ? { page } : {}} className="shrink-0 text-body-medium text-accent">
          {t('sites.editor.newer', { version: project.version })}
        </Link>
      </header>
      {preview.error ? <Notice tone="danger" title={t('sites.editor.openFailed')} description={preview.error.message} /> : null}
      {preview.data ? <iframe className="w-full flex-1 border-0" sandbox="allow-scripts" title={t('sites.project.preview')} src={preview.data.url} /> : preview.loading ? <Skeleton className="h-96" /> : null}
    </div>
  );
}

function EditorView({ project, pageId, subAccountId, read }: { project: Project; pageId: string; subAccountId: string; read: ProjectRead }) {
  const { t } = useApp();
  const api = useApi();
  const navigate = useNavigate();
  const frame = useRef<HTMLIFrameElement>(null);
  const listening = useRef<string | null>(null);
  const [session, setSession] = useState<EditorSession | null>(null);
  const [error, setError] = useState<ToolCallError | null>(null);
  const [status, setStatus] = useState('');

  const [opening, setOpening] = useState(0);
  const [pagesOpen, setPagesOpen] = useState(false);
  useEffect(() => {
    let closed = false;
    let token: string | null = null;
    const close = () => {
      if (token !== null) void api.call('sites.editor.close', { token }, { keepalive: true }).catch(() => undefined);
      token = null;
    };
    const onShow = (event: PageTransitionEvent) => {
      if (event.persisted) setOpening((n) => n + 1);
    };
    window.addEventListener('pagehide', close);
    window.addEventListener('pageshow', onShow);
    api.call('sites.editor.open', { projectId: project.id, pageId }).then(
      (opened) => {
        token = opened.token;
        if (closed) close();
        else setSession(opened);
      },
      (caught: unknown) => {
        if (!closed) setError(errorOf(caught));
      },
    );
    return () => {
      closed = true;
      window.removeEventListener('pagehide', close);
      window.removeEventListener('pageshow', onShow);
      close();
    };
  }, [api, project.id, pageId, opening]);

  const pagesWritten = useRef(-1);
  const onGeneration = useCallback(
    (raw: unknown, origin: string) => {
      const data = raw as { type?: unknown; id?: unknown; action?: unknown; generationId?: unknown; done?: unknown; status?: unknown };
      if (data.type === 'mados-editor-generation') {
        const done = typeof data.done === 'number' ? data.done : -1;
        if (done !== pagesWritten.current || data.status !== 'running') {
          pagesWritten.current = done;
          api.cache.invalidate('sites.projects.get', 'sites.projects.list', 'sites.generations.list');
        }
        return;
      }
      const action = data.action === 'retry' ? 'sites.generations.retry' : data.action === 'discard' ? 'sites.generations.discard' : null;
      if (!action || typeof data.id !== 'string') return;
      const reply = (answer: { ok: boolean; message?: string }) => frame.current?.contentWindow?.postMessage({ type: 'mados-editor-generation-acted', id: data.id, ...answer }, origin);
      void (async () => {
        try {
          const generationId = typeof data.generationId === 'string' ? data.generationId : (await api.call('sites.generations.list', {})).generations.find((g) => g.projectId === project.id)?.id;
          if (!generationId) return reply({ ok: false, message: t('sites.editor.generationGone') });
          await api.change(action, { id: generationId });
          api.cache.invalidate(...PROJECT_READS, 'sites.generations.list', 'sites.generations.get');
          reply({ ok: true });
          if (action === 'sites.generations.discard') {
            const kept = await api.call('sites.projects.get', { id: project.id }).then(
              () => true,
              () => false,
            );
            if (!kept) void navigate({ to: '/s/$subAccountId/sites/studio', params: { subAccountId }, search: isStudioType(project.type) ? { type: project.type } : {} });
          }
        } catch (caught) {
          reply({ ok: false, message: errorOf(caught).message });
        }
      })();
    },
    [api, project.id, project.type, navigate, subAccountId, t],
  );

  useEffect(() => {
    if (!session) return;
    const origin = new URL(session.url).origin;
    const onMessage = (event: MessageEvent<unknown>) => {
      if (event.origin !== origin || event.source !== frame.current?.contentWindow) return;
      const data = event.data as { type?: unknown; status?: unknown };
      if (data.type === 'mados-editor-status' && typeof data.status === 'string') {
        listening.current = session.token;
        setStatus(data.status.slice(0, 300));
        return;
      }
      if (data.type === 'mados-editor-generation' || data.type === 'mados-editor-generation-act') {
        onGeneration(event.data, origin);
        return;
      }
      if (data.type !== 'mados-editor-ready') return;
      frame.current?.contentWindow?.postMessage(
        { type: 'mados-editor-init', token: session.token, api: `${window.location.origin}/api`, subAccountId: api.subAccountId, projectId: project.id, pageId: session.pageId, mode: session.mode, parts: session.parts, theme: themeNow(), uiCss: uiCss(), pages: project.pages.map((p) => ({ id: p.id, name: p.name, path: p.path })) },
        origin,
      );
    };
    window.addEventListener('message', onMessage);
    const themes = new MutationObserver(() => frame.current?.contentWindow?.postMessage({ type: 'mados-editor-theme', theme: themeNow() }, origin));
    themes.observe(document.documentElement, { attributes: true, attributeFilter: ['class'] });
    return () => {
      window.removeEventListener('message', onMessage);
      themes.disconnect();
    };
  }, [session, api.subAccountId, project.id, project.pages, onGeneration]);

  const saveFirst = useCallback(
    () =>
      new Promise<void>((resolve) => {
        const win = frame.current?.contentWindow;
        if (!win || !session || session.mode !== 'edit' || listening.current !== session.token) return resolve();
        const origin = new URL(session.url).origin;
        const id = crypto.randomUUID();
        const done = () => {
          window.removeEventListener('message', heard);
          window.clearTimeout(timer);
          resolve();
        };
        const heard = (event: MessageEvent<unknown>) => {
          const data = event.data as { type?: unknown; id?: unknown };
          if (event.origin === origin && event.source === win && data.type === 'mados-editor-flushed' && data.id === id) done();
        };
        const timer = window.setTimeout(done, 10_000);
        window.addEventListener('message', heard);
        win.postMessage({ type: 'mados-editor-flush', id }, origin);
      }),
    [session],
  );

  useEffect(() => () => api.cache.invalidate('sites.projects.get', 'sites.projects.list', 'sites.versions.list'), [api]);

  const page = project.pages.find((p) => p.id === pageId);
  return (
    <div className="flex h-dvh min-h-0 flex-col bg-surface" data-testid="site-editor">
      <div className="flex flex-wrap items-center gap-2 border-b border-border px-3 py-2">
        <Button asChild variant="ghost" size="sm">
          <Link to="/s/$subAccountId/sites/$projectId" params={{ subAccountId, projectId: project.id }} search={{ page: pageId }} data-testid="editor-back">
            <Icon icon={ArrowLeft} size="sm" className="rtl:-scale-x-100" />
            <span className="sr-only sm:not-sr-only">{project.name}</span>
          </Link>
        </Button>
        <Select value={pageId} onValueChange={(next) => void navigate({ to: '/s/$subAccountId/sites/$projectId/editor', params: { subAccountId, projectId: project.id }, search: { page: next, legacy: true } })}>
          <SelectTrigger className="w-48" aria-label={t('sites.editor.page')} data-testid="editor-page-picker">
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            {project.pages.map((p) => (
              <SelectItem key={p.id} value={p.id}>
                {p.name}
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
        <Button variant="ghost" size="sm" onClick={() => setPagesOpen(true)} data-testid="editor-pages-open">
          <Icon icon={Files} size="sm" />
          <span className="sr-only sm:not-sr-only">{project.type === 'funnel' ? t('sites.project.steps') : t('sites.project.pages')}</span>
        </Button>
        <PagesSheet
          open={pagesOpen}
          read={read}
          saveFirst={saveFirst}
          onOpenChange={setPagesOpen}
          project={project}
          pageId={pageId}
          onOpen={(next) => {
            setPagesOpen(false);
            void navigate({ to: '/s/$subAccountId/sites/$projectId/editor', params: { subAccountId, projectId: project.id }, search: { page: next, legacy: true } });
          }}
          onChanged={() => {
            void navigate({ to: '/s/$subAccountId/sites/$projectId/editor', params: { subAccountId, projectId: project.id }, search: { page: pageId, legacy: true }, replace: true });
            setOpening((n) => n + 1);
          }}
        />
        {status ? (
          <span className={`max-w-80 truncate text-small ${/^(Not |The page could not|Styles not)/.test(status) ? 'text-danger' : 'text-text-muted'}`} role="status" title={status} data-testid="editor-status">
            {status}
          </span>
        ) : null}
        <div className="ms-auto flex items-center gap-2">
          <ProjectActions project={project} pageId={pageId} beforeBuild={saveFirst} />
        </div>
      </div>
      {session?.lockedBy ? (
        <Notice className="m-3" tone="warning" title={t('sites.editor.lockedTitle', { name: session.lockedBy.name })} data-testid="editor-locked" />
      ) : null}
      {session && session.mode === 'read-only' && !session.lockedBy ? (
        <Notice className="m-3" tone="info" title={t('sites.editor.viewOnlyDescription')} data-testid="editor-view-only" />
      ) : null}
      {error ? <Notice className="m-3" tone="danger" title={t('sites.editor.openFailed')} description={error.message} data-testid="editor-open-error" /> : null}
      <div className="relative min-h-0 flex-1 bg-surface-subtle">
        {session ? (
          <iframe
            key={session.token}
            ref={frame}
            src={session.url}
            title={t('sites.editor.frameTitle', { name: page?.name ?? project.name })}
            className="absolute inset-0 size-full border-0 bg-surface"
            allow="clipboard-write"
            referrerPolicy="no-referrer"
            data-testid="editor-frame"
          />
        ) : error ? null : (
          <div className="flex h-full items-center justify-center p-6" aria-busy="true">
            <Skeleton className="h-96 w-full max-w-3xl" />
          </div>
        )}
      </div>
    </div>
  );
}
