// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { useState } from 'react';
import { useApp } from '../../app-context.tsx';
import { useAct } from '../../money/common.tsx';
import { InTheWayDialog, inTheWay } from '../../shared/in-the-way.tsx';
import { PROJECT_READS } from '../common.tsx';

type Named = { id: string; name: string };
type Way = 'sites.projects.delete' | 'sites.projects.unpublish';

export function useTakeDown() {
  const { t } = useApp();
  const act = useAct();
  const [asked, setAsked] = useState<{ project: Named; way: Way; lines: string[] } | null>(null);
  const go = async (way: Way, project: Named, anyway = false) => {
    await act({
      tool: way,
      input: { id: project.id, ...(anyway ? { anyway } : {}) },
      done: () => t(way === 'sites.projects.delete' ? 'sites.list.deleted' : 'sites.list.unpublished', { name: project.name }),
      refresh: PROJECT_READS,
      onError: (error) => {
        const lines = anyway ? null : inTheWay(error, 'anyway');
        if (lines) setAsked({ project, way, lines });
        return lines !== null;
      },
    });
    if (anyway) setAsked(null);
  };
  return {
    remove: (project: Named) => go('sites.projects.delete', project),
    unpublish: (project: Named) => go('sites.projects.unpublish', project),
    dialog: (
      <InTheWayDialog
        lines={asked?.lines ?? null}
        title={t('sites.list.inUse', { name: asked?.project.name ?? '' })}
        confirm={t(asked?.way === 'sites.projects.unpublish' ? 'sites.list.unpublishAnyway' : 'sites.list.deleteAnyway')}
        keep={t('sites.list.keep')}
        onConfirm={() => asked && void go(asked.way, asked.project, true)}
        onClose={() => setAsked(null)}
        testId="project-in-use"
      />
    ),
  };
}
