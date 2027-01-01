// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, EmptyState, Icon, Notice, PageHeader, Skeleton, Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from '@mados/ui';
import { Link, useNavigate, useParams, useSearch } from '@tanstack/react-router';
import { FolderKanban, FolderPlus, Plus } from 'lucide-react';
import { useState } from 'react';
import { useApi, useOptionalApi, useToolQuery } from '../api/api-context.tsx';
import { useAllowed } from '../api/boot.ts';
import { useApp } from '../app-context.tsx';
import { RecordList } from '../records/list/record-list.tsx';
import type { Filter } from '../records/types.ts';
import { myOpenTasks } from './task-filter.ts';
import type { TasksView } from './search.ts';
import { FolderItem, FolderNameForm, FolderPath, MoveMenu, folderPath } from '../records/folders.tsx';
import { useChange } from '../records/page/side-cards.tsx';
import { OwnerName } from '../records/values.tsx';
import { AddProjectDialog, AddTaskDialog } from '../tasks/add-dialogs.tsx';
import { TaskToggle, useTaskDone, type Task } from '../tasks/shared.tsx';
import { preloadable } from '../routes/intent.ts';
import { projectTemplate } from '../routes/tabs.ts';
import { ModulePage } from '../pages/module-page.tsx';

import { useTaskChoices } from './task-choices.ts';

const { View: FromTemplateButton } = preloadable(projectTemplate);

export function TasksScreen() {
  const { subAccountId } = useParams({ from: '/s/$subAccountId/tasks' });
  const api = useOptionalApi();
  if (!api) return <ModulePage module="tasks" />;
  return <Tasks key={subAccountId} subAccountId={subAccountId} />;
}

function Tasks({ subAccountId }: { subAccountId: string }) {
  const { t } = useApp();
  const api = useApi();
  const navigate = useNavigate();
  const search = useSearch({ from: '/s/$subAccountId/tasks' });
  const view = search.view ?? 'mine';
  const { kind, projects } = useTaskChoices();
  const [adding, setAdding] = useState(false);
  const { toggle, canAdd, canToggle } = useTaskDone();

  const views = {
    items: (['mine', 'all', 'overdue', 'done'] as const).map((id) => ({ id, label: t(id === 'mine' ? 'tasks.view.mine' : id === 'all' ? 'tasks.view.all' : id === 'overdue' ? 'tasks.quick.overdue' : 'tasks.quick.done') })),
    current: view,
    onChange: (next: string) => void navigate({ to: '/s/$subAccountId/tasks', params: { subAccountId }, search: { view: next as TasksView } }),
  };
  const open: Filter = { field: 'done', op: 'is', value: false };
  const baseFilter: Filter =
    view === 'mine' ? myOpenTasks(api.session.userId) : view === 'overdue' ? { field: 'overdue', op: 'is', value: true } : view === 'done' ? { field: 'done', op: 'is', value: true } : open;

  if (view === 'projects') return <ProjectsView subAccountId={subAccountId} />;

  return (
    <>
      <RecordList
        key={view}
        kind={kind}
        subAccountId={subAccountId}
        title={views.items.find((v) => v.id === view)?.label ?? t('tasks.view.mine')}
        baseFilter={baseFilter}
        views={views}
        rowLead={(row) => canToggle(row as Task) ? <TaskToggle task={row as Task} onToggle={(task) => void toggle(task)} /> : null}
        actions={canAdd ? (
          <Button variant="primary" onClick={() => setAdding(true)} data-testid="add-task-button">
            <Icon icon={Plus} size="sm" />
            {t('tasks.add.button')}
          </Button>
        ) : null}
      />
      <AddTaskDialog open={adding} onClose={() => setAdding(false)} projects={projects.data?.projects ?? []} />
    </>
  );
}

