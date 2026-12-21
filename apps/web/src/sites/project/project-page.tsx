// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, Icon, Mono, Notice, PageHeader, Skeleton } from '@mados/ui';
import { useNavigate, useParams, useSearch } from '@tanstack/react-router';
import { ArrowLeft, Blocks, ChartColumn, ChartNoAxesCombined, Code, Cookie, GitBranch, Languages, CornerDownRight, Database, ExternalLink, FileText, Globe, History, Newspaper, Package, Palette, Plus, SearchCheck, Video, type LucideIcon } from 'lucide-react';
import { useEffect, useState, type ReactNode } from 'react';
import { useOptionalApi, useToolQuery } from '../../api/api-context.tsx';
import { useApp } from '../../app-context.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { ModulePage } from '../../pages/module-page.tsx';
import { Unparked, useParked } from '../../shell/parked.tsx';
import { BackToList, StatusBadge } from '../common.tsx';
import { FormProject } from '../forms/form-page.tsx';
import { FORM_TYPES, type Project } from '../types.ts';
import { ProjectTitle } from '../projects/rename.tsx';
import { UploadSite } from '../projects/upload.tsx';
import { ProjectActions } from './actions.tsx';
import { BlocksPart } from './blocks.tsx';
import { ConsentPart } from './consent-part.tsx';
import { GitPart } from './git.tsx';
import { LanguagesPart } from './languages.tsx';
import { AddPageDialog, PageDetail } from './page-detail.tsx';
import { AnalyticsPart, CodePart, DomainPart, RedirectsPart, SeoPart, StylesPart } from './site-parts.tsx';
import { PostsPart } from './posts.tsx';
import { BackendPart, WebinarPart } from './type-parts.tsx';
import { StorePart } from './store-part.tsx';
import { FunnelStats } from './funnel-stats.tsx';
import { Versions } from './versions.tsx';
import { type ProjectSearch, type ProjectView } from '../search.ts';

const PARTS: readonly { view: Exclude<ProjectView, 'page'>; icon: LucideIcon; label: MessageKey; types?: readonly Project['type'][] }[] = [
  { view: 'posts', icon: Newspaper, label: 'sites.posts.title', types: ['blog'] },
  { view: 'webinar', icon: Video, label: 'sites.webinar.title', types: ['webinar'] },
  { view: 'store', icon: Package, label: 'sites.store.title', types: ['store'] },
  { view: 'stats', icon: ChartNoAxesCombined, label: 'sites.stats.title', types: ['funnel'] },
  { view: 'analytics', icon: ChartColumn, label: 'sites.analytics.title' },
  { view: 'domain', icon: Globe, label: 'sites.domain.title' },
  { view: 'styles', icon: Palette, label: 'sites.styles.title' },
  { view: 'code', icon: Code, label: 'sites.code.title' },
  { view: 'consent', icon: Cookie, label: 'sites.consent.title' },
  { view: 'languages', icon: Languages, label: 'sites.languages.title' },
  { view: 'blocks', icon: Blocks, label: 'sites.blocks.title' },
  { view: 'git', icon: GitBranch, label: 'sites.git.title' },
  { view: 'redirects', icon: CornerDownRight, label: 'sites.redirects.title' },
  { view: 'seo', icon: SearchCheck, label: 'sites.seo.title' },
  { view: 'backend', icon: Database, label: 'sites.backend.title' },
  { view: 'versions', icon: History, label: 'sites.versions.title' },
];

export function ProjectScreen() {
  const { subAccountId, projectId } = useParams({ strict: false });
  const api = useOptionalApi();
  if (!api || !subAccountId || !projectId) return <ModulePage module="sites" />;
  return <ProjectLoader key={`${subAccountId} ${projectId}`} subAccountId={subAccountId} projectId={projectId} />;
}

