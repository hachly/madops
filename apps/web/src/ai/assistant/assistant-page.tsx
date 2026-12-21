// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Card, Icon, Skeleton, Textarea } from '@mados/ui';
import { FileText, FolderPlus, X } from 'lucide-react';
import { useState } from 'react';
import { ReadCache, useApi, useSession, useToolQuery } from '../../api/api-context.tsx';
import { useApp } from '../../app-context.tsx';
import { MediaPicker } from '../../money/media-picker.tsx';
import { errorOf, useAct } from '../../money/common.tsx';
import { SectionHeader } from '../../settings/access.tsx';
import { PersonName, usePeople } from '../../shared/people.tsx';
import { CheckList, Chip, Field, NameDialog, SaveBar } from '../common.tsx';
import type { Project } from '../types.ts';
import { AssistantGrant, MemoryCard, SkillsCard, TextingCard } from './parts.tsx';

export function AssistantSettingsSection() {
  const { t } = useApp();
  return (
    <div className="flex flex-col gap-4" data-testid="assistant-page">
      <SectionHeader title={t('settings.section.assistant')} />
      <div className="flex min-w-0 max-w-180 flex-col gap-4">
        <Projects />
        <MemoryCard />
        <SkillsCard />
        <TextingCard />
        <AssistantGrant />
      </div>
    </div>
  );
}

export function FileName({ id }: { id: string }) {
  const { t } = useApp();
  const file = useToolQuery('media.files.get', { id });
  if (file.error) return <span className="text-text-muted">{t('ai.assistant.fileGone')}</span>;
  return <span>{file.data?.name ?? '…'}</span>;
}

function Projects() {
  const { t } = useApp();
  const api = useApi();
  const projects = useToolQuery('assistant.projects.list', {});
  const [creating, setCreating] = useState(false);
  const [open, setOpen] = useState<string | null>(null);
  const create = async (name: string) => {
    try {
      const { data } = await api.change('assistant.projects.create', { name });
      api.cache.invalidate('assistant.projects.list');
      setOpen(data.id);
      return null;
    } catch (caught) {
      return errorOf(caught);
    }
  };
  return (
    <Card
      id="projects"
      title={t('ai.assistant.section.projects')}
      data-flat
      className="-mx-4 scroll-mt-4"
      data-testid="assistant-projects"
      actions={
        <Button size="sm" variant="ghost" onClick={() => setCreating(true)} data-testid="create-project">
          <Icon icon={FolderPlus} size="sm" />
          {t('ai.assistant.projects.create')}
        </Button>
      }
    >
      {!projects.data ? <Skeleton className="m-3 h-row" /> : null}
      {projects.data && projects.data.projects.length === 0 ? <p className="p-3 text-body text-text-muted">{t('ai.assistant.projects.none')}</p> : null}
      <ul className="flex flex-col divide-y divide-border">
        {(projects.data?.projects ?? []).map((project) => (
          <li key={project.id} data-testid="project-row">
            <button type="button" className="flex w-full flex-wrap items-center gap-2 px-3 py-2.5 text-start hover:bg-hover" onClick={() => setOpen(open === project.id ? null : project.id)} aria-expanded={open === project.id}>
              <span className="min-w-0 flex-1 truncate text-body-medium text-text">{project.name}</span>
              {project.sharedWith.length ? <Chip>{t('ai.assistant.projects.sharedCount', { count: project.sharedWith.length })}</Chip> : null}
              {project.fileIds.length ? <Chip>{t('ai.assistant.projects.fileCount', { count: project.fileIds.length })}</Chip> : null}
            </button>
            {open === project.id ? <ProjectEditor key={JSON.stringify(project)} project={project} /> : null}
          </li>
        ))}
      </ul>
      <NameDialog open={creating} title={t('ai.assistant.projects.create')} label={t('ai.list.name')} initial="" submit={t('ai.create')} onClose={() => setCreating(false)} onDone={create} testId="create-project-dialog" />
    </Card>
  );
}