function ProjectsView({ subAccountId }: { subAccountId: string }) {
  const { t, format } = useApp();
  const projects = useToolQuery('projects.list', {});
  const { allowed } = useAllowed(['projects.create', 'projects.create-from-template', 'projects.folders.create']);
  const [adding, setAdding] = useState(false);
  const api = useApi();
  const change = useChange();
  const refresh = () => api.cache.invalidate('projects.list');
  const [folderId, setFolderId] = useState<string | null>(null);
  const [naming, setNaming] = useState<{ id: string | null; name: string } | null>(null);
  const folders = projects.data?.folders ?? [];
  const at = folders.some((f) => f.id === folderId) ? folderId : null;
  const subfolders = folders.filter((f) => f.parentId === at);
  const list = (projects.data?.projects ?? []).filter((p) => p.folderId === at);
  const saveName = async () => {
    if (!naming) return;
    const name = naming.name.trim();
    const done = await change({
      tool: naming.id ? 'projects.folders.update' : 'projects.folders.create',
      input: naming.id ? { id: naming.id, name } : { name, ...(at ? { parentId: at } : {}) },
      done: naming.id ? t('tasks.projects.folderRenamed', { name }) : t('tasks.projects.folderMade', { name }),
      after: refresh,
    });
    if (done) setNaming(null);
  };

  return (
    <div className="flex min-h-full flex-col" data-testid="projects-view">
      <PageHeader
        title={t('tasks.view.projects')}
        description={projects.data ? t('records.list.count', { count: format.number(list.length), records: t('records.project.many') }) : null}
        actions={
          <div className="flex flex-wrap items-center gap-2">
            {allowed?.has('projects.folders.create') ? (
              <Button onClick={() => setNaming({ id: null, name: '' })} data-testid="projects-new-folder">
                <Icon icon={FolderPlus} size="sm" />
                {t('tasks.projects.newFolder')}
              </Button>
            ) : null}
            {allowed?.has('projects.create-from-template') ? <FromTemplateButton subAccountId={subAccountId} /> : null}
            {allowed?.has('projects.create') ? (
              <Button variant="primary" onClick={() => setAdding(true)} data-testid="add-project-button">
                <Icon icon={Plus} size="sm" />
                {t('tasks.projects.add')}
              </Button>
            ) : null}
          </div>
        }
      />
      <div className="flex min-h-card-header flex-wrap items-center gap-2 px-4 py-3 md:px-6" role="toolbar" aria-label={t('records.list.toolbar')}>
        <FolderPath path={folderPath(folders, at)} top={t('tasks.projects.allFolders')} onOpen={setFolderId} testId="projects-path" />
      </div>
      <div className="px-4 pb-6 md:px-6">
        {naming ? (
          <div className="pb-3">
            <FolderNameForm value={naming.name} onChange={(name) => setNaming({ ...naming, name })} onSave={() => void saveName()} onCancel={() => setNaming(null)} testId="projects-folder" />
          </div>
        ) : null}
        {projects.error ? <Notice tone="danger" title={t('records.list.error', { records: t('records.project.many') })} description={projects.error.message} /> : null}
        <div className="overflow-x-auto">
          <Table aria-label={t('records.project.many')}>
            <TableHeader>
              <tr>
                <TableHead>{t('records.field.name')}</TableHead>
                <TableHead>{t('tasks.projects.progress')}</TableHead>
                <TableHead>{t('records.project.field.dueOn')}</TableHead>
                <TableHead>{t('records.field.owner')}</TableHead>
              </tr>
            </TableHeader>
            <TableBody>
              {projects.loading
                ? Array.from({ length: 4 }, (_, i) => (
                    <TableRow key={i}>
                      <TableCell>
                        <Skeleton className="w-32" />
                      </TableCell>
                      <TableCell>
                        <Skeleton className="w-16" />
                      </TableCell>
                      <TableCell>
                        <Skeleton className="w-20" />
                      </TableCell>
                      <TableCell>
                        <Skeleton className="w-16" />
                      </TableCell>
                    </TableRow>
                  ))
                : subfolders.map((folder) => (
                    <TableRow key={folder.id} data-testid="projects-folder" data-name={folder.name}>
                      <TableCell colSpan={4}>
                        <span className="flex items-center gap-2">
                          <FolderItem
                            folder={folder}
                            onOpen={() => setFolderId(folder.id)}
                            onRename={() => setNaming({ id: folder.id, name: folder.name })}
                            onDelete={() => void change({ tool: 'projects.folders.delete', input: { id: folder.id }, done: t('tasks.projects.folderDeleted', { name: folder.name }), after: refresh })}
                            deleteLabel={t('tasks.projects.deleteFolder')}
                            testId="projects-folder"
                          />
                        </span>
                      </TableCell>
                    </TableRow>
                  ))}
              {projects.loading
                ? null
                : list.map((project) => (
                    <TableRow key={project.id} data-testid="project-row" data-name={project.name}>
                      <TableCell className="text-body-medium">
                        <span className="flex items-center gap-2">
                          <Link to="/s/$subAccountId/tasks/projects/$recordId" params={{ subAccountId, recordId: project.id }} className="truncate text-text hover:underline">
                            {project.name}
                          </Link>
                          {project.private ? <Badge>{t('records.project.field.private')}</Badge> : null}
                        </span>
                      </TableCell>
                      <TableCell className="text-text-secondary">
                        <Badge tone={project.progress.total > 0 && project.progress.done === project.progress.total ? 'success' : 'neutral'} data-testid="project-progress">
                          {t('tasks.progress', { done: format.number(project.progress.done), total: format.number(project.progress.total) })}
                        </Badge>
                      </TableCell>
                      <TableCell className="text-text-secondary">{project.dueOn ? format.calendarDate(new Date(`${project.dueOn}T12:00:00Z`)) : null}</TableCell>
                      <TableCell className="text-text-secondary">
                        <span className="flex items-center justify-between gap-2">
                          <OwnerName ownerId={project.ownerId} />
                          <MoveMenu
                            folders={folders}
                            at={at}
                            label={t('tasks.projects.move', { name: project.name })}
                            top={t('tasks.projects.toTop')}
                            onMove={(target) =>
                              void change({
                                tool: 'projects.move',
                                input: { id: project.id, folderId: target },
                                done: target === null ? t('tasks.projects.movedTop', { name: project.name }) : t('tasks.projects.moved', { name: project.name, folder: folders.find((f) => f.id === target)?.name ?? '' }),
                                after: refresh,
                              })
                            }
                            testId="project-move"
                          />
                        </span>
                      </TableCell>
                    </TableRow>
                  ))}
            </TableBody>
          </Table>
          {!projects.loading && !projects.error && list.length === 0 && subfolders.length === 0 ? (
            <EmptyState icon={FolderKanban} title={t('records.project.empty')} />
          ) : null}
        </div>
      </div>
      <AddProjectDialog open={adding} onClose={() => setAdding(false)} />
    </div>
  );
}