function ProjectLoader({ subAccountId, projectId }: { subAccountId: string; projectId: string }) {
  const { t } = useApp();
  const read = useToolQuery('sites.projects.get', { id: projectId });
  const navigate = useNavigate();
  const search: ProjectSearch = useSearch({ strict: false });
  const type = read.data?.type;
  useEffect(() => {
    if (type !== undefined && search.type !== type) void navigate({ to: '/s/$subAccountId/sites/$projectId', params: { subAccountId, projectId }, search: { ...search, type }, replace: true });
  }, [type, search, navigate, subAccountId, projectId]);
  if (read.error && !read.data)
    return (
      <div className="flex flex-col gap-4 p-6">
        <BackToList subAccountId={subAccountId} />
        <Notice
          tone="danger"
          title={read.error.code === 'not_found' ? t('sites.project.notFound') : t('sites.list.readError')}
          description={read.error.message}
          data-testid="project-read-error"
        />
      </div>
    );
  if (!read.data)
    return (
      <div className="flex flex-col gap-3 p-6" aria-busy="true">
        <Skeleton className="h-8 w-64" />
        <Skeleton className="h-row w-full" />
        <Skeleton className="h-row w-full" />
      </div>
    );
  if (FORM_TYPES.includes(read.data.type)) return <FormProject project={read.data} subAccountId={subAccountId} />;
  return <ProjectView project={read.data} subAccountId={subAccountId} />;
}

