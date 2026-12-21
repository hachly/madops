// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Checkbox, Dialog, DialogContent, FieldRow, Input, Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from '@mados/ui';
import { useEffect, useState, type ReactNode } from 'react';
import { useApi } from '../api/api-context.tsx';
import type { ToolInput } from '../api/tools.generated.ts';
import type { ToolCallError } from '../api/tools.ts';
import { useApp } from '../app-context.tsx';
import { fromZonedInput } from '../i18n/format.ts';
import { TASK_PRIORITIES } from '../records/kinds.ts';
import { useChange } from '../records/page/side-cards.tsx';
import { CreateFooter } from '../shared/create-dialog.tsx';
import { TASK_READS, type Project } from './shared.tsx';

const NO_PROJECT = 'none';

type Priority = NonNullable<ToolInput<'tasks.create'>['priority']>;

export function fieldErrors(error: ToolCallError, set: (errors: Record<string, string>) => void): boolean {
  const fields = error.fieldMessages();
  if (Object.keys(fields).length === 0) return false;
  set(fields);
  return true;
}

function DialogButtons({ busy, disabled, onCancel, label, testId }: { busy: boolean; disabled: boolean; onCancel: () => void; label: string; testId: string }) {
  return <CreateFooter onCancel={onCancel} action={label} disabled={disabled} busy={busy} testId={testId} />;
}

function FormDialog({ open, onClose, title, testId, onSubmit, children }: { open: boolean; onClose: () => void; title: string; testId: string; onSubmit: () => void; children: ReactNode }) {
  const { t } = useApp();
  return (
    <Dialog open={open} onOpenChange={(next) => (next ? undefined : onClose())}>
      <DialogContent title={title} closeLabel={t('shell.close')} data-testid={`${testId}-dialog`}>
        <form
          className="flex flex-col gap-4"
          data-testid={testId}
          onSubmit={(e) => {
            e.preventDefault();
            onSubmit();
          }}
        >
          {children}
        </form>
      </DialogContent>
    </Dialog>
  );
}

export function AddTaskDialog({ open, onClose, projects }: { open: boolean; onClose: () => void; projects: readonly Project[] }) {
  const { t, prefs } = useApp();
  const api = useApi();
  const change = useChange();
  const [title, setTitle] = useState('');
  const [due, setDue] = useState('');
  const [priority, setPriority] = useState<Priority>('normal');
  const [projectId, setProjectId] = useState(NO_PROJECT);
  const [mine, setMine] = useState(true);
  const [errors, setErrors] = useState<Record<string, string>>({});
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    if (!open) return;
    setTitle('');
    setDue('');
    setPriority('normal');
    setProjectId(NO_PROJECT);
    setMine(true);
    setErrors({});
  }, [open]);

  const save = async () => {
    const dueAt = due ? fromZonedInput(due, prefs.timeZone) : null;
    setBusy(true);
    setErrors({});
    const input = {
      title: title.trim(),
      priority,
      ...(dueAt ? { dueAt } : {}),
      ...(projectId === NO_PROJECT ? {} : { projectId }),
      ...(mine ? { assigneeIds: [api.session.userId] } : {}),
    };
    const created = await change({
      tool: 'tasks.create',
      input,
      done: t('tasks.added', { title: input.title }),
      after: () => api.cache.invalidate(...TASK_READS),
      onError: (error) => fieldErrors(error, setErrors),
    });
    setBusy(false);
    if (created) onClose();
  };

  return (
    <FormDialog open={open} onClose={onClose} title={t('tasks.add.title')} testId="add-task" onSubmit={() => (title.trim() ? void save() : undefined)}>
      <FieldRow label={t('records.task.field.title')} htmlFor="task-title" error={errors['title']}>
        <Input id="task-title" autoFocus value={title} onChange={(e) => setTitle(e.target.value)} />
      </FieldRow>
      <FieldRow label={t('records.task.field.dueAt')} htmlFor="task-due" error={errors['dueAt']}>
        <Input id="task-due" type="datetime-local" value={due} onChange={(e) => setDue(e.target.value)} />
      </FieldRow>
      <FieldRow label={t('records.task.field.priority')} htmlFor="task-priority" error={errors['priority']}>
        <Select value={priority} onValueChange={(value) => setPriority(TASK_PRIORITIES.find((p) => p === value) ?? 'normal')}>
          <SelectTrigger id="task-priority" aria-label={t('records.task.field.priority')}>
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            {TASK_PRIORITIES.map((p) => (
              <SelectItem key={p} value={p}>
                {t(`records.task.priority.${p}`)}
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
      </FieldRow>
      <FieldRow label={t('records.task.field.project')} htmlFor="task-project" error={errors['projectId']}>
        <Select value={projectId} onValueChange={setProjectId}>
          <SelectTrigger id="task-project" aria-label={t('records.task.field.project')}>
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            <SelectItem value={NO_PROJECT}>{t('tasks.noProject')}</SelectItem>
            {projects.map((p) => (
              <SelectItem key={p.id} value={p.id}>
                {p.name}
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
      </FieldRow>
      <label htmlFor="task-mine" className="flex h-control items-center gap-2 text-body text-text">
        <Checkbox id="task-mine" checked={mine} onCheckedChange={(v) => setMine(v === true)} />
        {t('tasks.add.assignMe')}
      </label>
      <DialogButtons busy={busy} disabled={!title.trim()} onCancel={onClose} label={t('tasks.add.save')} testId="add-task-save" />
    </FormDialog>
  );
}

export function AddProjectDialog({ open, onClose }: { open: boolean; onClose: () => void }) {
  const { t } = useApp();
  const api = useApi();
  const change = useChange();
  const [name, setName] = useState('');
  const [dueOn, setDueOn] = useState('');
  const [hidden, setHidden] = useState(false);
  const [errors, setErrors] = useState<Record<string, string>>({});
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    if (!open) return;
    setName('');
    setDueOn('');
    setHidden(false);
    setErrors({});
  }, [open]);

  const save = async () => {
    setBusy(true);
    setErrors({});
    const input = { name: name.trim(), private: hidden, ...(dueOn ? { dueOn } : {}) };
    const created = await change({
      tool: 'projects.create',
      input,
      done: t('tasks.projects.added', { name: input.name }),
      after: () => api.cache.invalidate(...TASK_READS),
      onError: (error) => fieldErrors(error, setErrors),
    });
    setBusy(false);
    if (created) onClose();
  };

  return (
    <FormDialog open={open} onClose={onClose} title={t('tasks.projects.addTitle')} testId="add-project" onSubmit={() => (name.trim() ? void save() : undefined)}>
      <FieldRow label={t('records.field.name')} htmlFor="project-name" error={errors['name']}>
        <Input id="project-name" autoFocus value={name} onChange={(e) => setName(e.target.value)} />
      </FieldRow>
      <FieldRow label={t('records.project.field.dueOn')} htmlFor="project-due" error={errors['dueOn']}>
        <Input id="project-due" type="date" value={dueOn} onChange={(e) => setDueOn(e.target.value)} />
      </FieldRow>
      <label htmlFor="project-private" className="flex h-control items-center gap-2 text-body text-text">
        <Checkbox id="project-private" checked={hidden} onCheckedChange={(v) => setHidden(v === true)} />
        {t('tasks.projects.private')}
      </label>
      <DialogButtons busy={busy} disabled={!name.trim()} onCancel={onClose} label={t('tasks.projects.save')} testId="add-project-save" />
    </FormDialog>
  );
}