function ProjectEditor({ project }: { project: Project }) {
  const { t, format } = useApp();
  const api = useApi();
  const act = useAct();
  const { session } = useSession();
  const { people } = usePeople();
  const mine = session?.userId === project.ownerId;
  const [instructions, setInstructions] = useState(project.instructions);
  const [fileIds, setFileIds] = useState(project.fileIds);
  const [sharedWith, setSharedWith] = useState(project.sharedWith);
  const [picking, setPicking] = useState(false);
  const [busy, setBusy] = useState(false);
  const chats = useToolQuery('assistant.chats.list', { projectId: project.id });
  const dirty = instructions !== project.instructions || JSON.stringify(fileIds) !== JSON.stringify(project.fileIds);
  const store = (next: Project) => api.cache.set(ReadCache.key('assistant.projects.get', { id: project.id }), next);
  const save = async () => {
    setBusy(true);
    const next = await act({ tool: 'assistant.projects.update', input: { id: project.id, instructions, fileIds }, done: () => t('ai.assistant.projects.saved', { name: project.name }), refresh: ['assistant.projects.list'] });
    if (next) store(next);
    setBusy(false);
  };
  return (
    <div className="flex flex-col border-t border-border bg-surface-subtle" data-testid="project-editor">
      <div className="flex flex-col gap-3 p-3">
        {!mine ? (
          <p className="text-small text-text-muted">
            {t('ai.assistant.projects.sharedBy')} <PersonName userId={project.ownerId} />
          </p>
        ) : null}
        <Field label={t('ai.assistant.projects.instructions')} htmlFor={`project-${project.id}-instructions`}>
          <Textarea id={`project-${project.id}-instructions`} rows={5} value={instructions} onChange={(e) => setInstructions(e.target.value)} disabled={!mine} />
        </Field>
        <Field label={t('ai.assistant.projects.files')}>
          <ul className="flex flex-col gap-1">
            {fileIds.map((id) => (
              <li key={id} className="flex items-center gap-2 text-body text-text">
                <Icon icon={FileText} size="sm" className="text-text-muted" />
                <FileName id={id} />
                {mine ? (
                  <Button size="icon-sm" variant="ghost" aria-label={t('ai.remove')} onClick={() => setFileIds(fileIds.filter((f) => f !== id))}>
                    <Icon icon={X} size="sm" />
                  </Button>
                ) : null}
              </li>
            ))}
          </ul>
          {mine ? (
            <div>
              <Button size="sm" onClick={() => setPicking(true)}>
                {t('ai.assistant.projects.addFiles')}
              </Button>
            </div>
          ) : null}
        </Field>
        {mine ? (
          <Field label={t('ai.assistant.projects.share')} hint={t('ai.assistant.projects.shareHint')}>
            <CheckList
              columns
              idPrefix={`share-${project.id}`}
              value={sharedWith}
              onChange={(next) => {
                setSharedWith(next);
                void act({ tool: 'assistant.projects.share', input: { id: project.id, userIds: next }, done: () => t('ai.assistant.projects.shared'), refresh: ['assistant.projects.list'] });
              }}
              options={people.filter((p) => p.status === 'active' && p.id !== project.ownerId).map((p) => ({ id: p.id, label: p.name }))}
            />
          </Field>
        ) : null}
        <Field label={t('ai.assistant.projects.chats')}>
          {chats.data && chats.data.chats.length === 0 ? <p className="text-small text-text-muted">{t('ai.assistant.projects.noChats')}</p> : null}
          <ul className="flex flex-col gap-1">
            {(chats.data?.chats ?? []).map((chat) => (
              <li key={chat.id} className="flex items-center gap-2 text-body text-text">
                <span className="min-w-0 flex-1 truncate">{chat.title}</span>
                <span className="font-mono text-mono-meta text-text-muted">{format.dateTime(new Date(chat.updatedAt))}</span>
              </li>
            ))}
          </ul>
        </Field>
      </div>
      {mine ? (
        <SaveBar
          dirty={dirty}
          busy={busy}
          onSave={() => void save()}
          onDiscard={() => {
            setInstructions(project.instructions);
            setFileIds(project.fileIds);
          }}
          testId="project"
        />
      ) : null}
      <MediaPicker open={picking} onOpenChange={setPicking} multiple onPick={(files) => setFileIds([...new Set([...fileIds, ...files.map((f) => f.id)])])} />
    </div>
  );
}