function ProjectView({ project, subAccountId }: { project: Project; subAccountId: string }) {
  const { t } = useApp();
  const navigate = useNavigate();
  const search: ProjectSearch = useSearch({ strict: false });
  const [adding, setAdding] = useState(false);
  const backendParked = useParked('app-backends') === true;
  const chosen = search.page !== undefined || search.view !== undefined;
  const uploaded = project.source === 'static';
  const parts = PARTS.filter((part) => (uploaded ? ['domain', 'versions', 'analytics', 'consent'].includes(part.view) : !part.types || part.types.includes(project.type)) && !(part.view === 'backend' && backendParked && search.view !== 'backend'));
  const view: ProjectView = parts.find((part) => part.view === search.view)?.view ?? (uploaded ? 'domain' : 'page');
  const page = project.pages.find((p) => p.id === search.page) ?? project.pages[0] ?? null;
  const go = (next: ProjectSearch) => void navigate({ to: '/s/$subAccountId/sites/$projectId', params: { subAccountId, projectId: project.id }, search: { ...next, type: project.type } });
  const steps = project.type === 'funnel';
  const address = project.domain ?? (project.live ? new URL(project.live.url).host : null);
  const writing = view === 'posts' && search.post !== undefined;

  return (
    <div className="flex min-h-full flex-col" data-testid="project-page" data-project-id={project.id}>
      <div className="px-4 pt-3 md:px-6">
        <BackToList subAccountId={subAccountId} type={project.type} />
      </div>
      <PageHeader
        className="flex-wrap"
        title={<ProjectTitle project={project} />}
        description={
          <span className="flex flex-wrap items-center gap-2">
            <StatusBadge status={project.status} />
            {project.live && address ? (
              <a href={project.live.url} target="_blank" rel="noopener noreferrer" className="inline-flex items-center gap-1 hover:text-text hover:underline">
                <Mono className="text-mono-meta">{address}</Mono>
                <Icon icon={ExternalLink} size="xs" />
              </a>
            ) : null}
          </span>
        }
        actions={<>{uploaded ? <UploadSite subAccountId={subAccountId} project={project} /> : null}<ProjectActions project={project} {...(view === 'page' && page ? { pageId: page.id } : {})} /></>}
      />
      {project.notes.length > 0 ? (
        <div className="px-4 pt-3 md:px-6">
          <Notice tone="warning" title={t('sites.project.notes')} description={project.notes.join(' ')} data-testid="project-notes" />
        </div>
      ) : null}
      {project.live?.sendLimit ? (
        <div className="px-4 pt-3 md:px-6">
          <Notice tone="info" title={t('sites.project.agentPublished')} description={t('sites.project.agentPublishedDescription')} />
        </div>
      ) : null}
      <div className="flex min-h-0 flex-1 flex-col md:flex-row">
        <aside className={`${writing ? 'hidden' : chosen ? 'hidden md:flex' : 'flex'} w-full shrink-0 flex-col gap-4 border-border p-4 md:w-72 md:border-e`} aria-label={t(uploaded ? 'module.settings' : 'sites.project.parts')}>
          {uploaded ? null : <nav className="flex flex-col gap-1" aria-label={steps ? t('sites.project.steps') : t('sites.project.pages')}>
            <div className="flex items-center justify-between px-2 pb-1">
              <h2 className="text-caption-medium text-text-muted">{steps ? t('sites.project.steps') : t('sites.project.pages')}</h2>
              <Button size="icon-sm" variant="ghost" aria-label={steps ? t('sites.page.addStep') : t('sites.page.add')} onClick={() => setAdding(true)} data-testid="add-page">
                <Icon icon={Plus} size="sm" />
              </Button>
            </div>
            <ol className="flex flex-col gap-0.5" data-testid="page-list">
              {project.pages.map((p, i) => (
                <li key={p.id}>
                  <PartButton current={view === 'page' && page?.id === p.id} onClick={() => go({ page: p.id })} testId="page-item">
                    {steps ? <Mono className="w-5 shrink-0 text-mono-meta text-text-muted">{i + 1}</Mono> : <Icon icon={FileText} size="sm" className="shrink-0 text-text-muted" />}
                    <span className="flex min-w-0 flex-1 flex-col text-start">
                      <span className="truncate text-body-medium">{p.name}</span>
                      <Mono className="truncate text-mono-meta text-text-muted">{p.path}</Mono>
                    </span>
                    {p.notFound ? <Badge>{t('sites.page.notFoundBadge')}</Badge> : null}
                  </PartButton>
                </li>
              ))}
            </ol>
          </nav>}
          <nav className="flex flex-col gap-0.5" aria-label={t('sites.project.more')}>
            <h2 className="px-2 pb-1 text-caption-medium text-text-muted">{t('sites.project.more')}</h2>
            {parts.map((part) => (
              <PartButton key={part.view} current={view === part.view} onClick={() => go({ view: part.view })} testId={`part-${part.view}`}>
                <Icon icon={part.icon} size="sm" className="shrink-0 text-text-muted" />
                <span className="truncate">{t(part.label)}</span>
              </PartButton>
            ))}
          </nav>
        </aside>
        <main data-flat className={`${chosen ? 'flex' : 'hidden md:flex'} min-w-0 flex-1 flex-col gap-4 p-4 pb-16 md:p-6`}>
          {chosen && !writing ? (
            <button type="button" className="inline-flex items-center gap-1 self-start text-small text-text-muted hover:text-text md:hidden" onClick={() => go({})} data-testid="back-to-parts">
              <Icon icon={ArrowLeft} size="xs" className="rtl:-scale-x-100" />
              {uploaded ? t('module.settings') : steps ? t('sites.project.steps') : t('sites.project.pages')}
            </button>
          ) : null}
          {view === 'page' && page ? <PageDetail key={page.id} project={project} page={page} subAccountId={subAccountId} /> : null}
          {view === 'versions' ? <Versions project={project} /> : null}
          {view === 'posts' ? <PostsPart project={project} postId={search.post ?? null} onOpen={(post) => go(post === null ? { view: 'posts' } : { view: 'posts', post })} /> : null}
          {view === 'webinar' ? <WebinarPart project={project} /> : null}
          {view === 'store' ? <StorePart project={project} /> : null}
          {view === 'stats' ? <FunnelStats project={project} subAccountId={subAccountId} /> : null}
          {view === 'analytics' ? <AnalyticsPart project={project} /> : null}
          {view === 'domain' ? <DomainPart project={project} /> : null}
          {view === 'styles' ? <StylesPart key={`${project.id}:${project.version}`} project={project} /> : null}
          {view === 'code' ? <CodePart project={project} /> : null}
          {view === 'languages' ? <LanguagesPart project={project} /> : null}
          {view === 'blocks' ? <BlocksPart project={project} /> : null}
          {view === 'git' ? <GitPart project={project} /> : null}
          {view === 'consent' ? <ConsentPart project={project} onCode={uploaded ? null : () => go({ view: 'code' })} /> : null}
          {view === 'redirects' ? <RedirectsPart project={project} /> : null}
          {view === 'seo' ? <SeoPart project={project} /> : null}
          {view === 'backend' ? (
            <Unparked module="app-backends">
              <BackendPart project={project} />
            </Unparked>
          ) : null}
        </main>
      </div>
      <AddPageDialog open={adding} project={project} onClose={() => setAdding(false)} onAdded={(pageId) => go({ page: pageId })} />
    </div>
  );
}

function PartButton({ current, onClick, testId, children }: { current: boolean; onClick: () => void; testId: string; children: ReactNode }) {
  return (
    <button
      type="button"
      aria-current={current ? 'page' : undefined}
      onClick={onClick}
      data-testid={testId}
      className={current ? 'flex w-full items-center gap-2 rounded-md bg-selected px-2 py-1.5 text-text' : 'flex w-full items-center gap-2 rounded-md px-2 py-1.5 text-text-secondary hover:bg-hover hover:text-text'}
    >
      {children}
    </button>
  );
}
