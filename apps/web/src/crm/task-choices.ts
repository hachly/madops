// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { useMemo } from 'react';
import { useToolQuery } from '../api/api-context.tsx';
import { taskKind } from '../records/kinds.ts';

export function useTaskChoices() {
  const statuses = useToolQuery('tasks.statuses.get', {});
  const projects = useToolQuery('projects.list', {});
  const statusNames = statuses.data?.statuses.map((s) => s.name);
  const projectList = projects.data?.projects;
  const kind = useMemo(() => taskKind(statusNames ?? [], projectList ?? []), [JSON.stringify(statusNames), projectList]);
  return { kind, projects };
}
