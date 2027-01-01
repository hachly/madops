// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Input, Notice, Skeleton } from '@mados/ui';
import { useState } from 'react';
import { useToolQuery } from '../api/api-context.tsx';
import type { ToolOutput } from '../api/tools.generated.ts';
import { useApp } from '../app-context.tsx';
import { companyKind } from '../records/kinds.ts';
import { ReadError, useSettingsChange } from '../settings/access.tsx';
import { RecordPicker } from '../shared/record-picker.tsx';

type Project = ToolOutput<'sentry.projects.list'>['projects'][number];

const FIND_FROM = 9;

export function ProjectMatches({ connectionId }: { connectionId: string }) {
  const { t } = useApp();
  const [find, setFind] = useState('');
  const read = useToolQuery('sentry.projects.list', { connectionId });
  const projects = read.data?.projects;
  const words = find.trim().toLowerCase();
  const shown = projects?.filter((one) => `${one.name} ${one.project} ${one.companyName ?? ''}`.toLowerCase().includes(words));
  return (
    <div className="flex flex-col gap-4 py-5" data-testid="project-matches">
      <div className="flex flex-col gap-1">
        <h4 className="text-body-medium text-text">{t('sentry.projects')}</h4>
        <p className="text-small text-text-muted">{t('sentry.projectsHint')}</p>
      </div>
      {read.error ? <ReadError error={read.error} onRetry={() => void read.refresh()} /> : null}
      {!projects && !read.error ? <Skeleton className="h-24 w-full" /> : null}
      {projects && projects.length >= FIND_FROM ? <Input type="search" aria-label={t('sentry.find')} placeholder={t('sentry.find')} value={find} onChange={(e) => setFind(e.target.value)} /> : null}
      {shown && shown.length === 0 ? <p className="text-body text-text-muted">{projects?.length === 0 ? t('sentry.none') : t('sentry.noneFound')}</p> : null}
      {shown && shown.length > 0 ? (
        <ul className="flex flex-col divide-y divide-border">
          {shown.map((one) => (
            <ProjectRow key={one.project} connectionId={connectionId} project={one} alike={projects?.some((other) => other !== one && other.name === one.name) === true} />
          ))}
        </ul>
      ) : null}
    </div>
  );
}

function ProjectRow({ connectionId, project, alike }: { connectionId: string; project: Project; alike: boolean }) {
  const { t } = useApp();
  const { change } = useSettingsChange();
  const [picked, setPicked] = useState<{ id: string | null; name: string } | null>(null);
  const [problem, setProblem] = useState<string | null>(null);
  const deleted = picked === null && project.companyId !== null && project.companyName === null;
  const companyId = picked ? picked.id : deleted ? null : project.companyId;
  const match = async (id: string | null, name: string) => {
    setPicked({ id, name });
    setProblem(null);
    const saved = await change({
      tool: 'sentry.projects.match',
      input: { connectionId, projects: [{ project: project.project, companyId: id }] },
      undoable: false,
      done: () => (id === null ? t('sentry.unmatched', { project: project.name }) : t('sentry.matched', { project: project.name, company: name })),
      refresh: ['sentry.connections.list', 'sentry.projects.list'],
      onError: (error) => {
        setProblem(error.message);
        return true;
      },
    });
    if (!saved.ok) setPicked(null);
  };
  const label = `${project.name}: ${t('sentry.company')}`;
  return (
    <li className="flex flex-col gap-2 py-3" data-testid="project-match">
      <div className="grid items-center gap-2 sm:grid-cols-2 sm:gap-4">
        <div className="flex min-w-0 flex-col">
          <span className="break-words text-body text-text">{project.name}</span>
          {alike ? <span className="break-words text-small text-text-muted">{project.project}</span> : null}
        </div>
        <RecordPicker
          kind={companyKind}
          label={label}
          value={companyId}
          {...(picked?.name || project.companyName ? { valueLabel: picked ? picked.name : (project.companyName ?? '') } : {})}
          placeholder={t('sentry.company')}
          clearable
          onChange={(id, row) => void match(id, row ? companyKind.name(row) : '')}
        />
      </div>
      {deleted ? <Notice tone="warning" title={t('sentry.gone')} /> : null}
      {problem ? <Notice tone="danger" title={t('sentry.notMatched')} description={problem} /> : null}
    </li>
  );
}
