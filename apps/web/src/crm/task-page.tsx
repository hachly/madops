// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button } from '@mados/ui';
import { Link, useParams } from '@tanstack/react-router';
import { useState } from 'react';
import { useApi, useOptionalApi } from '../api/api-context.tsx';
import { useAllowed } from '../api/boot.ts';
import { useApp } from '../app-context.tsx';
import { projectKind } from '../records/kinds.ts';
import { ViewSwitch } from '../records/list/view-switch.tsx';
import { RecordPage } from '../records/page/record-page.tsx';
import { RecordLinkText } from '../records/page/side-cards.tsx';
import { useTaskDone, type Project, type Task } from '../tasks/shared.tsx';
import { RemindersCard, RepeatCard, StatusCard, WaitsCard } from '../tasks/task-cards.tsx';
import { TaskTable } from '../tasks/task-table.tsx';
import { TaskBoard } from '../tasks/board.tsx';
import { SaveTemplateButton } from '../tasks/templates.tsx';
import { ModulePage } from '../pages/module-page.tsx';

import { useTaskChoices } from './task-choices.ts';

export function TaskScreen() {
  const { subAccountId, recordId } = useParams({ from: '/s/$subAccountId/tasks/$recordId' });
  const api = useOptionalApi();
  if (!api) return <ModulePage module="tasks" />;
  return <TaskPage key={recordId} subAccountId={subAccountId} recordId={recordId} />;
}

function TaskPage({ subAccountId, recordId }: { subAccountId: string; recordId: string }) {
  const { t } = useApp();
  const api = useApi();
  const { kind, projects } = useTaskChoices();
  const getKey = `tasks.get ${JSON.stringify({ id: recordId })}`;
  const saved = (result: Task | null) => {
    if (result) api.cache.set(getKey, { ...api.cache.get<Task>(getKey)?.data, ...result });
  };
  const { toggle, canToggle } = useTaskDone(saved);

  return (
    <>
      <RecordPage
        kind={kind}
        subAccountId={subAccountId}
        recordId={recordId}
        headerExtra={(row) => {
          const task = row as Task;
          const project = projects.data?.projects.find((p) => p.id === task.projectId);
          return (
            <>
              {task.done ? <Badge tone="success">{t('tasks.state.done')}</Badge> : task.overdue ? <Badge tone="danger">{t('tasks.state.overdue')}</Badge> : null}
              {task.about?.map((record) => (
                <span key={record.id} data-testid="task-about">
                  <RecordLinkText kind={record.kind} id={record.id} name={record.name || t('records.unnamed')} subAccountId={subAccountId} />
                </span>
              ))}
              {task.about && task.recordIds?.some((id) => !task.about?.some((record) => record.id === id)) ? (
                <span className="text-text-muted" data-testid="task-about-hidden">
                  {t('shared.record.hidden')}
                </span>
              ) : null}
              {project ? (
                <Link to="/s/$subAccountId/tasks/projects/$recordId" params={{ subAccountId, recordId: project.id }} className="text-text-accent hover:underline" data-testid="task-project">
                  {project.name}
                </Link>
              ) : null}
              {task.parentId ? (
                <Link to="/s/$subAccountId/tasks/$recordId" params={{ subAccountId, recordId: task.parentId }} className="text-text-accent hover:underline">
                  {t('tasks.parent')}
                </Link>
              ) : null}
            </>
          );
        }}
        headerActions={(row) => {
          const task = row as Task;
          if (!canToggle(task)) return null;
          return (
            <Button variant={task.done ? 'secondary' : 'primary'} onClick={() => void toggle(task)} data-testid={task.done ? 'task-reopen' : 'task-complete'}>
              {task.done ? t('tasks.reopen') : t('tasks.complete')}
            </Button>
          );
        }}
        main={(row) => {
          const task = row as Task;
          return (
            <>
              <WaitsCard task={task} subAccountId={subAccountId} onSaved={() => api.cache.invalidate('tasks.get')} />
              {task.parentId === null ? (
                <TaskTable
                  title={t('tasks.subtasks.title')}
                  subAccountId={subAccountId}
                  filter={{ field: 'parentId', op: 'is', value: task.id }}
                  adds={{ parentId: task.id }}
                  addLabel={t('tasks.subtasks.add')}
                  testId="subtasks"
                />
              ) : null}
            </>
          );
        }}
        side={(row) => (
          <>
            <StatusCard task={row as Task} onSaved={saved} />
            <RemindersCard task={row as Task} onSaved={saved} />
            <RepeatCard task={row as Task} />
          </>
        )}
      />
    </>
  );
}

function ProjectTemplateAction({ project }: { project: Project }) {
  const { allowed } = useAllowed(['projects.templates.create']);
  return allowed?.has('projects.templates.create') ? <SaveTemplateButton project={project} /> : null;
}

export function ProjectScreen() {
  const { subAccountId, recordId } = useParams({ from: '/s/$subAccountId/tasks/projects/$recordId' });
  const api = useOptionalApi();
  if (!api) return <ModulePage module="tasks" />;
  return (
    <RecordPage
      key={recordId}
      kind={projectKind}
      subAccountId={subAccountId}
      recordId={recordId}
      headerExtra={(row) => <ProjectBadges project={row as Project} />}
      headerActions={(row) => <ProjectTemplateAction project={row as Project} />}
      wide={(row) => <ProjectWork project={row as Project} subAccountId={subAccountId} />}
    />
  );
}

function ProjectWork({ project, subAccountId }: { project: Project; subAccountId: string }) {
  const { t } = useApp();
  const [view, setView] = useState<'board' | 'list'>('board');
  return (
    <div className="flex flex-col gap-3">
      <div className="w-fit">
        <ViewSwitch
          label={t('tasks.views')}
          views={[
            { id: 'board', label: t('tasks.view.board') },
            { id: 'list', label: t('tasks.view.list') },
          ]}
          value={view}
          onChange={setView}
        />
      </div>
      {view === 'board' ? <TaskBoard projectId={project.id} subAccountId={subAccountId} /> : <ProjectTasks project={project} subAccountId={subAccountId} />}
    </div>
  );
}

function ProjectBadges({ project }: { project: Project }) {
  const { t, format } = useApp();
  return (
    <>
      <Badge data-testid="project-progress">{t('tasks.progress', { done: format.number(project.progress.done), total: format.number(project.progress.total) })}</Badge>
      {project.private ? <Badge>{t('records.project.field.private')}</Badge> : null}
    </>
  );
}

function ProjectTasks({ project, subAccountId }: { project: Project; subAccountId: string }) {
  const { t } = useApp();
  return (
    <TaskTable
      title={t('records.task.many')}
      subAccountId={subAccountId}
      filter={{ field: 'projectId', op: 'is', value: project.id }}
      adds={{ projectId: project.id }}
      addLabel={t('tasks.projects.addTask')}
      testId="project-tasks"
    />
  );
}
