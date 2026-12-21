// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Icon, Mono, Notice, Sheet, SheetContent } from '@mados/ui';
import { ArrowDown, ArrowUp, Copy, FileText, Plus, Settings2, Trash2 } from 'lucide-react';
import { useEffect, useEffectEvent, useState } from 'react';
import { useApi, type Query } from '../../api/api-context.tsx';
import { useApp } from '../../app-context.tsx';
import { useAct } from '../../money/common.tsx';
import { PROJECT_READS } from '../common.tsx';
import { AddPageDialog, PageSettings } from '../project/page-detail.tsx';
import type { Project, SitePage } from '../types.ts';

export type ProjectRead = Pick<Query<Project>, 'refresh' | 'refreshing' | 'error'>;

export function PagesSheet({ open, onOpenChange, project, pageId, onOpen, onChanged, read, saveFirst }: { read: ProjectRead; saveFirst: () => Promise<void>; open: boolean; onOpenChange: (open: boolean) => void; project: Project; pageId: string; onOpen: (pageId: string) => void; onChanged: () => void }) {
  const { t } = useApp();
  const act = useAct();
  const { cache } = useApi();
  const [ready, setReady] = useState(false);
  const { refresh, refreshing, error } = read;
  // Only flush when opening. A page change replaces the editor session while the drawer stays open.
  const flush = useEffectEvent(saveFirst);
  useEffect(() => {
    if (!open) return;
    let active = true;
    void flush().then(async () => {
      if (!active) return;
      cache.invalidate('sites.projects.get');
      await refresh();
      if (active) setReady(true);
    });
    return () => {
      active = false;
      setReady(false);
    };
  }, [open, refresh, cache]);
  const pending = !ready || refreshing;
  const [adding, setAdding] = useState(false);
  const [settingsOf, setSettingsOf] = useState<string | null>(null);
  const steps = project.type === 'funnel';
  const shown = project.pages.find((p) => p.id === settingsOf);

  return (
    <>
      <Sheet open={open} onOpenChange={onOpenChange}>
        <SheetContent title={steps ? t('sites.project.steps') : t('sites.project.pages')} closeLabel={t('shell.close')} className="w-110" data-testid="editor-pages">
          {error ? <Notice tone="danger" title={t('sites.project.notFound')} description={error.message} /> : null}
          {shown && ready ? (
            <div className="flex flex-col gap-3">
              <Button variant="ghost" size="sm" className="self-start" onClick={() => setSettingsOf(null)}>
                {t('sites.editor.allPages')}
              </Button>
              <EditorPageSettings key={shown.id} project={project} shown={shown} onChanged={onChanged} />
            </div>
          ) : (
            <fieldset className="flex min-w-0 flex-col gap-2" disabled={pending || error !== null} aria-busy={pending}>
              <ol className="flex flex-col gap-1">
                {project.pages.map((p, i) => {
                  const before = i > 1 ? (project.pages[i - 2]?.id ?? null) : null;
                  const below = project.pages[i + 1]?.id;
                  return (
                    <li key={p.id} className={p.id === pageId ? 'flex items-center gap-1 rounded-md bg-selected p-1' : 'flex items-center gap-1 rounded-md p-1 hover:bg-hover'} data-testid="editor-page-row">
                      <button type="button" className="flex min-w-0 flex-1 items-center gap-2 px-1 text-start" onClick={() => onOpen(p.id)} aria-current={p.id === pageId ? 'page' : undefined}>
                        {steps ? <Mono className="w-5 shrink-0 text-mono-meta text-text-muted">{i + 1}</Mono> : <Icon icon={FileText} size="sm" className="shrink-0 text-text-muted" />}
                        <span className="flex min-w-0 flex-col">
                          <span className="truncate text-body-medium text-text">{p.name}</span>
                          <Mono className="truncate text-mono-meta text-text-muted">{p.path}</Mono>
                        </span>
                      </button>
                      <Button size="icon-sm" variant="ghost" aria-label={t('sites.page.moveUp')} disabled={i === 0} onClick={() => void act({ tool: 'sites.pages.update', input: { projectId: project.id, pageId: p.id, after: before, expectedVersion: project.version }, done: () => t('sites.page.moved', { name: p.name }), refresh: PROJECT_READS }).then(onChanged)}>
                        <Icon icon={ArrowUp} size="sm" />
                      </Button>
                      <Button size="icon-sm" variant="ghost" aria-label={t('sites.page.moveDown')} disabled={below === undefined} onClick={() => below && void act({ tool: 'sites.pages.update', input: { projectId: project.id, pageId: p.id, after: below, expectedVersion: project.version }, done: () => t('sites.page.moved', { name: p.name }), refresh: PROJECT_READS }).then(onChanged)}>
                        <Icon icon={ArrowDown} size="sm" />
                      </Button>
                      <Button
                        size="icon-sm"
                        variant="ghost"
                        aria-label={t('sites.page.duplicate')}
                        onClick={() => void act({ tool: 'sites.pages.create', input: { projectId: project.id, name: t('sites.page.copyName', { name: p.name }), path: `${p.path === '/' ? '' : p.path}/copy`, after: p.id, duplicateOf: p.id, expectedVersion: project.version }, done: () => t('sites.page.duplicated', { name: p.name }), refresh: PROJECT_READS }).then(onChanged)}
                        data-testid="editor-page-copy"
                      >
                        <Icon icon={Copy} size="sm" />
                      </Button>
                      <Button size="icon-sm" variant="ghost" aria-label={t('sites.editor.pageSettings')} onClick={() => setSettingsOf(p.id)} data-testid="editor-page-settings">
                        <Icon icon={Settings2} size="sm" />
                      </Button>
                      <Button size="icon-sm" variant="ghost" aria-label={t('sites.page.delete')} disabled={project.pages.length <= 1 || p.id === pageId} onClick={() => void act({ tool: 'sites.pages.delete', input: { projectId: project.id, pageId: p.id, expectedVersion: project.version }, done: () => t('sites.page.deleted', { name: p.name }), refresh: PROJECT_READS }).then(onChanged)}>
                        <Icon icon={Trash2} size="sm" />
                      </Button>
                    </li>
                  );
                })}
              </ol>
              <Button variant="secondary" className="self-start" onClick={() => setAdding(true)} data-testid="editor-page-add">
                <Icon icon={Plus} size="sm" />
                {steps ? t('sites.page.addStep') : t('sites.page.add')}
              </Button>
            </fieldset>
          )}
        </SheetContent>
      </Sheet>
      <AddPageDialog
        open={adding}
        project={project}
        onClose={() => setAdding(false)}
        onAdded={(id) => {
          setAdding(false);
          onChanged();
          onOpen(id);
        }}
      />
    </>
  );
}

// Advance the version only if no one else edited these settings.
function EditorPageSettings({ project, shown, onChanged }: { project: Project; shown: SitePage; onChanged: () => void }) {
  const [base, setBase] = useState(project);
  const page = base.pages.find((p) => p.id === shown.id);
  if (!page) return null;
  const unchanged =
    page.name === shown.name && page.path === shown.path && page.notFound === shown.notFound &&
    page.seo.title === shown.seo.title && page.seo.description === shown.seo.description &&
    page.seo.image === shown.seo.image && page.seo.canonical === shown.seo.canonical && page.seo.noindex === shown.seo.noindex;
  return (
    <PageSettings
      project={unchanged && project.version > base.version ? project : base}
      page={page}
      onSaved={(saved) => {
        setBase(saved);
        onChanged();
      }}
    />
  );
}
