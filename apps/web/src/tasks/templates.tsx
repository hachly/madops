// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Dialog, DialogContent, FieldRow, Input } from '@mados/ui';
import { useNavigate } from '@tanstack/react-router';
import { useEffect, useState } from 'react';
import { useApi, useToolQuery } from '../api/api-context.tsx';
import type { ToolOutput } from '../api/tools.generated.ts';
import { useApp } from '../app-context.tsx';
import { useChange } from '../records/page/side-cards.tsx';
import { useBusinessToday } from '../shared/business-zone.ts';
import { PersonPicker, usePeople } from '../shared/people.tsx';
import { SaveAsTemplateButton } from '../shared/templates/save-as-template.tsx';
import { TemplatePickerButton } from '../shared/templates/template-picker.tsx';
import { TASK_READS, type Project } from './shared.tsx';

type ProjectTemplate = ToolOutput<'projects.templates.list'>['templates'][number];

export function SaveTemplateButton({ project }: { project: Project }) {
  const { t } = useApp();
  const { byId } = usePeople();
  const [roles, setRoles] = useState<Record<string, string>>({});
  const people = [...new Set([...(project.ownerId ? [project.ownerId] : []), ...project.memberIds])];
  const roleOf = (id: string) => roles[id] ?? byId(id)?.name ?? '';
  return (
    <SaveAsTemplateButton
      variant="secondary"
      defaultName={t('tasks.templates.defaultName', { name: project.name })}
      tool="projects.templates.create"
      input={(name) => ({
        projectId: project.id,
        name,
        roles: Object.fromEntries(people.map((id): [string, string] => [id, roleOf(id).trim()]).filter(([, role]) => role !== '')),
      })}
      refresh={[...TASK_READS, 'projects.templates.list']}
      testPrefix="save-template"
    >
      {people.map((id) => (
        <FieldRow key={id} label={t('tasks.templates.roleOf', { name: byId(id)?.name ?? t('shared.person.someone') })} htmlFor={`role-${id}`}>
          <Input id={`role-${id}`} value={roleOf(id)} onChange={(e) => setRoles((r) => ({ ...r, [id]: e.target.value }))} />
        </FieldRow>
      ))}
    </SaveAsTemplateButton>
  );
}

export function FromTemplateButton({ subAccountId }: { subAccountId: string }) {
  const { t } = useApp();
  const api = useApi();
  const change = useChange();
  const navigate = useNavigate();
  const templates = useToolQuery('projects.templates.list', {});
  const [chosen, setChosen] = useState<ProjectTemplate | null>(null);
  const [name, setName] = useState('');
  const today = useBusinessToday();
  const [startOn, setStartOn] = useState('');
  const [assignees, setAssignees] = useState<Record<string, string | null>>({});

  useEffect(() => {
    if (!chosen) return;
    setName(chosen.name);
    setStartOn(today);
    setAssignees({});
  }, [chosen, today]);

  const start = async () => {
    if (!chosen) return;
    const made = await change({
      tool: 'projects.create-from-template',
      input: {
        templateId: chosen.id,
        ...(name.trim() ? { name: name.trim() } : {}),
        ...(startOn ? { startOn } : {}),
        assignees: Object.fromEntries(Object.entries(assignees).filter((e): e is [string, string] => e[1] !== null)),
      },
      done: t('tasks.templates.started', { name: name.trim() || chosen.name }),
      after: () => api.cache.invalidate(...TASK_READS),
    });
    if (made) {
      setChosen(null);
      void navigate({ to: '/s/$subAccountId/tasks/projects/$recordId', params: { subAccountId, recordId: made.project.id } });
    }
  };

  return (
    <>
      <TemplatePickerButton
        type="project"
        label={t('tasks.templates.from')}
        onChoose={(card) => setChosen(templates.data?.templates.find((x) => x.id === card.id) ?? null)}
        testId="from-template"
      />
      <Dialog open={chosen !== null} onOpenChange={(open) => (open ? undefined : setChosen(null))}>
        <DialogContent title={t('tasks.templates.startTitle')} description={chosen ? t('tasks.templates.startDescription', { count: String(chosen.tasks.length) }) : ''} closeLabel={t('shell.close')}>
          <form
            className="flex flex-col gap-1"
            onSubmit={(e) => {
              e.preventDefault();
              void start();
            }}
          >
            <FieldRow label={t('records.field.name')} htmlFor="from-template-name">
              <Input id="from-template-name" autoFocus value={name} onChange={(e) => setName(e.target.value)} />
            </FieldRow>
            <FieldRow label={t('records.project.field.startOn')} htmlFor="from-template-start">
              <Input id="from-template-start" type="date" value={startOn} onChange={(e) => setStartOn(e.target.value)} />
            </FieldRow>
            {chosen?.roles.map((role) => (
              <FieldRow key={role} label={role}>
                <PersonPicker label={role} value={assignees[role] ?? null} onChange={(id) => setAssignees((a) => ({ ...a, [role]: id }))} clearable />
              </FieldRow>
            ))}
            <div className="flex justify-end gap-2 pt-3">
              <Button type="button" variant="ghost" onClick={() => setChosen(null)}>
                {t('records.cancel')}
              </Button>
              <Button type="submit" variant="primary" data-testid="from-template-submit">
                {t('tasks.templates.start')}
              </Button>
            </div>
          </form>
        </DialogContent>
      </Dialog>
    </>
  );
}
