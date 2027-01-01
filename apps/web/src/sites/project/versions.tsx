// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, EmptyState, Icon, Menu, MenuContent, MenuItem, MenuTrigger, Mono, Skeleton } from '@mados/ui';
import { History, MoreHorizontal } from 'lucide-react';
import { useApp } from '../../app-context.tsx';
import { useAct } from '../../money/common.tsx';
import { PersonName } from '../../shared/people.tsx';
import { PROJECT_READS } from '../common.tsx';
import type { Project } from '../types.ts';
import { usePreview } from './actions.tsx';
import { ReadNotice } from '../../settings/access.tsx';
import { usePagedList } from '../../shared/pages.tsx';

export function Versions({ project }: { project: Project }) {
  const { t, format } = useApp();
  const act = useAct();
  const preview = usePreview();
  const list = usePagedList('sites.versions.list', { projectId: project.id, limit: 100 });
  return (
    <section className="flex max-w-3xl flex-col gap-3" data-testid="versions" aria-labelledby="versions-title">
      <h2 id="versions-title" className="text-title-sm text-text">
        {t('sites.versions.title')}
      </h2>
      {list.error && !list.data ? <ReadNotice title={t('sites.list.readError')} error={list.error} /> : null}
      {!list.data && !list.error ? (
        <div className="flex flex-col gap-2" aria-busy="true">
          <Skeleton className="h-row w-full" />
          <Skeleton className="h-row w-full" />
        </div>
      ) : null}
      {list.data && list.data.versions.length === 0 ? <EmptyState icon={History} title={t('sites.versions.none')} /> : null}
      {list.data && list.data.versions.length > 0 ? (
        <ol className="flex flex-col divide-y divide-border rounded-md border border-border" data-testid="version-list">
          {list.data.versions.map((v) => (
            <li key={v.version} className="flex items-start gap-3 px-3 py-2" data-testid="version-row">
              <Mono className="w-10 shrink-0 pt-0.5 text-mono-meta text-text-muted">{t('sites.versions.number', { version: v.version })}</Mono>
              <div className="flex min-w-0 flex-1 flex-col gap-0.5">
                <span className="text-body text-text">{v.summary}</span>
                <span className="flex flex-wrap items-center gap-x-2 text-small text-text-muted">
                  {v.by.kind === 'user' ? <PersonName userId={v.by.id} /> : <span>{t('sites.versions.byAgent')}</span>}
                  {v.by.kind !== 'user' && v.onBehalfOf ? (
                    <span className="inline-flex gap-1">
                      {t('sites.versions.for')} <PersonName userId={v.onBehalfOf} />
                    </span>
                  ) : null}
                  <Mono className="text-mono-meta">{format.dateTime(new Date(v.at))}</Mono>
                  {v.restoredFrom !== null ? <span>{t('sites.versions.restoredFrom', { version: v.restoredFrom })}</span> : null}
                </span>
              </div>
              <div className="flex shrink-0 items-center gap-2">
                {project.live?.version === v.version ? <Badge tone="success">{t('sites.versions.live')}</Badge> : null}
                {project.version === v.version ? <Badge tone="accent">{t('sites.versions.draft')}</Badge> : null}
                <Menu>
                  <MenuTrigger asChild>
                    <Button size="icon-sm" variant="ghost" aria-label={t('sites.versions.actions', { version: v.version })} data-testid="version-actions">
                      <Icon icon={MoreHorizontal} size="sm" />
                    </Button>
                  </MenuTrigger>
                  <MenuContent>
                    <MenuItem onSelect={() => void preview({ projectId: project.id, version: v.version })}>{t('sites.versions.preview')}</MenuItem>
                    <MenuItem
                      disabled={project.version === v.version}
                      onSelect={() => void act({ tool: 'sites.versions.restore', input: { projectId: project.id, version: v.version }, done: () => t('sites.versions.restored', { version: v.version }), refresh: PROJECT_READS })}
                      data-testid="version-restore"
                    >
                      {t('sites.versions.restore')}
                    </MenuItem>
                  </MenuContent>
                </Menu>
              </div>
            </li>
          ))}
        </ol>
      ) : null}
      {list.pager}
    </section>
  );
}
